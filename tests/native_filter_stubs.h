#ifndef NATIVE_FILTER_STUBS_H
#define NATIVE_FILTER_STUBS_H
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <wchar.h>
#define CP_UTF8 65001
#define MB_ERR_INVALID_CHARS 8
#define LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR 0
#define LOAD_LIBRARY_SEARCH_DEFAULT_DIRS 0
#define IMGFMT_CUDA 10
#define IMGFMT_NV12 11
#define IMGFMT_P010 12
#define MP_IMGFIELD_INTERLACED 32
#define PL_COLOR_SYSTEM_BT_709 1
#define PL_COLOR_SYSTEM_BT_601 2
#define PL_COLOR_LEVELS_FULL 1
#define PL_COLOR_TRC_PQ 10
#define PL_COLOR_TRC_HLG 11
#define AV_PIX_FMT_CUDA IMGFMT_CUDA
#define AV_PIX_FMT_NV12 IMGFMT_NV12
#define MP_PIN_IN 0
#define MP_PIN_OUT 1
#define MP_FRAME_VIDEO 1
#define MP_FRAME_EOF 2
#define MP_ALIGN_UP(value, alignment) (((value) + (alignment) - 1) & ~((alignment) - 1))
#define MP_ERR(filter, ...) fprintf(stderr, __VA_ARGS__)
#define MP_INFO(filter, ...) ((void)0)
#define MAKE_FRAME(kind, value) ((struct mp_frame){kind, value})
#define MP_EOF_FRAME MAKE_FRAME(MP_FRAME_EOF, NULL)
#define talloc_array(parent, type, length) ((type *)calloc(length, sizeof(type)))
#define talloc_free free
typedef void *HMODULE;
typedef struct AVBufferRef { unsigned char *data; } AVBufferRef;
typedef struct AVCUDADeviceContext { void *cuda_ctx; void *stream; } AVCUDADeviceContext;
typedef struct AVHWDeviceContext { void *hwctx; } AVHWDeviceContext;
typedef struct AVHWFramesContext {
    AVHWDeviceContext *device_ctx;
    AVBufferRef *device_ref;
    int format, sw_format, width, height;
} AVHWFramesContext;
typedef struct AVFrame { AVBufferRef *hw_frames_ctx; } AVFrame;
struct image_params {
    struct { int x0, y0, x1, y1; } crop;
    int hw_subfmt;
    struct { int sys, levels; void *dovi; } repr;
    struct { int transfer; } color;
};
struct mp_image {
    int imgfmt, w, h, fields;
    struct image_params params;
    AVBufferRef *hwctx;
    unsigned char *planes[2];
    int stride[2];
    double pts, pkt_duration, nominal_fps;
};
struct mp_frame { int type; void *data; };
struct mp_pin {
    struct mp_frame frames[256];
    int count, offset;
};
struct mp_filter { void *priv; struct mp_pin *ppins[2]; bool failed; };
struct mp_filter_info {
    const char *name;
    size_t priv_size;
    void (*process)(struct mp_filter *);
    void (*reset)(struct mp_filter *);
    void (*destroy)(struct mp_filter *);
};
struct mp_user_filter_entry {
    struct { const char *name, *description; } desc;
    struct mp_filter *(*create)(struct mp_filter *, void *);
};
static int MultiByteToWideChar(unsigned codepage, unsigned flags, const char *input, int length, wchar_t *output, int capacity) { return 0; }
static HMODULE LoadLibraryExW(const wchar_t *path, void *reserved, unsigned flags) { return NULL; }
static unsigned long GetLastError(void) { return 0; }
static void *GetProcAddress(HMODULE library, const char *name) { return NULL; }
static void FreeLibrary(HMODULE library) {}
static void mp_image_unrefp(struct mp_image **image) { free(*image); *image = NULL; }
static struct mp_image *mp_image_new_ref(struct mp_image *image) {
    struct mp_image *copy = malloc(sizeof(*copy));
    *copy = *image;
    return copy;
}
static void mp_image_copy_attributes(struct mp_image *output, struct mp_image *input) {
    output->params = input->params;
    output->pts = input->pts;
}
static void av_buffer_unref(AVBufferRef **buffer) { *buffer = NULL; }
static AVBufferRef *av_hwframe_ctx_alloc(AVBufferRef *device) { return NULL; }
static int av_hwframe_ctx_init(AVBufferRef *pool) { return -1; }
static AVFrame *av_frame_alloc(void) { return calloc(1, sizeof(AVFrame)); }
static void av_frame_free(AVFrame **frame) { free(*frame); *frame = NULL; }
static int av_hwframe_get_buffer(AVBufferRef *pool, AVFrame *frame, int flags) { frame->hw_frames_ctx = pool; return 0; }
static struct mp_image *mp_image_from_av_frame(AVFrame *frame) {
    AVHWFramesContext *pool = (void *)frame->hw_frames_ctx->data;
    struct mp_image *image = calloc(1, sizeof(*image));
    image->w = pool->width;
    image->h = pool->height;
    image->imgfmt = IMGFMT_CUDA;
    image->hwctx = frame->hw_frames_ctx;
    image->params.hw_subfmt = IMGFMT_NV12;
    image->planes[0] = (void *)(uintptr_t)10000;
    image->planes[1] = (void *)(uintptr_t)20000;
    image->stride[0] = image->stride[1] = image->w;
    return image;
}
static void mp_frame_unref(struct mp_frame *frame) { free(frame->data); *frame = (struct mp_frame){0}; }
static bool mp_pin_in_needs_data(struct mp_pin *pin) { return true; }
static struct mp_frame mp_pin_out_read(struct mp_pin *pin) {
    return pin->offset < pin->count ? pin->frames[pin->offset++] : (struct mp_frame){0};
}
static void mp_pin_in_write(struct mp_pin *pin, struct mp_frame frame) { pin->frames[pin->count++] = frame; }
static void mp_filter_internal_mark_failed(struct mp_filter *filter) { filter->failed = true; }
static void mp_filter_internal_mark_progress(struct mp_filter *filter) {}
static struct mp_filter *mp_filter_create(struct mp_filter *parent, const struct mp_filter_info *info) { return NULL; }
static void mp_filter_add_pin(struct mp_filter *filter, int direction, const char *name) {}
#endif
