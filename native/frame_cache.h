#pragma once
#include "distildrba_cuda.h"
#include <stdexcept>

// Policy/state live in Rust. Only descriptors and four allocation indices cross the ABI.
struct RifeFramePlan { int order[4]; int first, prepare, rebind, window; float timestep; };
static_assert(sizeof(RifeFramePlan) == 36);
static_assert(sizeof(distildrba_cuda_frame) == 48);
extern "C" {
void *rife_core_create();
int rife_core_plan(void *, uint64_t, const distildrba_cuda_frame *, float, RifeFramePlan *);
void rife_core_destroy(void *);
}
class FrameCache {
    void *handle = rife_core_create();
public:
    FrameCache() = default;
    FrameCache(const FrameCache &) = delete;
    ~FrameCache() { rife_core_destroy(handle); }
    RifeFramePlan plan(const distildrba_cuda_request &request) {
        RifeFramePlan result{};
        if (rife_core_plan(handle, request.sequence, request.frames, request.fraction, &result))
            throw std::runtime_error("Invalid Rust frame plan");
        return result;
    }
};

extern "C" {
void *rife_engine_read(const char *, const unsigned char **, size_t *);
void rife_engine_destroy(void *);
}
class EngineBytes {
    void *handle;
public:
    const unsigned char *data = nullptr;
    size_t size = 0;
    explicit EngineBytes(const char *path) : handle(nullptr) {
        handle = rife_engine_read(path, &data, &size);
        if (!handle) throw std::runtime_error("Cannot read TensorRT engine");
    }
    EngineBytes(const EngineBytes &) = delete;
    ~EngineBytes() { rife_engine_destroy(handle); }
};
