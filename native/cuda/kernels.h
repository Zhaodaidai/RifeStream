#pragma once
#include <cuda_runtime.h>
#include <cuda.h>
#include "distildrba_cuda.h"

struct RuntimeKernels {
    CUmodule module = nullptr;
    CUfunction pack_kernel = nullptr, fill_kernel = nullptr;
    CUfunction difference_kernel = nullptr, unpack_kernel = nullptr;
    void initialize(CUdevice);
    void release();
    void pack(const distildrba_cuda_frame &, float *, int, int, int, int, cudaStream_t);
    void fill(float *, int, float, cudaStream_t);
    void difference(const float *, const float *, float *, int, cudaStream_t);
    void unpack(const float *, const float *, const float *, const distildrba_cuda_frame &,
                int, int, bool, cudaStream_t);
};
