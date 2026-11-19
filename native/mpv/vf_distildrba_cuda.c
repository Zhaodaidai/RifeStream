#include <windows.h>
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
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
#include "distildrba_cuda.h"
#include "timing.h"

struct priv {
    HMODULE library;
    distildrba_cuda_create_fn create;
    distildrba_cuda_render_fn render;
    distildrba_cuda_destroy_fn release;
    void *backend;
    AVBufferRef *pool;
    struct mp_image *previous;
    struct mp_image *queue[3];
    int source_width, source_height;
    int count;
    int phase;
    int factor;
    bool eof;
    double interval;
    uint64_t sequence;
};

static void reset(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    for (int index = 0; index < state->count; ++index)
        mp_image_unrefp(&state->queue[index]);
    mp_image_unrefp(&state->previous);
    state->count = state->phase = 0;
    state->eof = false;
    state->interval = 0;
    state->sequence += 2; // Invalidate adjacent-window reuse after seek/reset.
}

static void destroy(struct mp_filter *filter)
{
    struct priv *state = filter->priv;
    reset(filter);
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

static bool initialize(struct mp_filter *filter, struct mp_image *image)
{
    struct priv *state = filter->priv;
    AVHWFramesContext *input = (void *)image->hwctx->data;
    if (state->backend) {
        AVHWFramesContext *output = (void *)state->pool->data;
        return input->device_ctx == output->device_ctx &&
            input->sw_format == output->sw_format &&
            image->w == (state->source_width ? state->source_width : output->width) &&
            image->h == (state->source_height ? state->source_height : output->height);
    }
    const char *path = getenv("DISTILDRBA_NATIVE_DLL");
    const char *engine = getenv("DISTILDRBA_NATIVE_ENGINE");
    if (!path || !engine)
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
        MP_ERR(filter, "Cannot load DISTILDRBA_NATIVE_DLL (Windows error %lu). Check CUDA/TensorRT runtime DLLs.\n", GetLastError());
        return false;
    }
    state->create = (distildrba_cuda_create_fn)GetProcAddress(state->library, "distildrba_cuda_create");
    state->render = (distildrba_cuda_render_fn)GetProcAddress(state->library, "distildrba_cuda_render");
    state->release = (distildrba_cuda_destroy_fn)GetProcAddress(state->library, "distildrba_cuda_destroy");
    if (!state->create || !state->render || !state->release)
        return false;
    state->factor = env_integer("RIFE_FACTOR", 2);
    if (!distildrba_valid_factor(state->factor))
        return false;
    AVCUDADeviceContext *cuda = input->device_ctx->hwctx;
    struct distildrba_cuda_config config = {
        .abi = DISTILDRBA_CUDA_ABI,
        .width = env_integer("DISTILDRBA_NATIVE_WIDTH", 0),
        .height = env_integer("DISTILDRBA_NATIVE_HEIGHT", 0),
        .scene = env_integer("RIFE_SCENE_MODE", 1),
        .gpu = env_integer("RIFE_GPU", 0),
        .engine = engine, .cuda_context = cuda->cuda_ctx, .decode_stream = cuda->stream,
    };
    int target_width = env_integer("DISTILDRBA_OUTPUT_WIDTH", image->w);
    int target_height = env_integer("DISTILDRBA_OUTPUT_HEIGHT", image->h);
    if (target_width <= 0 || target_height <= 0 || target_width % 2 || target_height % 2 ||
        target_width > image->w || target_height > image->h)
        return false;
    if (config.width != MP_ALIGN_UP(target_width, 64) || config.height != MP_ALIGN_UP(target_height, 64))
        return false;
    char error[2048] = {0};
    state->backend = state->create(&config, error, sizeof(error));
    if (!state->backend) {
        MP_ERR(filter, "Native CUDA initialization: %s\n", error);
        return false;
    }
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
    MP_INFO(filter, "GPU-resident DistilDRBA v2_lite x%d, CUDA -> TensorRT -> CUDA, no CPU pixel transfer\n", state->factor);
    MP_INFO(filter, "Native dimensions %dx%d -> %dx%d (Lanczos-2 when reduced)\n", image->w, image->h, target_width, target_height);
    return true;
}

static struct distildrba_cuda_frame frame_view(struct mp_image *image)
{
    return (struct distildrba_cuda_frame){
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
    if ((!state->phase || state->count == 1) && pool->width == current->w && pool->height == current->h)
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
    struct distildrba_cuda_request request = {
        .sequence = state->sequence,
        .frames = {
            frame_view(state->previous ? state->previous : current),
            frame_view(current), frame_view(state->count > 1 ? state->queue[1] : current),
            frame_view(state->queue[state->count - 1]),
        },
        .output = frame_view(output),
        .fraction = state->count == 1 ? 0 : (float)state->phase / state->factor,
    };
    char error[2048] = {0};
    if (state->render(state->backend, &request, error, sizeof(error)) < 0) {
        MP_ERR(filter, "distildrba-cuda inference: %s\n", error);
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
    if (!state->eof && state->count < 3) {
        struct mp_frame frame = mp_pin_out_read(filter->ppins[0]);
        if (!frame.type)
            return;
        if (frame.type == MP_FRAME_EOF) {
            state->eof = true;
        } else if (frame.type == MP_FRAME_VIDEO) {
            struct mp_image *image = frame.data;
            if (!supported(image) || !initialize(filter, image)) {
                MP_ERR(filter, "distildrba-cuda requires fixed-size, progressive SDR BT.601/709 NV12/P010 CUDA frames and a matching engine. CPU/copy fallback is disabled.\n");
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
        MP_ERR(filter, "distildrba-cuda output allocation or inference failed; stopping playback.\n");
        mp_filter_internal_mark_failed(filter);
        return;
    }
    output->pts = current->pts + state->interval * state->phase / state->factor;
    output->pkt_duration = state->interval / state->factor;
    output->nominal_fps = state->factor / state->interval;
    mp_pin_in_write(filter->ppins[1], MAKE_FRAME(MP_FRAME_VIDEO, output));
    if (++state->phase == state->factor) {
        state->phase = 0;
        ++state->sequence;
        mp_image_unrefp(&state->previous);
        state->previous = current;
        --state->count;
        for (int index = 0; index < state->count; ++index)
            state->queue[index] = state->queue[index + 1];
        state->queue[state->count] = NULL;
    }
}

static const struct mp_filter_info filter_info = {
    .name = "distildrba-cuda", .priv_size = sizeof(struct priv),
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

const struct mp_user_filter_entry vf_distildrba_cuda = {
    .desc = {.name = "distildrba-cuda", .description = "GPU-resident DistilDRBA v2_lite TensorRT interpolation"},
    .create = create,
};
