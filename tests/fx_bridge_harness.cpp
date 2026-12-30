// Real GPU smoke test for the production CUDA/D3D11 FXFG bridge.
#include <windows.h>
#include <cuda.h>
#include <filesystem>
#include <stdexcept>
#include <string>
#include <vector>
#include <cstdio>
#include "rife_cuda.h"
namespace {
void checked(CUresult rc) {
    if (rc != CUDA_SUCCESS) throw std::runtime_error("CUDA error " + std::to_string(rc));
}
}
#include "fx_bridge.h"
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    CUcontext context=nullptr;
    CUstream stream=nullptr;
    try {
        checked(cuInit(0));
        checked(cuCtxCreate(&context,0,0));
        checked(cuStreamCreate(&stream,CU_STREAM_NON_BLOCKING));
        for (int depth : {8,10}) for (int n=2;n<=4;++n) {
            rife_cuda_frame frames[5]{};
            std::vector<CUdeviceptr> allocations;
            for (auto &f : frames) {
                f.width=128; f.height=96; f.bit_depth=depth; f.matrix=709;
                CUdeviceptr ptr; size_t pitch;
                checked(cuMemAllocPitch(&ptr,&pitch,f.width*(depth==10?2:1),f.height*3/2,16));
                allocations.push_back(ptr);
                f.y=ptr; f.uv=ptr+pitch*f.height; f.y_pitch=f.uv_pitch=pitch;
                if (depth==10) {
                    checked(cuMemsetD16(ptr,400u<<6,pitch*f.height/2));
                    checked(cuMemsetD16(f.uv,512u<<6,pitch*f.height/4));
                } else {
                    checked(cuMemsetD8(ptr,100,pitch*f.height));
                    checked(cuMemsetD8(f.uv,128,pitch*f.height/2));
                }
            }
            {
                FxBridge bridge;
                bridge.init(std::filesystem::u8path(argv[1]),frames[0],n);
                rife_fx_pair pair{}; pair.left=frames[0]; pair.right=frames[1]; pair.multiplier=n;
                for(int i=0;i<n-1;++i) pair.out[i]=frames[i+2];
                // Fresh history, continuous pair, then discontinuity/reset.
                for(bool continuous : {false,true,false}) {
                    bridge.run(pair,stream,continuous);
                    for(int i=0;i<n-1;++i) {
                        unsigned short value=0;
                        checked(cuMemcpyDtoH(&value,pair.out[i].y,depth==10?2:1));
                        int y=depth==10 ? value>>6 : value;
                        int target=depth==10 ? 400 : 100;
                        if(y<target-2 || y>target+2) throw std::runtime_error("Unexpected luma output");
                    }
                }
            }
            for(auto ptr : allocations) checked(cuMemFree(ptr));
            std::printf("PASS FXFG V2 %d-bit %dx fresh/continuous/reset\n",depth,n);
        }
        checked(cuStreamDestroy(stream)); stream=nullptr;
        checked(cuCtxDestroy(context)); context=nullptr;
        return 0;
    } catch(const std::exception &e) {
        std::fprintf(stderr,"FAIL: %s\n",e.what());
        if(stream) cuStreamDestroy(stream);
        if(context) cuCtxDestroy(context);
        return 1;
    }
}
