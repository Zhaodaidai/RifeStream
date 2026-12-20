#include "rife_cuda.h"
#include "aji.h"
#include <windows.h>
#include <cuda.h>
#include <array>
#include <cstdio>
#include <filesystem>
#include <memory>
#include <stdexcept>
#include <string>

namespace {
void checked(CUresult result) {
    if (result == CUDA_SUCCESS) return;
    const char *text = nullptr; cuGetErrorString(result, &text);
    throw std::runtime_error(text ? text : "CUDA driver operation failed");
}
struct ContextScope {
    explicit ContextScope(CUcontext context) { checked(cuCtxPushCurrent(context)); }
    ~ContextScope() { CUcontext old = nullptr; cuCtxPopCurrent(&old); }
};
#define AJI_FUNCTIONS(X) \
 X(aji_create) X(aji_configure) X(aji_current_log) X(aji_last_error) X(aji_destroy) \
 X(aji_rife_factor) X(aji_rife_ids_supported) X(aji_infer_rife_ids) X(aji_resize_frame) \
 X(aji_stream_policy_version_for_config)
struct Aji {
    HMODULE library = nullptr;
#define FIELD(fn) decltype(&::fn) fn = nullptr;
    AJI_FUNCTIONS(FIELD)
#undef FIELD
    template<class T> void bind(T &function, const char *name) {
        function = reinterpret_cast<T>(GetProcAddress(library, name));
        if (!function) throw std::runtime_error(std::string("Missing Frelio/libaji ABI: ") + name);
    }
    void open(const char *path) {
        library = LoadLibraryExW(std::filesystem::u8path(path).c_str(), nullptr,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
        if (!library) throw std::runtime_error("Cannot load Frelio aji.dll (Windows error " + std::to_string(GetLastError()) + ")");
#define BIND(fn) bind(fn, #fn);
        AJI_FUNCTIONS(BIND)
#undef BIND
    }
    ~Aji() { if (library) FreeLibrary(library); }
};
aji_frame view(const rife_cuda_frame &f) {
    aji_frame a{}; a.width = f.width; a.height = f.height;
    a.format = f.bit_depth == 10 ? AJI_FMT_P010 : AJI_FMT_NV12;
    a.matrix = f.matrix == 601 ? AJI_MATRIX_BT601 : AJI_MATRIX_BT709;
    a.range = f.full_range ? AJI_RANGE_FULL : AJI_RANGE_LIMITED; a.siting = AJI_SITING_LEFT;
    a.plane[0] = reinterpret_cast<void *>(f.y); a.plane[1] = reinterpret_cast<void *>(f.uv);
    a.stride[0] = f.y_pitch; a.stride[1] = f.uv_pitch; return a;
}
struct Surface {
    CUdeviceptr memory = 0;
    size_t pitch = 0;
    aji_frame frame{};
    uint64_t source_id = UINT64_MAX;
    void prepare(const aji_frame &source, int w, int h) {
        if (!memory) checked(cuMemAllocPitch(&memory, &pitch, w * (source.format == AJI_FMT_P010 ? 2 : 1), h * 3 / 2, 16));
        frame = source; frame.width = w; frame.height = h;
        frame.plane[0] = reinterpret_cast<void *>(memory);
        frame.plane[1] = reinterpret_cast<void *>(memory + pitch * h);
        frame.stride[0] = frame.stride[1] = pitch;
    }
};
}
#include "fx_bridge.h"
namespace {
struct Backend {
    std::unique_ptr<FxBridge> fx;
    std::filesystem::path fx_path;
    int fx_n = 0;
    Aji aji;
    aji_ctx *session = nullptr;
    CUcontext context = nullptr;
    CUstream stream = nullptr, decode_stream = nullptr;
    CUevent decoded = nullptr, anchor_ready = nullptr;
    // The MPV thread owns FXFG. The lookahead worker exclusively owns
    // the AJI session, resize slots and inference stream while running.
    CUstream fx_stream = nullptr;
    CUevent fx_decoded = nullptr;
    std::array<Surface, 2> scaled;
    int width = 0, height = 0;
    bool scene = true;
    std::string models, config;
    void initialize(const rife_cuda_config &c) {
        if (c.abi != RIFE_CUDA_ABI || !c.cuda_context || !c.model || !c.library || !c.config ||
            c.width <= 0 || c.height <= 0 || c.width % 2 || c.height % 2 || c.width > 8192 || c.height > 8192)
            throw std::runtime_error("Invalid native RIFE configuration/ABI");
        context = static_cast<CUcontext>(c.cuda_context); ContextScope scope(context);
        CUdevice device; checked(cuCtxGetDevice(&device));
        if (device != c.gpu) throw std::runtime_error("RIFE and MPV must use the same NVIDIA GPU");
        int major = 0; checked(cuDeviceGetAttribute(&major, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR, device));
        if (major < 8) throw std::runtime_error("Native CUDA RIFE requires RTX 30-series or newer");
        width = c.width; height = c.height; scene = c.scene != 0;
        checked(cuStreamCreate(&stream, CU_STREAM_NON_BLOCKING));
        decode_stream = static_cast<CUstream>(c.decode_stream);
        checked(cuEventCreate(&decoded, CU_EVENT_DISABLE_TIMING));
        checked(cuEventCreate(&anchor_ready, CU_EVENT_DISABLE_TIMING | CU_EVENT_BLOCKING_SYNC));
        fx_path = std::filesystem::u8path(c.library).parent_path() / "frayxel_gpu.dll";
        aji.open(c.library); config = c.config;
        models = std::filesystem::u8path(c.model).parent_path().u8string();
        if (aji.aji_stream_policy_version_for_config(config.c_str()) < 1)
            throw std::runtime_error("Frelio libaji does not support cached-only native policy");
        aji_create_params params{}; params.api_version = AJI_API_VERSION;
        params.cuda_context = context; params.conf_path = config.c_str();
        params.model_dir = models.c_str(); params.rife_model_dir = models.c_str();
        params.slot = 1; params.async_build = 2;
        session = aji.aji_create(&params);
        if (!session) throw std::runtime_error("Creating Frelio libaji session failed");
        int w = 0, h = 0;
        if (aji.aji_configure(session, width, height, 24.0, &w, &h) < 0)
            throw std::runtime_error("Configuring RIFE: " + last_error());
        int num = 0, den = 0;
        if (aji.aji_rife_factor(session, &num, &den) != 1 || num != 2 || den != 1 || w != width || h != height ||
            aji.aji_rife_ids_supported(session) != 1)
            throw std::runtime_error("RIFE configuration/identity ABI is unavailable: " + last_error());
        const char *log = aji.aji_current_log(session);
        const std::string evidence = log ? log : "";
        const std::string name = std::filesystem::u8path(c.model).stem().u8string();
        if (evidence.find("Native kernels: " + name + " (") == std::string::npos)
            throw std::runtime_error("Native CUDA kernels unavailable; refusing engine fallback. " + evidence);
        fprintf(stderr, "%s\n", evidence.c_str());
    }
    std::string last_error() { const char *s = aji.aji_last_error(session); return s ? s : "unknown libaji error"; }
    static void validate(const rife_cuda_frame &f) {
        const int bytes = f.bit_depth == 10 ? 2 : 1;
        if (f.width <= 0 || f.height <= 0 || f.width % 2 || f.height % 2 || !f.y || !f.uv ||
            (f.bit_depth != 8 && f.bit_depth != 10) || f.y_pitch < f.width * bytes || f.uv_pitch < f.width * bytes)
            throw std::runtime_error("Invalid NV12/P010 CUDA frame");
    }
    void copy(const aji_frame &in, const aji_frame &out) {
        for (int p = 0; p < 2; ++p) {
            CUDA_MEMCPY2D c{}; c.srcMemoryType = c.dstMemoryType = CU_MEMORYTYPE_DEVICE;
            c.srcDevice = reinterpret_cast<CUdeviceptr>(in.plane[p]); c.dstDevice = reinterpret_cast<CUdeviceptr>(out.plane[p]);
            c.srcPitch = in.stride[p]; c.dstPitch = out.stride[p];
            c.WidthInBytes = out.width * (out.format == AJI_FMT_P010 ? 2 : 1); c.Height = out.height / (p ? 2 : 1);
            checked(cuMemcpy2DAsync(&c, stream));
        }
    }
    int render(const rife_cuda_request &r) {
        ContextScope scope(context);
        if (!(r.fraction >= 0 && r.fraction < 1) || r.sequence >= uint64_t(INT64_MAX - 2))
            throw std::runtime_error("Invalid RIFE interpolation time/identity");
        for (const auto &f : r.frames) validate(f);
        validate(r.output);
        if (r.output.width != width || r.output.height != height ||
            r.frames[0].width != r.frames[1].width || r.frames[0].height != r.frames[1].height ||
            r.frames[0].bit_depth != r.frames[1].bit_depth || r.output.bit_depth != r.frames[0].bit_depth ||
            r.frames[0].width < width || r.frames[0].height < height)
            throw std::runtime_error("RIFE input/output format mismatch");
        checked(cuEventRecord(decoded, decode_stream)); checked(cuStreamWaitEvent(stream, decoded, 0));
        aji_frame inputs[2] = {view(r.frames[0]), view(r.frames[1])};
        const aji_frame output = view(r.output);
        // The filter assigns consecutive frame IDs and skips two on reset.
        // Alternating slots retain B when [A,B] advances to [B,C]. Never
        // retain a decoder pointer: only the owned, resized pixels survive.
        if (inputs[0].width != width || inputs[0].height != height) {
            const int needed = r.fraction == 0 ? 1 : 2;
            for (int i = 0; i < needed; ++i) {
                const uint64_t id = r.sequence + i;
                auto &slot = scaled[id & 1];
                slot.prepare(inputs[i], width, height);
                if (slot.source_id != id) {
                    slot.source_id = UINT64_MAX;
                    if (aji.aji_resize_frame(session, &inputs[i], &slot.frame, stream) < 0)
                        throw std::runtime_error("RIFE GPU resize: " + last_error());
                    slot.source_id = id;
                }
                inputs[i] = slot.frame;
            }
        }
        int status = AJI_SCENE;
        if (r.fraction != 0) status = aji.aji_infer_rife_ids(session, &inputs[0], int64_t(r.sequence),
            &inputs[1], int64_t(r.sequence + 1), r.fraction, &output, stream, scene ? -1 : 0);
        if (status == AJI_SCENE) copy(inputs[0], output);
        else if (status < 0) throw std::runtime_error("Native CUDA RIFE inference: " + last_error());
        // Publish only completed anchors, including copies and resize work.
        // On the lookahead path this fence blocks the worker, not MPV.
        checked(cuEventRecord(anchor_ready, stream));
        checked(cuEventSynchronize(anchor_ready));
        return r.fraction != 0 && status == AJI_SCENE;
    }
    void generate(const rife_fx_pair &pair, bool continuous) {
        ContextScope scope(context);
        int n = pair.multiplier;
        if (n < 2 || n > 4) throw std::runtime_error("Invalid FXFG multiplier");
        auto check = [&](const rife_cuda_frame &f) {
            validate(f);
            if (f.width != width || f.height != height || f.bit_depth != pair.left.bit_depth ||
                f.matrix != pair.left.matrix || f.full_range != pair.left.full_range)
                throw std::runtime_error("FXFG needs matching NV12/P010 frames");
        };
        check(pair.left); check(pair.right);
        for (int i=0;i<n-1;i++) check(pair.out[i]);
        if (!fx || fx_n != n || fx->depth != pair.left.bit_depth || fx->matrix != pair.left.matrix || fx->full != pair.left.full_range) {
            auto bridge = std::make_unique<FxBridge>();
            bridge->init(fx_path, pair.left, n);
            fx = std::move(bridge); fx_n = n;
        }
        if (!fx_stream) checked(cuStreamCreate(&fx_stream, CU_STREAM_NON_BLOCKING));
        if (!fx_decoded) checked(cuEventCreate(&fx_decoded, CU_EVENT_DISABLE_TIMING));
        checked(cuEventRecord(fx_decoded, decode_stream));
        checked(cuStreamWaitEvent(fx_stream, fx_decoded, 0));
        fx->run(pair, fx_stream, continuous);
    }
    ~Backend() {
        if (!context || cuCtxPushCurrent(context) != CUDA_SUCCESS) return;
        if (stream) cuStreamSynchronize(stream);
        if (fx_stream) cuStreamSynchronize(fx_stream);
        fx.reset();
        if (fx_decoded) cuEventDestroy(fx_decoded);
        if (fx_stream) cuStreamDestroy(fx_stream);
        if (session && aji.aji_destroy) aji.aji_destroy(&session);
        for (auto &s : scaled) if (s.memory) cuMemFree(s.memory);
        if (anchor_ready) cuEventDestroy(anchor_ready);
        if (decoded) cuEventDestroy(decoded);
        if (stream) cuStreamDestroy(stream);
        CUcontext old = nullptr; cuCtxPopCurrent(&old);
    }
};
void error_text(char *out, int size, const char *message) { if (out && size > 0) snprintf(out, size, "%s", message); }
}
extern "C" RIFE_EXPORT void *rife_cuda_create(const rife_cuda_config *config, char *error, int size) {
    try {
        if (!config) throw std::runtime_error("Missing RIFE configuration");
        auto result = std::make_unique<Backend>(); result->initialize(*config); return result.release();
    } catch (const std::exception &e) { error_text(error, size, e.what()); return nullptr; }
}
extern "C" RIFE_EXPORT int rife_cuda_render(void *handle, const rife_cuda_request *request, char *error, int size) {
    try {
        if (!handle || !request) throw std::runtime_error("Missing RIFE session/request");
        return static_cast<Backend *>(handle)->render(*request);
    } catch (const std::exception &e) { error_text(error, size, e.what()); return -1; }
}
// Presence signals that render and fx_stream may overlap on one session.
extern "C" RIFE_EXPORT int rife_cuda_parallel_fx() { return 1; }
extern "C" RIFE_EXPORT int rife_cuda_fx_stream(void *handle, const rife_fx_pair *pair, int continuous, char *error, int size) {
    try {
        if (!handle || !pair) throw std::runtime_error("Missing FXFG request");
        static_cast<Backend *>(handle)->generate(*pair, continuous != 0); return 0;
    } catch (const std::exception &e) { error_text(error, size, e.what()); return -1; }
}
extern "C" RIFE_EXPORT int rife_cuda_fx(void *handle, const rife_fx_pair *pair, char *error, int size) {
    return rife_cuda_fx_stream(handle, pair, 0, error, size);
}
extern "C" RIFE_EXPORT void rife_cuda_destroy(void *handle) { delete static_cast<Backend *>(handle); }
