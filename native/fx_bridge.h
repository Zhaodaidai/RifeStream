// D3D11 immediate context owned by this filter. The packed NV12/P010 buffer is
// registered once with CUDA; no CPU staging or decoded frame ownership here.
#include <d3d11.h>
#include <d3dcompiler.h>
#include <cudaD3D11.h>
#include <wrl/client.h>
#include "vendor/frayxel/include/frayxel_rt_d3d11.h"

namespace {
using Microsoft::WRL::ComPtr;
void dxcheck(HRESULT hr) {
    if (FAILED(hr)) throw std::runtime_error("FXFG D3D11 HRESULT " + std::to_string(hr));
}
struct FxTexture {
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11ShaderResourceView> srv;
    ComPtr<ID3D11UnorderedAccessView> uav;
    void init(ID3D11Device *dev, UINT w, UINT h, DXGI_FORMAT format) {
        D3D11_TEXTURE2D_DESC d{};
        d.Width=w; d.Height=h; d.MipLevels=d.ArraySize=d.SampleDesc.Count=1;
        d.Format=format;
        d.BindFlags=D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS;
        dxcheck(dev->CreateTexture2D(&d,nullptr,&texture));
        dxcheck(dev->CreateShaderResourceView(texture.Get(),nullptr,&srv));
        dxcheck(dev->CreateUnorderedAccessView(texture.Get(),nullptr,&uav));
    }
};
struct FxBridge {
    HMODULE dll=nullptr;
    FxRtApi11 api{};
    FxRtStream11 *session=nullptr;
    ComPtr<ID3D11Device> dev;
    ComPtr<ID3D11DeviceContext> dc;
    ComPtr<ID3D11Buffer> nv12;
    ComPtr<ID3D11UnorderedAccessView> raw[3];
    size_t slot_bytes = 0;
    uint64_t frame_id = 0;
    bool has_history = false;
    ComPtr<ID3D11ComputeShader> unpack, pack;
    CUgraphicsResource resource=nullptr;
    FxTexture input, outputs[3];
    unsigned pitch=0, height=0;
    int matrix=0, full=0, depth=0;
    ~FxBridge() {
        if (session) api.destroy(session);
        if (resource) cuGraphicsUnregisterResource(resource);
        if (dll) FreeLibrary(dll);
    }
    void init(const std::filesystem::path &path, const rife_cuda_frame &f, int n) {
        dll=LoadLibraryExW(path.c_str(),nullptr,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
        auto get=dll ? reinterpret_cast<FxRtGetApi11Fn>(GetProcAddress(dll,"fxGetRealtimeApiD3D11")) : nullptr;
        api.structSize=sizeof(api);
        if (!get || get(FXRT_ABI_V2,&api)!=FXRT_OK || api.abiVersion!=FXRT_ABI_V2 ||
            api.structSize<sizeof(api) || !api.getCaps || !api.create || !api.queryFormat ||
            !api.submit || !api.reset || !api.destroy || !api.lastError)
            throw std::runtime_error("Cannot load Frayxel D3D11 V2 SDK");
        CUdevice gpu; checked(cuCtxGetDevice(&gpu));
        ComPtr<IDXGIFactory1> factory;
        dxcheck(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
        for (UINT i=0;;i++) {
            ComPtr<IDXGIAdapter1> adapter;
            dxcheck(factory->EnumAdapters1(i,&adapter));
            CUdevice id;
            if (cuD3D11GetDevice(&id,adapter.Get())!=CUDA_SUCCESS || id!=gpu) continue;
            dxcheck(D3D11CreateDevice(adapter.Get(),D3D_DRIVER_TYPE_UNKNOWN,nullptr,0,nullptr,0,
                D3D11_SDK_VERSION,&dev,nullptr,&dc));
            break;
        }
        FxRtCaps11 device_caps{}; device_caps.structSize=sizeof(device_caps);
        if (api.getCaps(dev.Get(),&device_caps)!=FXRT_OK || !(device_caps.flags & FXRT_CAP_FLOW) ||
            device_caps.maxFlowMultiplier<static_cast<uint32_t>(n))
            throw std::runtime_error("FXFG multiplier unavailable on this GPU");
        FxRtConfig11 cfg{}; cfg.structSize=sizeof(cfg); cfg.algorithm=FXRT_FLOW; cfg.shaderVariant=FXRT_STANDARD;
        if (api.create(dev.Get(),&cfg,&session)!=FXRT_OK) throw std::runtime_error(api.lastError());
        depth=f.bit_depth;
        const auto format=depth==10 ? DXGI_FORMAT_R16G16B16A16_UNORM : DXGI_FORMAT_R8G8B8A8_UNORM;
        uint32_t caps=0;
        constexpr unsigned needed=FX_SDR_INPUT | FX_SDR_OUTPUT;
        if (api.queryFormat(session,format,&caps)!=FXRT_OK || (caps & needed)!=needed)
            throw std::runtime_error("FXFG texture precision unavailable on this GPU");
        height=f.height; pitch=(f.width*(depth==10?2:1)+3)&~3u; matrix=f.matrix; full=f.full_range;
        input.init(dev.Get(),f.width,height,format);
        for (int i=0;i<n-1;i++) outputs[i].init(dev.Get(),f.width,height,format);
        // Raw UAV offsets need 16-byte alignment, even for cropped video.
        slot_bytes = (size_t(pitch) * height * 3 / 2 + 15) & ~size_t(15);
        D3D11_BUFFER_DESC bd{};
        bd.ByteWidth = static_cast<UINT>(slot_bytes * (n - 1));
        bd.BindFlags=D3D11_BIND_UNORDERED_ACCESS; bd.MiscFlags=D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS;
        dxcheck(dev->CreateBuffer(&bd,nullptr,&nv12));
        D3D11_UNORDERED_ACCESS_VIEW_DESC u{}; u.Format=DXGI_FORMAT_R32_TYPELESS;
        u.ViewDimension=D3D11_UAV_DIMENSION_BUFFER; u.Buffer.NumElements=static_cast<UINT>(slot_bytes/4); u.Buffer.Flags=D3D11_BUFFER_UAV_FLAG_RAW;
        for (int i = 0; i < n - 1; ++i) {
            u.Buffer.FirstElement = i * u.Buffer.NumElements;
            dxcheck(dev->CreateUnorderedAccessView(nv12.Get(), &u, &raw[i]));
        }
        checked(cuGraphicsD3D11RegisterResource(&resource,nv12.Get(),0));
        std::string shader="#define W "+std::to_string(f.width)+"\n#define H "+std::to_string(height)+
            "\n#define TEN "+std::to_string(depth==10)+"\n#define P "+std::to_string(pitch)+"\n#define FULL "+std::to_string(full)+
            "\n#define BT601 "+std::to_string(matrix==601)+"\n";
        shader+=R"hlsl(
RWByteAddressBuffer plane : register(u0);
RWTexture2D<float4> dst : register(u1);
Texture2D<float4> src : register(t0);
static const float3 k=BT601 ? float3(.299,.587,.114) : float3(.2126,.7152,.0722);
// P010 stores its ten significant bits in bits 15..6 of each word.
static const uint bytes=TEN ? 2 : 1, bits=8*bytes;
static const float scale=TEN ? 4 : 1, peak=TEN ? 1023 : 255, center=128*scale;
static const float y0=FULL ? 0 : 16*scale, ys=FULL ? peak : 219*scale, cs=FULL ? peak : 224*scale;
float sampleAt(uint pos) {
 uint word=plane.Load(pos & ~3u) >> (8*(pos&3));
 return TEN ? ((word >> 6) & 1023) : (word & 255);
}
[numthreads(16,16,1)] void unpack(uint2 p:SV_DispatchThreadID) {
 if(p.x>=W || p.y>=H) return;
 uint uv=(H+p.y/2)*P+bytes*(p.x&~1u);
 float y=(sampleAt(p.y*P+bytes*p.x)-y0)/ys;
 float b=y+2*(1-k.b)*(sampleAt(uv)-center)/cs;
 float r=y+2*(1-k.r)*(sampleAt(uv+bytes)-center)/cs;
 dst[p]=float4(r,(y-k.r*r-k.b*b)/k.g,b,1);
}
uint encode(float v){ return uint(clamp(round(v),0,peak)) << (TEN ? 6 : 0); }
[numthreads(16,8,1)] void pack(uint2 p:SV_DispatchThreadID) {
 uint x=p.x*(4/bytes),y=p.y*2;
 if(x>=W || y>=H) return;
 uint a=0,b=0,c=0;
 [unroll] for(uint i=0;i<(2/bytes);i++) {
  uint2 q=uint2(x+2*i,y);
  float3 v0=src[q].rgb,v1=src[q+uint2(1,0)].rgb,v2=src[q+uint2(0,1)].rgb,v3=src[q+1].rgb;
  a|=(encode(y0+ys*dot(k,v0))|(encode(y0+ys*dot(k,v1))<<bits))<<(2*bits*i);
  b|=(encode(y0+ys*dot(k,v2))|(encode(y0+ys*dot(k,v3))<<bits))<<(2*bits*i);
  float3 avg=(v0+v1+v2+v3)*.25;
  float lum=dot(avg,k);
  c|=(encode(center+cs*(avg.b-lum)/(2*(1-k.b)))|(encode(center+cs*(avg.r-lum)/(2*(1-k.r)))<<bits))<<(2*bits*i);
 }
 x*=bytes;
 plane.Store(y*P+x,a); plane.Store((y+1)*P+x,b); plane.Store((H+p.y)*P+x,c);
}
)hlsl";
        auto compile=[&](const char *name, ID3D11ComputeShader **result){
            ComPtr<ID3DBlob> code,err;
            HRESULT hr=D3DCompile(shader.data(),shader.size(),nullptr,nullptr,nullptr,name,"cs_5_0",0,0,&code,&err);
            if (FAILED(hr) && err) throw std::runtime_error(static_cast<const char*>(err->GetBufferPointer()));
            dxcheck(hr);
            dxcheck(dev->CreateComputeShader(code->GetBufferPointer(),code->GetBufferSize(),nullptr,result));
        };
        compile("unpack",&unpack); compile("pack",&pack);
    }
    // Map the entire packed buffer once for all output slots. CUDA and D3D11
    // hand ownership back at unmap; callers still receive completed frames.
    void transfer(const rife_cuda_frame *frames, int count, CUstream stream, bool upload) {
        checked(cuGraphicsMapResources(1, &resource, stream));
        try {
            CUdeviceptr ptr;
            size_t bytes;
            checked(cuGraphicsResourceGetMappedPointer(&ptr, &bytes, resource));
            if (bytes < slot_bytes * count) throw std::runtime_error("Short FXFG staging buffer");
            for (int slot = 0; slot < count; ++slot) {
                const auto &f = frames[slot];
                for (int p = 0; p < 2; ++p) {
                    CUDA_MEMCPY2D c{};
                    c.srcMemoryType = c.dstMemoryType = CU_MEMORYTYPE_DEVICE;
                    c.srcDevice = p ? f.uv : f.y;
                    c.srcPitch = p ? f.uv_pitch : f.y_pitch;
                    c.dstDevice = ptr + slot * slot_bytes + p * pitch * height;
                    c.dstPitch = pitch;
                    if (!upload) {
                        std::swap(c.srcDevice, c.dstDevice);
                        std::swap(c.srcPitch, c.dstPitch);
                    }
                    c.WidthInBytes = f.width * (depth == 10 ? 2 : 1);
                    c.Height = height / (1 + p);
                    checked(cuMemcpy2DAsync(&c, stream));
                }
            }
        } catch (...) {
            cuGraphicsUnmapResources(1, &resource, stream);
            throw;
        }
        checked(cuGraphicsUnmapResources(1, &resource, stream));
    }
    void convert(ID3D11ShaderResourceView *src, int slot) {
        ID3D11UnorderedAccessView *views[] = {raw[slot].Get(), src ? nullptr : input.uav.Get()};
        dc->CSSetShader(src ? pack.Get() : unpack.Get(), nullptr, 0);
        dc->CSSetShaderResources(0, 1, &src);
        dc->CSSetUnorderedAccessViews(0, 2, views, nullptr);
        dc->Dispatch(src ? (pitch + 63) / 64 : (pitch / (depth == 10 ? 2 : 1) + 15) / 16,
                     (height + 15) / 16, 1);
        ID3D11UnorderedAccessView *empty[] = {nullptr, nullptr};
        dc->CSSetUnorderedAccessViews(0, 2, empty, nullptr);
        src = nullptr;
        dc->CSSetShaderResources(0, 1, &src);
    }
    void submit(const rife_cuda_frame &frame, int n, CUstream stream, bool prime) {
        transfer(&frame, 1, stream, true);
        convert(nullptr, 0);
        FxRtInput11 in{};
        in.structSize = sizeof(in);
        in.multiplier = n;
        in.current = input.srv.Get();
        in.frameId = ++frame_id;
        if (prime) {
            in.flags = FXRT_RESET_BEFORE;
        } else {
            for (int j = 0; j < n - 1; ++j) {
                in.outputs[j] = outputs[j].uav.Get();
                in.outputMask |= 1u << j;
            }
        }
        FxRtResult11 result{};
        result.structSize = sizeof(result);
        int rc = api.submit(session, &in, &result);
        if (rc < 0 || (!prime && (result.validMask != in.outputMask ||
            result.previousId != frame_id - 1 || result.currentId != frame_id))) {
            const char *message = api.lastError();
            throw std::runtime_error("Frayxel submit " + std::to_string(rc) + ": " +
                                     (message ? message : "invalid history or outputs"));
        }
    }
    void run(const rife_fx_pair &pair, CUstream stream, bool continuous) {
        // The SDK snapshots the right anchor. Never identify frames by CUDA
        // address: decoder pools recycle pointers across seeks and scenes.
        const bool prime = !continuous || !has_history;
        has_history = false;
        if (prime) submit(pair.left, pair.multiplier, stream, true);
        submit(pair.right, pair.multiplier, stream, false);
        const int count = pair.multiplier - 1;
        for (int i = 0; i < count; ++i) convert(outputs[i].srv.Get(), i);
        transfer(pair.out, count, stream, false);
        checked(cuStreamSynchronize(stream));
        has_history = true;
    }
};
}
