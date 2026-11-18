#ifndef DISTILDRBA_CUDA_H
#define DISTILDRBA_CUDA_H
#include <stdint.h>

#if defined(_WIN32) && defined(DISTILDRBA_CUDA_BUILD)
#define DISTILDRBA_EXPORT __declspec(dllexport)
#else
#define DISTILDRBA_EXPORT
#endif
#ifdef __cplusplus
extern "C" {
#endif

#define DISTILDRBA_CUDA_ABI 2
struct distildrba_cuda_config {
    uint32_t abi;
    int width;
    int height;
    int scene;
    int gpu;
    const char *engine;
    void *cuda_context;
    void *decode_stream;
};

struct distildrba_cuda_frame {
    uint64_t y;
    uint64_t uv;
    int y_pitch;
    int uv_pitch;
    int width;
    int height;
    int full_range;
    int matrix;
    int bit_depth;
};

struct distildrba_cuda_request {
    uint64_t sequence;
    struct distildrba_cuda_frame frames[4];
    struct distildrba_cuda_frame output;
    float fraction;
};

DISTILDRBA_EXPORT void *distildrba_cuda_create(const struct distildrba_cuda_config *, char *, int);
DISTILDRBA_EXPORT int distildrba_cuda_render(void *, const struct distildrba_cuda_request *, char *, int);
DISTILDRBA_EXPORT void distildrba_cuda_destroy(void *);

typedef void *(*distildrba_cuda_create_fn)(const struct distildrba_cuda_config *, char *, int);
typedef int (*distildrba_cuda_render_fn)(void *, const struct distildrba_cuda_request *, char *, int);
typedef void (*distildrba_cuda_destroy_fn)(void *);

#ifdef __cplusplus
}
#endif
#endif
