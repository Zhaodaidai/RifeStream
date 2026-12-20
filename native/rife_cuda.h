#ifndef RIFE_CUDA_H
#define RIFE_CUDA_H
#include <stdint.h>

#if defined(_WIN32) && defined(RIFE_CUDA_BUILD)
#define RIFE_EXPORT __declspec(dllexport)
#else
#define RIFE_EXPORT
#endif
#ifdef __cplusplus
extern "C" {
#endif

#define RIFE_CUDA_ABI 3
struct rife_cuda_config {
    uint32_t abi;
    int width;
    int height;
    int scene;
    int gpu;
    const char *model;
    const char *library;
    const char *config;
    void *cuda_context;
    void *decode_stream;
};

struct rife_cuda_frame {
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

struct rife_cuda_request {
    uint64_t sequence;
    struct rife_cuda_frame frames[2];
    struct rife_cuda_frame output;
    float fraction;
};

RIFE_EXPORT void *rife_cuda_create(const struct rife_cuda_config *, char *, int);
RIFE_EXPORT int rife_cuda_render(void *, const struct rife_cuda_request *, char *, int);
RIFE_EXPORT void rife_cuda_destroy(void *);

// Render returns 1 for a scene cut. FXFG writes multiplier-1 NV12 or P010 frames.
struct rife_fx_pair {
    struct rife_cuda_frame left, right, out[3];
    int multiplier;
};
RIFE_EXPORT int rife_cuda_fx(void *, const struct rife_fx_pair *, char *, int);
// continuous=1 only when left is the previous successful submission's right.
RIFE_EXPORT int rife_cuda_fx_stream(void *, const struct rife_fx_pair *, int continuous, char *, int);
typedef int (*rife_cuda_fx_stream_fn)(void *, const struct rife_fx_pair *, int, char *, int);
typedef int (*rife_cuda_fx_fn)(void *, const struct rife_fx_pair *, char *, int);

typedef void *(*rife_cuda_create_fn)(const struct rife_cuda_config *, char *, int);
typedef int (*rife_cuda_render_fn)(void *, const struct rife_cuda_request *, char *, int);
typedef void (*rife_cuda_destroy_fn)(void *);

#ifdef __cplusplus
}
#endif
#endif
