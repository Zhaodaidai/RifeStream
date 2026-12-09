#include <windows.h>
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <inttypes.h>
#include <ffnvcodec/dynlink_cuda.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_cuda.h>
#include "common/common.h"
#include "common/msg.h"
#include "filters/filter.h"
#include "filters/filter_internal.h"
#include "filters/user_filters.h"
#include "video/img_format.h"
#include "video/mp_image.h"
#include "osdep/io.h"
#include "rife_cuda.h"
#include "timing.h"
#include "frame_dispatch.h"
#include "output_audit.h"
#include "mobile_encode.h"

struct priv {
    HMODULE library;
    rife_cuda_create_fn create;
    rife_cuda_render_fn render;
    rife_cuda_destroy_fn release;
    void *backend;
    AVBufferRef *pool;
    struct mp_image *queue[2];
    int source_width, source_height;
    int count;
    int phase;
    int factor_num, factor_den;
    uint64_t pair_tick, output_tick;
    bool eof;
    double interval;
    uint64_t sequence;
    uint64_t output_sequence;
    struct rife_dispatch *dispatch;
    struct rife_output_audit audit;
    struct rife_mobile *mobile;
    bool mobile_only;
};

static void reset(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    ++state->audit.epoch;
    rife_dispatch_reset(state->dispatch);
    for (int index = 0; index < state->count; ++index)
        mp_image_unrefp(&state->queue[index]);
    state->count = state->phase = 0;
    state->pair_tick = state->output_tick = 0;
    state->eof = false;
    state->interval = 0;
    state->sequence += 2; // Invalidate adjacent-window reuse after seek/reset.
}

static void destroy(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    if (state->dispatch) {
        rife_dispatch_stop(state->dispatch);
        struct rife_dispatch_stats stats = rife_dispatch_snapshot(state->dispatch);
        MP_INFO(filter, "frame-sink=%s published=%" PRIu64 " consumed=%" PRIu64
                " dropped=%" PRIu64 " busy_drops=%" PRIu64
                " peak_frames=%d peak_bytes=%zu\n", state->mobile ? "nvenc_mkv" : "null", stats.published,
                stats.consumed, stats.dropped, stats.busy_drops,
                stats.peak_frames, stats.peak_bytes);
    }
    rife_dispatch_destroy(&state->dispatch);
    reset(filter);
    if (state->mobile) {
        rife_mobile_close(state->mobile);
        MP_INFO(filter, "mobile-video encoded=%" PRIu64 " packets=%" PRIu64 " limited=%" PRIu64 " failed=%d\n",
                state->mobile->encoded, state->mobile->packets, state->mobile->limited, state->mobile->failed);
    }
    rife_mobile_destroy(&state->mobile);
    rife_audit_close(filter, &state->audit);
    if (state->backend)
        state->release(state->backend);
    av_buffer_unref(&state->pool);
    if (state->library)
        FreeLibrary(state->library);
}

static bool supported(struct mp_image *image)
{
    return image->imgfmt == IMGFMT_CUDA && image->hwctx &&
        (image->params.hw_subfmt == IMGFMT_NV12 || image->params.hw_subfmt == IMGFMT_P010) &&
        !(image->fields & MP_IMGFIELD_INTERLACED) &&
        image->w > 0 && image->h > 0 && !(image->w % 2) && !(image->h % 2) &&
        (image->params.repr.sys == PL_COLOR_SYSTEM_BT_709 ||
         image->params.repr.sys == PL_COLOR_SYSTEM_BT_601) &&
        image->params.color.transfer != PL_COLOR_TRC_PQ &&
        image->params.color.transfer != PL_COLOR_TRC_HLG &&
        !image->params.repr.dovi;
}

static int env_integer(const char *name, int fallback)
{
    const char *value = getenv(name);
    return value ? atoi(value) : fallback;
}

static int dispatch_limit(const char *name, int fallback, int maximum)
{
    const char *value = getenv(name);
    if (!value)
        return fallback;
    char *end;
    errno = 0;
    long number = strtol(value, &end, 10);
    return !errno && end != value && !*end && number > 0 && number <= maximum
        ? (int)number : 0;
}

static bool initialize(struct mp_filter *filter, struct mp_image *image)
{
    struct priv *state = filter->priv;
    AVHWFramesContext *input = (void *)image->hwctx->data;
    if (state->pool) {
        AVHWFramesContext *output = (void *)state->pool->data;
        return input->device_ctx == output->device_ctx &&
            input->sw_format == output->sw_format &&
            image->w == (state->source_width ? state->source_width : output->width) &&
            image->h == (state->source_height ? state->source_height : output->height);
    }
    state->factor_num = env_integer("RIFE_FACTOR_NUM", 5);
    state->factor_den = env_integer("RIFE_FACTOR_DEN", 2);
    if (!rife_valid_ratio(state->factor_num, state->factor_den)) return false;
    int target_width = env_integer("RIFE_OUTPUT_WIDTH", image->w);
    int target_height = env_integer("RIFE_OUTPUT_HEIGHT", image->h);
    if (target_width <= 0 || target_height <= 0 || target_width % 2 || target_height % 2 ||
        target_width > image->w || target_height > image->h) return false;
    if (state->factor_num == state->factor_den && target_width == image->w && target_height == image->h)
        goto create_pool;
    const char *path = getenv("RIFE_NATIVE_DLL");
    const char *model = getenv("RIFE_NATIVE_MODEL");
    if (!path || !model)
        return false;
    int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!length)
        return false;
    wchar_t *wide_path = talloc_array(NULL, wchar_t, length);
    MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide_path, length);
    state->library = LoadLibraryExW(wide_path, NULL,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    talloc_free(wide_path);
    if (!state->library) {
        MP_ERR(filter, "Cannot load RIFE_NATIVE_DLL (Windows error %lu). Check the CUDA runtime DLL.\n", GetLastError());
        return false;
    }
    state->create = (rife_cuda_create_fn)GetProcAddress(state->library, "rife_cuda_create");
    state->render = (rife_cuda_render_fn)GetProcAddress(state->library, "rife_cuda_render");
    state->release = (rife_cuda_destroy_fn)GetProcAddress(state->library, "rife_cuda_destroy");
    if (!state->create || !state->render || !state->release)
        return false;
    AVCUDADeviceContext *cuda = input->device_ctx->hwctx;
    struct rife_cuda_config config = {
        .abi = RIFE_CUDA_ABI,
        .width = env_integer("RIFE_NATIVE_WIDTH", 0),
        .height = env_integer("RIFE_NATIVE_HEIGHT", 0),
        .scene = env_integer("RIFE_SCENE_MODE", 1),
        .gpu = env_integer("RIFE_GPU", 0),
        .model = model, .library = getenv("RIFE_AJI_DLL"), .config = getenv("RIFE_NATIVE_CONFIG"), .cuda_context = cuda->cuda_ctx, .decode_stream = cuda->stream,
    };
    if (config.width != MP_ALIGN_UP(target_width, 64) || config.height != MP_ALIGN_UP(target_height, 64))
        return false;
    config.width = target_width; config.height = target_height;
    char error[2048] = {0};
    state->backend = state->create(&config, error, sizeof(error));
    if (!state->backend) {
        MP_ERR(filter, "Native CUDA initialization: %s\n", error);
        return false;
    }
create_pool:
    state->pool = av_hwframe_ctx_alloc(input->device_ref);
    if (!state->pool)
        return false;
    AVHWFramesContext *output = (void *)state->pool->data;
    output->format = AV_PIX_FMT_CUDA;
    output->sw_format = input->sw_format;
    output->width = target_width;
    output->height = target_height;
    state->source_width = image->w;
    state->source_height = image->h;
    if (av_hwframe_ctx_init(state->pool) < 0)
        return false;
    const char *dispatch_mode = getenv("RIFE_FRAME_SINK");
    if (dispatch_mode && strcmp(dispatch_mode, "null") == 0) {
        state->dispatch = rife_dispatch_create(
            getenv("RIFE_NATIVE_SESSION"),
            dispatch_limit("RIFE_DISPATCH_MAX_FRAMES", 4, RIFE_DISPATCH_CAPACITY),
            (size_t)dispatch_limit("RIFE_DISPATCH_MAX_MIB", 64, 16384) * 1024 * 1024,
            (int64_t)dispatch_limit("RIFE_DISPATCH_MAX_HOLD_MS", 100, 10000) * 1000000,
            true);
        if (!state->dispatch)
            MP_ERR(filter, "Cannot initialize diagnostic frame sink; local output continues.\n");
    } else if (dispatch_mode && (strcmp(dispatch_mode, "nvenc_mkv") == 0 || strcmp(dispatch_mode, "nvenc_ts") == 0)) {
        state->mobile_only = strcmp(dispatch_mode, "nvenc_ts") == 0;
        state->mobile = rife_mobile_create(getenv("RIFE_MOBILE_OUTPUT"),
            dispatch_limit("RIFE_MOBILE_TARGET_FPS", 60, 1000), filter);
        if (state->mobile && !state->mobile_only) {
            state->dispatch = rife_dispatch_create(getenv("RIFE_NATIVE_SESSION"),
                dispatch_limit("RIFE_DISPATCH_MAX_FRAMES", 4, RIFE_DISPATCH_CAPACITY),
                (size_t)dispatch_limit("RIFE_DISPATCH_MAX_MIB", 64, 16384) * 1024 * 1024,
                (int64_t)dispatch_limit("RIFE_DISPATCH_MAX_HOLD_MS", 100, 10000) * 1000000, false);
            if (state->dispatch) {
                state->dispatch->consume = rife_mobile_consume;
                state->dispatch->consumer = state->mobile;
                if (mp_thread_create(&state->dispatch->thread, rife_dispatch_null_worker, state->dispatch) == 0)
                    state->dispatch->running = true;
                else rife_dispatch_destroy(&state->dispatch);
            }
        }
        if (!state->mobile || (!state->mobile_only && !state->dispatch)) {
            rife_mobile_destroy(&state->mobile);
            MP_ERR(filter, "Cannot initialize experimental NVENC branch; local output continues.\n");
        }
    } else if (dispatch_mode && dispatch_mode[0]) {
        MP_ERR(filter, "Unsupported frame sink '%s'; local output continues.\n", dispatch_mode);
    }
    MP_INFO(filter, "GPU-resident RIFE native %d/%d×, CUDA native -> CUDA, no CPU pixel transfer\n", state->factor_num, state->factor_den);
    MP_INFO(filter, "Native dimensions %dx%d -> %dx%d (GPU Spline36 when reduced)\n", image->w, image->h, target_width, target_height);
    return true;
}

static struct rife_cuda_frame frame_view(struct mp_image *image)
{
    return (struct rife_cuda_frame){
        .y = (uintptr_t)image->planes[0], .uv = (uintptr_t)image->planes[1],
        .y_pitch = image->stride[0], .uv_pitch = image->stride[1],
        .width = image->w, .height = image->h,
        .full_range = image->params.repr.levels == PL_COLOR_LEVELS_FULL,
        .matrix = image->params.repr.sys == PL_COLOR_SYSTEM_BT_601 ? 601 : 709,
        .bit_depth = image->params.hw_subfmt == IMGFMT_P010 ? 10 : 8,
    };
}

static struct mp_image *interpolate(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    struct mp_image *current = state->queue[0];
    AVHWFramesContext *pool = (void *)state->pool->data;
    if ((state->output_tick == state->pair_tick || state->count == 1) && pool->width == current->w && pool->height == current->h)
        return mp_image_new_ref(current);
    AVFrame *frame = av_frame_alloc();
    if (!frame)
        return NULL;
    if (av_hwframe_get_buffer(state->pool, frame, 0) < 0) {
        av_frame_free(&frame);
        return NULL;
    }
    struct mp_image *output = mp_image_from_av_frame(frame);
    av_frame_free(&frame);
    if (!output)
        return NULL;
    mp_image_copy_attributes(output, current);
    output->params.crop.x0 = (int64_t)current->params.crop.x0 * output->w / current->w;
    output->params.crop.x1 = (int64_t)current->params.crop.x1 * output->w / current->w;
    output->params.crop.y0 = (int64_t)current->params.crop.y0 * output->h / current->h;
    output->params.crop.y1 = (int64_t)current->params.crop.y1 * output->h / current->h;
    struct rife_cuda_request request = {
        .sequence = state->sequence,
        .frames = {
            frame_view(current), frame_view(state->count > 1 ? state->queue[1] : current),
        },
        .output = frame_view(output),
        .fraction = state->count == 1 ? 0 : (float)(state->output_tick - state->pair_tick) / state->factor_num,
    };
    char error[2048] = {0};
    if (state->render(state->backend, &request, error, sizeof(error)) < 0) {
        MP_ERR(filter, "rife-cuda inference: %s\n", error);
        talloc_free(output);
        return NULL;
    }
    return output;
}

static void process(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    if (!mp_pin_in_needs_data(filter->ppins[1]))
        return;
    if (!state->eof && state->count < 2) {
        struct mp_frame frame = mp_pin_out_read(filter->ppins[0]);
        if (!frame.type)
            return;
        if (frame.type == MP_FRAME_EOF) {
            state->eof = true;
        } else if (frame.type == MP_FRAME_VIDEO) {
            struct mp_image *image = frame.data;
            if (!supported(image) || !initialize(filter, image)) {
                MP_ERR(filter, "rife-cuda requires fixed-size, progressive SDR BT.601/709 NV12/P010 CUDA frames and a supported RIFE ONNX model. CPU/copy fallback is disabled.\n");
                mp_frame_unref(&frame);
                mp_filter_internal_mark_failed(filter);
                return;
            }
            state->queue[state->count++] = image;
            mp_filter_internal_mark_progress(filter);
            return;
        } else {
            mp_pin_in_write(filter->ppins[1], frame);
            return;
        }
    }
    if (!state->count) {
        if (state->eof)
            mp_pin_in_write(filter->ppins[1], MP_EOF_FRAME);
        return;
    }
    struct mp_image *current = state->queue[0];
    if (!state->phase) {
        double interval = state->count > 1 ? state->queue[1]->pts - current->pts : 0;
        if (isfinite(interval) && interval > 0 && interval < 10)
            state->interval = interval;
        if (!state->interval)
            state->interval = current->nominal_fps > 0 ? 1.0 / current->nominal_fps : 1.0 / 24;
    }
    struct mp_image *output = interpolate(filter);
    if (!output) {
        MP_ERR(filter, "rife-cuda output allocation or inference failed; stopping playback.\n");
        mp_filter_internal_mark_failed(filter);
        return;
    }
    output->pts = current->pts + state->interval * (state->output_tick - state->pair_tick) / state->factor_num;
    output->pkt_duration = state->interval * state->factor_den / state->factor_num;
    output->nominal_fps = (current->nominal_fps > 0 ? current->nominal_fps : 1.0 / state->interval) * state->factor_num / state->factor_den;
    rife_audit_frame(filter, &state->audit, output, state->output_sequence, state->phase);
    if (state->dispatch) {
        size_t bytes = rife_dispatch_frame_bytes(output);
        rife_dispatch_publish(state->dispatch, output,
            state->output_sequence, bytes,
            !((state->output_tick == state->pair_tick || state->count == 1) &&
              output->w == current->w && output->h == current->h));
    }
#ifndef NATIVE_FILTER_STUBS_H
    if (state->mobile_only) {
        // This exclusive output has no local renderer to isolate: encode every producer frame.
        // A lossy diagnostic queue would otherwise drop originals during NVENC warm-up.
        AVHWFramesContext *hwframes = (void *)output->hwctx->data;
        AVCUDADeviceContext *cuda = hwframes->device_ctx->hwctx;
        struct rife_frame_packet packet = {
            .epoch = state->audit.epoch, .sequence = state->output_sequence,
            .pts = output->pts, .duration = output->pkt_duration,
            .frame_ref = output, .cuda_context = cuda->cuda_ctx,
            .producer_stream = cuda->stream,
            .ready = !((state->output_tick == state->pair_tick || state->count == 1) &&
                output->w == current->w && output->h == current->h),
        };
        if (!state->mobile || !rife_mobile_consume(state->mobile, &packet)) {
            MP_ERR(filter, "Mobile NVENC output failed; stopping playback.\n");
            mp_image_unrefp(&output);
            mp_filter_internal_mark_failed(filter);
            return;
        }
        /* The headless VO needs only timing, never a download of video pixels. */
        struct mp_image *clock = mp_image_alloc(IMGFMT_NV12, 2, 2);
        if (!clock) {
            mp_image_unrefp(&output);
            mp_filter_internal_mark_failed(filter);
            return;
        }
        mp_image_clear(clock, 0, 0, 2, 2);
        clock->pts = output->pts;
        clock->pkt_duration = output->pkt_duration;
        clock->nominal_fps = output->nominal_fps;
        mp_image_unrefp(&output);
        output = clock;
    }
#endif
    ++state->output_sequence;
    mp_pin_in_write(filter->ppins[1], MAKE_FRAME(MP_FRAME_VIDEO, output));
    ++state->phase;
    state->output_tick += state->factor_den;
    if (state->output_tick >= state->pair_tick + state->factor_num) {
        state->pair_tick += state->factor_num;
        state->phase = 0;
        ++state->sequence;
        mp_image_unrefp(&current);
        --state->count;
        for (int index = 0; index < state->count; ++index)
            state->queue[index] = state->queue[index + 1];
        state->queue[state->count] = NULL;
    }
}

static const struct mp_filter_info filter_info = {
    .name = "rife-cuda", .priv_size = sizeof(struct priv),
    .process = process, .reset = reset, .destroy = destroy,
};

static struct mp_filter *create(struct mp_filter *parent, void *options)
{
    talloc_free(options);
    struct mp_filter *filter = mp_filter_create(parent, &filter_info);
    if (filter) {
        mp_filter_add_pin(filter, MP_PIN_IN, "in");
        mp_filter_add_pin(filter, MP_PIN_OUT, "out");
    }
    return filter;
}

const struct mp_user_filter_entry vf_rife_cuda = {
    .desc = {.name = "rife-cuda", .description = "GPU-resident Native CUDA RIFE interpolation"},
    .create = create,
};
