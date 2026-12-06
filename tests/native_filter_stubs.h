#ifndef NATIVE_FILTER_STUBS_H
#define NATIVE_FILTER_STUBS_H
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <wchar.h>
#include <pthread.h>
#include <time.h>
#include <stdatomic.h>
#include <errno.h>
#define mp_mutex pthread_mutex_t
#define mp_cond pthread_cond_t
#define mp_thread pthread_t
#define mp_mutex_init(mutex) pthread_mutex_init(mutex, NULL)
#define mp_mutex_destroy pthread_mutex_destroy
#define mp_mutex_lock pthread_mutex_lock
#define mp_mutex_trylock pthread_mutex_trylock
#define mp_mutex_unlock pthread_mutex_unlock
#define mp_cond_init(cond) pthread_cond_init(cond, NULL)
#define mp_cond_destroy pthread_cond_destroy
#define mp_cond_wait pthread_cond_wait
#define mp_cond_signal pthread_cond_signal
static bool stub_thread_failure;
static int stub_thread_create(pthread_t *thread, void *(*function)(void *), void *argument) {
    return stub_thread_failure ? EAGAIN : pthread_create(thread, NULL, function, argument);
}
#define mp_thread_create stub_thread_create
#define mp_thread_join(thread) pthread_join(thread, NULL)
#define MP_THREAD_VOID void *
#define MP_THREAD_RETURN() return NULL
static int64_t mp_time_ns(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (int64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}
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
    atomic_int *surface_refs;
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
static void mp_image_unrefp(struct mp_image **image) {
    if (*image && (*image)->surface_refs && atomic_fetch_sub((*image)->surface_refs, 1) == 1)
        free((*image)->surface_refs);
    free(*image);
    *image = NULL;
}
static bool stub_reference_failure;
static struct mp_image *mp_image_new_ref(struct mp_image *image) {
    if (stub_reference_failure)
        return NULL;
    struct mp_image *copy = malloc(sizeof(*copy));
    *copy = *image;
    if (copy->surface_refs)
        atomic_fetch_add(copy->surface_refs, 1);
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
