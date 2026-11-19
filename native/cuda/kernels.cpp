#include "kernels.h"
#include "kernel_source.h"
#include <nvrtc.h>
#include <stdexcept>
#include <string>
#include <vector>

namespace {
void driver_checked(CUresult result)
{
    if (result == CUDA_SUCCESS)
        return;
    const char *message = nullptr;
    cuGetErrorString(result, &message);
    throw std::runtime_error(message ? message : "CUDA driver operation failed");
}

void compiler_checked(nvrtcResult result)
{
    if (result != NVRTC_SUCCESS)
        throw std::runtime_error(nvrtcGetErrorString(result));
}

struct Program {
    nvrtcProgram handle = nullptr;
    ~Program() { if (handle) nvrtcDestroyProgram(&handle); }
};
}

void RuntimeKernels::initialize(CUdevice device)
{
    int major = 0, minor = 0;
    driver_checked(cuDeviceGetAttribute(&major, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR, device));
    driver_checked(cuDeviceGetAttribute(&minor, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR, device));
    std::string architecture = "--gpu-architecture=compute_" + std::to_string(major) + std::to_string(minor);
    const char *options[] = {architecture.c_str(), "--std=c++14"};
    Program program;
    compiler_checked(nvrtcCreateProgram(&program.handle, distildrba_kernel_source,
                                        "distildrba_kernels.cu", 0, nullptr, nullptr));
    nvrtcResult status = nvrtcCompileProgram(program.handle, 2, options);
    if (status != NVRTC_SUCCESS) {
        size_t size = 0;
        compiler_checked(nvrtcGetProgramLogSize(program.handle, &size));
        std::vector<char> log(size + 1, 0);
        compiler_checked(nvrtcGetProgramLog(program.handle, log.data()));
        throw std::runtime_error("DistilDRBA NVRTC compilation failed: " + std::string(log.data()));
    }
    size_t size = 0;
    compiler_checked(nvrtcGetPTXSize(program.handle, &size));
    std::vector<char> ptx(size);
    compiler_checked(nvrtcGetPTX(program.handle, ptx.data()));
    driver_checked(cuModuleLoadData(&module, ptx.data()));
    driver_checked(cuModuleGetFunction(&pack_kernel, module, "pack_nv12"));
    driver_checked(cuModuleGetFunction(&fill_kernel, module, "fill_value"));
    driver_checked(cuModuleGetFunction(&difference_kernel, module, "difference"));
    driver_checked(cuModuleGetFunction(&unpack_kernel, module, "unpack_nv12"));
}

void RuntimeKernels::release()
{
    if (module)
        cuModuleUnload(module);
    module = nullptr;
}

void RuntimeKernels::pack(const distildrba_cuda_frame &frame, float *data,
                          int width, int height, int target_width, int target_height, cudaStream_t stream)
{
    auto input = frame;
    void *arguments[] = {&input, &data, &width, &height, &target_width, &target_height};
    driver_checked(cuLaunchKernel(pack_kernel, (width + 15) / 16, (height + 15) / 16, 1,
                                  16, 16, 1, 0, stream, arguments, nullptr));
}

void RuntimeKernels::fill(float *data, int count, float value, cudaStream_t stream)
{
    void *arguments[] = {&data, &count, &value};
    driver_checked(cuLaunchKernel(fill_kernel, (count + 255) / 256, 1, 1,
                                  256, 1, 1, 0, stream, arguments, nullptr));
}

void RuntimeKernels::difference(const float *first, const float *second, float *sum,
                                int count, cudaStream_t stream)
{
    void *arguments[] = {&first, &second, &sum, &count};
    driver_checked(cuLaunchKernel(difference_kernel, (count + 255) / 256, 1, 1,
                                  256, 1, 1, 0, stream, arguments, nullptr));
}

void RuntimeKernels::unpack(const float *result, const float *original, const float *cut,
                            const distildrba_cuda_frame &frame, int width, int height,
                            bool scene, cudaStream_t stream)
{
    auto output = frame;
    void *arguments[] = {&result, &original, &cut, &output, &width, &height, &scene};
    driver_checked(cuLaunchKernel(unpack_kernel, (frame.width / 2 + 15) / 16, (frame.height / 2 + 15) / 16,
                                  1, 16, 16, 1, 0, stream, arguments, nullptr));
}
