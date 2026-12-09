#include "native_filter_stubs.h"
#include "mpv/vf_rife_cuda.c"
#include <assert.h>
static struct rife_cuda_request requests[128];
static int rendered;
static int fake_render(void *handle, const struct rife_cuda_request *r, char *error, int capacity) {
    requests[rendered++] = *r; return 0;
}
static void run_case(int n, int d, int count, bool variable, bool scaled) {
    AVCUDADeviceContext cuda = {0}; AVHWDeviceContext device = {.hwctx=&cuda};
    AVHWFramesContext frames = {.device_ctx=&device,.width=scaled?4:8,.height=scaled?4:8,.sw_format=IMGFMT_NV12};
    AVBufferRef reference = {.data=(void *)&frames};
    struct priv state = {.backend=(void *)(uintptr_t)1,.pool=&reference,.factor_num=n,.factor_den=d,
        .render=fake_render,.source_width=8,.source_height=8};
    struct mp_pin input={0}, output={0}; struct mp_filter filter={.priv=&state,.ppins={&input,&output}};
    double times[8]={0};
    for (int i=0;i<count;++i) {
        struct mp_image *image=calloc(1,sizeof(*image)); image->w=image->h=8;
        image->imgfmt=IMGFMT_CUDA; image->hwctx=&reference; image->params.hw_subfmt=IMGFMT_NV12;
        image->params.repr.sys=PL_COLOR_SYSTEM_BT_709;
        image->planes[0]=(void *)(uintptr_t)(100+i); image->planes[1]=(void *)(uintptr_t)(200+i);
        image->stride[0]=image->stride[1]=8;
        if(i) times[i]=times[i-1]+(variable && i%2 ? .08 : .04);
        image->pts=times[i];image->nominal_fps=25;
        input.frames[input.count++]=MAKE_FRAME(MP_FRAME_VIDEO,image);
    }
    input.frames[input.count++]=MP_EOF_FRAME; rendered=0;
    for(int i=0;i<1000;++i) {process(&filter);assert(!filter.failed);if(output.count && output.frames[output.count-1].type==MP_FRAME_EOF)break;}
    int total=(count*n+d-1)/d;
    assert(output.count==total+1);
    int ri=0;
    for(int k=0;k<total;++k) {
        int source=k*d/n; double frac=(double)(k*d%n)/n;
        double interval=source+1<count ? times[source+1]-times[source] : count>1 ? times[count-1]-times[count-2] : .04;
        struct mp_image *image=output.frames[k].data;
        assert(fabs(image->pts-(times[source]+interval*frac))<1e-6);
        assert(fabs(image->pkt_duration-interval*d/n)<1e-6);
        assert(fabs(image->nominal_fps-25.0*n/d)<1e-6);
        assert(image->w==(scaled?4:8));
        if(scaled || (frac>0 && source+1<count)) {
            const struct rife_cuda_request *q=&requests[ri++];
            assert(fabs(q->fraction-(source+1<count?frac:0))<1e-6);
            assert(q->frames[0].y==(uint64_t)(100+source));
            assert(q->frames[1].y==(uint64_t)(100+(source+1<count?source+1:source)));
        } else assert(image->planes[0]==(void *)(uintptr_t)(100+source));
        free(image);
    }
    assert(ri==rendered); reset(&filter);
    assert(!state.count && !state.phase && !state.eof && !state.output_tick && !state.pair_tick);
    for(int i=0;i<2;++i) assert(!state.queue[i]);
}
int main(void) {
    int ratios[][2]={{1,1},{2,1},{5,2},{3,1},{7,2},{4,1}};
    for(int r=0;r<6;++r)for(int n=1;n<=5;++n)for(int s=0;s<2;++s)for(int v=0;v<2;++v)run_case(ratios[r][0],ratios[r][1],n,v,s);
    puts("PASS 120 cases: 1x/2x/2.5x/3x/3.5x/4x, CFR/VFR, scaling, two-frame requests, EOF and reset");return 0;
}
