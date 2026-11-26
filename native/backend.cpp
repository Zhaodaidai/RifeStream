#include "distildrba_cuda.h"
#include "timing.h"
#include "frame_cache.h"
#include "startup_trace.h"
#include "cuda/kernels.h"
#include <NvInfer.h>
#include <NvInferPlugin.h>
#include <cuda.h>
#include <array>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>

namespace {
void checked(cudaError_t result)
{
    if (result != cudaSuccess)
        throw std::runtime_error(cudaGetErrorString(result));
}

struct ContextScope {
    explicit ContextScope(CUcontext context)
    {
        if (cuCtxPushCurrent(context) != CUDA_SUCCESS)
            throw std::runtime_error("Cannot activate MPV CUDA context");
    }
    ~ContextScope()
    {
        CUcontext previous = nullptr;
        cuCtxPopCurrent(&previous);
    }
};

struct Logger : nvinfer1::ILogger {
    std::string error;
    void log(Severity severity, const char *message) noexcept override
    {
        if (severity <= Severity::kERROR) {
            try { error = message; } catch (...) {}
        }
    }
};

struct Allocation {
    float *data = nullptr;
    void allocate(size_t count) { checked(cudaMalloc(reinterpret_cast<void **>(&data), count * sizeof(float))); }
    ~Allocation() { if (data) cudaFree(data); }
};

struct Backend {
    Logger logger;
    CUcontext cuda_context = nullptr;
    cudaStream_t stream = nullptr;
    cudaStream_t decode_stream = nullptr;
    cudaEvent_t decoded = nullptr;
    RuntimeKernels kernels;
    std::unique_ptr<nvinfer1::IRuntime> runtime;
    std::unique_ptr<nvinfer1::ICudaEngine> engine;
    std::unique_ptr<nvinfer1::IExecutionContext> execution;
    std::array<Allocation, 4> frames;
    Allocation result, time, cut;
    int width = 0, height = 0;
    bool scene = false;
    FrameCache cache;
    int bound_window = -1;

    void initialize(const distildrba_cuda_config &config)
    {
        StartupTrace startup;
        if (config.abi != DISTILDRBA_CUDA_ABI || !config.cuda_context || !config.engine ||
            config.width <= 0 || config.height <= 0 ||
            config.width % 64 || config.height % 64)
            throw std::runtime_error("Invalid native backend configuration/ABI");
        cuda_context = static_cast<CUcontext>(config.cuda_context);
        ContextScope scope(cuda_context);
        CUdevice device;
        if (cuCtxGetDevice(&device) != CUDA_SUCCESS || device != config.gpu)
            throw std::runtime_error("MPV Vulkan/CUDA GPU does not match the engine GPU; choose the same NVIDIA adapter");
        width = config.width;
        height = config.height;
        scene = config.scene != 0;
        checked(cudaStreamCreateWithFlags(&stream, cudaStreamNonBlocking));
        decode_stream = static_cast<cudaStream_t>(config.decode_stream);
        checked(cudaEventCreateWithFlags(&decoded, cudaEventDisableTiming));
        startup.mark("cuda_context_streams");
        kernels.initialize(device);
        startup.mark("cuda_kernels_nvrtc_and_module_load");
        if (!initLibNvInferPlugins(&logger, ""))
            throw std::runtime_error("TensorRT plugin initialization failed");
        startup.mark("tensorrt_plugins_init");
        std::ifstream input(std::filesystem::u8path(config.engine), std::ios::binary);
        if (!input)
            throw std::runtime_error("Cannot open TensorRT engine");
        std::vector<char> bytes((std::istreambuf_iterator<char>(input)), {});
        startup.mark("engine_file_read");
        runtime.reset(nvinfer1::createInferRuntime(logger));
        if (!runtime)
            throw std::runtime_error("TensorRT runtime creation failed");
        startup.mark("tensorrt_runtime_create");
        engine.reset(runtime->deserializeCudaEngine(bytes.data(), bytes.size()));
        if (!engine)
            throw std::runtime_error("Cannot load TensorRT engine: " + logger.error);
        startup.mark("engine_deserialize");
        execution.reset(engine->createExecutionContext());
        if (!execution)
            throw std::runtime_error("Cannot create TensorRT execution context");
        startup.mark("execution_context_create");
        int pixels = width * height;
        for (auto &frame : frames)
            frame.allocate(3 * pixels);
        result.allocate(3 * pixels);
        time.allocate(1);
        cut.allocate(1);
        startup.mark("gpu_buffer_allocate");
        if (engine->getNbIOTensors() != 5)
            throw std::runtime_error("Unexpected engine tensor count; rebuild using tools/prepare_native_engine.py");
        bind("prev", frames[0].data, {1, 3, height, width}, true);
        bind("center", frames[1].data, {1, 3, height, width}, true);
        bind("next", frames[2].data, {1, 3, height, width}, true);
        bind("timestep", time.data, {1, 1, 1, 1}, true);
        bind("output", result.data, {1, 3, height, width}, false);
        startup.mark("tensor_bind");
        startup.publish();
    }

    void bind(const char *name, float *address, nvinfer1::Dims4 expected, bool input)
    {
        bool found = false;
        for (int index = 0; index < engine->getNbIOTensors(); ++index)
            found |= std::string(engine->getIOTensorName(index)) == name;
        if (!found || engine->getTensorDataType(name) != nvinfer1::DataType::kFLOAT ||
            engine->getTensorLocation(name) != nvinfer1::TensorLocation::kDEVICE ||
            engine->getTensorFormat(name) != nvinfer1::TensorFormat::kLINEAR ||
            engine->getTensorIOMode(name) != (input ? nvinfer1::TensorIOMode::kINPUT : nvinfer1::TensorIOMode::kOUTPUT))
            throw std::runtime_error(std::string("Expected FP32 linear device tensor: ") + name);
        if (input && !execution->setInputShape(name, expected))
            throw std::runtime_error(std::string("Engine shape mismatch: ") + name);
        auto actual = execution->getTensorShape(name);
        if (actual.nbDims != 4)
            throw std::runtime_error(std::string("Invalid tensor rank: ") + name);
        for (int index = 0; index < 4; ++index)
            if (actual.d[index] != expected.d[index])
                throw std::runtime_error(std::string("Tensor dimensions mismatch: ") + name);
        if (!execution->setTensorAddress(name, address))
            throw std::runtime_error(std::string("Cannot bind tensor: ") + name);
    }

    void render(const distildrba_cuda_request &request)
    {
        ContextScope scope(cuda_context);
        if (!(request.fraction >= 0 && request.fraction < 1))
            throw std::runtime_error("Interpolation fraction must be between 0 and 1");
        for (const auto &frame : request.frames) {
            int bytes = frame.bit_depth == 10 ? 2 : 1;
            if (frame.width <= 0 || frame.height <= 0 || frame.width != request.frames[1].width || frame.height != request.frames[1].height ||
                frame.width % 2 || frame.height % 2 || !frame.y || !frame.uv ||
                (frame.bit_depth != 8 && frame.bit_depth != 10) ||
                frame.y_pitch < frame.width * bytes || frame.uv_pitch < frame.width * bytes)
                throw std::runtime_error("Invalid NV12/P010 CUDA source frame");
        }
        const auto &output = request.output;
        int bytes = output.bit_depth == 10 ? 2 : 1;
        if (output.width <= 0 || output.height <= 0 || output.width % 2 || output.height % 2 ||
            output.width > request.frames[1].width || output.height > request.frames[1].height ||
            output.width > width || output.height > height ||
            request.frames[1].width > output.width * 16 || request.frames[1].height > output.height * 16 ||
            output.bit_depth != request.frames[1].bit_depth ||
            !output.y || !output.uv || output.y_pitch < output.width * bytes || output.uv_pitch < output.width * bytes)
            throw std::runtime_error("Invalid NV12/P010 output frame");
        prepare_frames(request);
        const float *original = frames[cache.order[1]].data;
        if (request.fraction == 0) {
            finish(original, original, output, false);
            return;
        }
        bind_window(distildrba_window_offset(request.fraction));
        kernels.fill(time.data, 1, distildrba_window_time(request.fraction), stream);
        if (!execution->enqueueV3(stream))
            throw std::runtime_error("TensorRT inference failed: " + logger.error);
        finish(result.data, original, output, scene);
    }

    void prepare_frames(const distildrba_cuda_request &request)
    {
        if (cache.valid && cache.sequence == request.sequence)
            return;
        checked(cudaEventRecord(decoded, decode_stream));
        checked(cudaStreamWaitEvent(stream, decoded, 0));
        const int first = cache.advance(request);
        for (int i = first; i < 4; ++i)
            kernels.pack(request.frames[i], frames[cache.order[i]].data, width, height,
                         request.output.width, request.output.height, stream);
        bound_window = -1;
        if (!scene)
            return;
        checked(cudaMemsetAsync(cut.data, 0, sizeof(float), stream));
        kernels.difference(frames[cache.order[1]].data, frames[cache.order[2]].data,
                           cut.data, 3 * width * height, stream);
    }

    void bind_window(int offset)
    {
        if (bound_window == offset)
            return;
        if (!execution->setTensorAddress("prev", frames[cache.order[offset]].data) ||
            !execution->setTensorAddress("center", frames[cache.order[offset + 1]].data) ||
            !execution->setTensorAddress("next", frames[cache.order[offset + 2]].data))
            throw std::runtime_error("Cannot bind DistilDRBA window");
        bound_window = offset;
    }

    void finish(const float *data, const float *original,
                const distildrba_cuda_frame &output, bool scene_cut)
    {
        kernels.unpack(data, original, cut.data, output, width, height, scene_cut, stream);
        checked(cudaGetLastError());
        checked(cudaStreamSynchronize(stream));
    }

    ~Backend()
    {
        if (!cuda_context)
            return;
        if (cuCtxPushCurrent(cuda_context) != CUDA_SUCCESS)
            return;
        if (stream)
            cudaStreamSynchronize(stream);
        execution.reset();
        engine.reset();
        runtime.reset();
        for (auto &frame : frames) {
            if (frame.data) cudaFree(frame.data);
            frame.data = nullptr;
        }
        for (auto buffer : {&result, &time, &cut}) {
            if (buffer->data) cudaFree(buffer->data);
            buffer->data = nullptr;
        }
        kernels.release();
        if (decoded) cudaEventDestroy(decoded);
        if (stream) cudaStreamDestroy(stream);
        CUcontext previous = nullptr;
        cuCtxPopCurrent(&previous);
    }
};

void report(char *error, int capacity, const char *message)
{
    if (error && capacity > 0)
        std::snprintf(error, static_cast<size_t>(capacity), "%s", message);
}
}

extern "C" DISTILDRBA_EXPORT void *distildrba_cuda_create(const distildrba_cuda_config *config, char *error, int capacity)
{
    try {
        if (!config) throw std::runtime_error("Missing backend configuration");
        auto backend = std::make_unique<Backend>();
        backend->initialize(*config);
        return backend.release();
    } catch (const std::exception &exception) {
        report(error, capacity, exception.what());
        return nullptr;
    }
}

extern "C" DISTILDRBA_EXPORT int distildrba_cuda_render(void *handle, const distildrba_cuda_request *request, char *error, int capacity)
{
    try {
        if (!handle || !request) throw std::runtime_error("Missing render request");
        static_cast<Backend *>(handle)->render(*request);
        return 0;
    } catch (const std::exception &exception) {
        report(error, capacity, exception.what());
        return -1;
    }
}

extern "C" DISTILDRBA_EXPORT void distildrba_cuda_destroy(void *handle)
{
    delete static_cast<Backend *>(handle);
}
