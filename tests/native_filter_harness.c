#include "native_filter_stubs.h"
#include "mpv/vf_distildrba_cuda.c"
#include <assert.h>

static struct distildrba_cuda_request requests[128];
static int rendered;

static int fake_render(void *handle, const struct distildrba_cuda_request *request, char *error, int capacity)
{
    requests[rendered++] = *request;
    return 0;
}

static void run_case(int factor, int count, bool variable_rate, bool scaled)
{
    AVCUDADeviceContext cuda = {0};
    AVHWDeviceContext device = {.hwctx = &cuda};
    AVHWFramesContext frames = {.device_ctx = &device, .width = scaled ? 4 : 8, .height = scaled ? 4 : 8, .sw_format = IMGFMT_NV12};
    AVBufferRef reference = {.data = (void *)&frames};
    struct priv state = {.backend = (void *)(uintptr_t)1, .pool = &reference, .factor = factor, .render = fake_render, .source_width = 8, .source_height = 8};
    struct mp_pin input = {0}, output = {0};
    struct mp_filter filter = {.priv = &state, .ppins = {&input, &output}};
    double times[8] = {0};
    for (int index = 0; index < count; ++index) {
        struct mp_image *image = calloc(1, sizeof(*image));
        image->w = image->h = 8;
        image->imgfmt = IMGFMT_CUDA;
        image->hwctx = &reference;
        image->params.hw_subfmt = IMGFMT_NV12;
        image->params.repr.sys = PL_COLOR_SYSTEM_BT_709;
        image->planes[0] = (void *)(uintptr_t)(100 + index);
        image->planes[1] = (void *)(uintptr_t)(200 + index);
        image->stride[0] = image->stride[1] = 8;
        if (index)
            times[index] = times[index - 1] + (variable_rate && index % 2 ? 0.08 : 0.04);
        image->pts = times[index];
        image->nominal_fps = 25;
        input.frames[input.count++] = MAKE_FRAME(MP_FRAME_VIDEO, image);
    }
    input.frames[input.count++] = MP_EOF_FRAME;
    rendered = 0;
    for (int iteration = 0; iteration < 1000; ++iteration) {
        process(&filter);
        assert(!filter.failed);
        if (output.count && output.frames[output.count - 1].type == MP_FRAME_EOF)
            break;
    }
    assert(output.count == count * factor + 1);
    assert(rendered == (scaled ? count * factor : (count - 1) * (factor - 1)));
    int request_index = 0;
    double last_interval = 0.04;
    for (int index = 0; index < count; ++index) {
        if (index + 1 < count)
            last_interval = times[index + 1] - times[index];
        for (int phase = 0; phase < factor; ++phase) {
            struct mp_image *image = output.frames[index * factor + phase].data;
            assert(fabs(image->pts - (times[index] + last_interval * phase / factor)) < 0.000001);
            assert(fabs(image->pkt_duration - last_interval / factor) < 0.000001);
            assert(image->w == (scaled ? 4 : 8));
            assert(image->h == (scaled ? 4 : 8));
            if (scaled || (phase && index + 1 < count)) {
                struct distildrba_cuda_request *request = &requests[request_index++];
                assert(fabs(request->fraction - (index + 1 < count ? (float)phase / factor : 0)) < 0.000001);
                assert(request->frames[0].y == (uint64_t)(100 + (index ? index - 1 : 0)));
                assert(request->frames[1].y == (uint64_t)(100 + index));
                assert(request->frames[2].y == (uint64_t)(100 + (index + 1 < count ? index + 1 : index)));
                assert(request->frames[3].y == (uint64_t)(100 + (index + 2 < count ? index + 2 : count - 1)));
            } else {
                assert(image->planes[0] == (void *)(uintptr_t)(100 + index));
            }
            free(image);
        }
    }
    reset(&filter);
    assert(!state.count && !state.phase && !state.previous && !state.eof);
    for (int index = 0; index < 3; ++index)
        assert(!state.queue[index]);
}

int main(void)
{
    for (int factor = 2; factor <= 5; ++factor) {
        for (int count = 1; count <= 5; ++count) {
            run_case(factor, count, false, false);
            run_case(factor, count, false, true);
            run_case(factor, count, true, false);
            run_case(factor, count, true, true);
        }
    }
    return 0;
}
