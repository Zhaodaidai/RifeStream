#include "native_filter_stubs.h"
#include "mpv/vf_rife_cuda.c"
#include <assert.h>
static struct rife_cuda_request requests[128];
static int rendered;
static int fake_render(void *handle, const struct rife_cuda_request *r, char *error, int capacity) {
    requests[rendered++] = *r; return 0;
}
static void run_case(int n, int d, int count, bool variable, bool scaled, bool async) {
    AVCUDADeviceContext cuda = {0}; AVHWDeviceContext device = {.hwctx=&cuda};
    AVHWFramesContext frames = {.device_ctx=&device,.width=scaled?4:8,.height=scaled?4:8,.sw_format=IMGFMT_NV12};
    AVBufferRef reference = {.data=(void *)&frames};
    struct priv state = {.backend=(void *)(uintptr_t)1,.pool=&reference,.factor_num=n,.factor_den=d,
        .render=fake_render,.source_width=8,.source_height=8};
    struct mp_pin input={0}, output={0}; struct mp_filter filter={.priv=&state,.ppins={&input,&output}};
    if (async) assert(start_worker(&state));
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
    stop_worker(&state.job);
    assert(!state.count && !state.phase && !state.eof && !state.output_tick && !state.pair_tick);
    for(int i=0;i<2;++i) assert(!state.queue[i]);
}
static int generated;
static int fake_fx(void *handle, const struct rife_fx_pair *pair, int continuous, char *error, int capacity) {
    assert(pair->multiplier >= 2 && pair->multiplier <= 4);
    // Two consecutive runs separated by a cut, then a seek and a PTS gap.
    assert(continuous == (generated == 1 || generated == 3));
    generated++;
    return 0;
}
static void test_fx(int fx) {
    AVHWFramesContext frames = {.width=8,.height=8,.sw_format=IMGFMT_NV12};
    AVBufferRef ref = {.data=(void *)&frames};
    struct priv state = {.pool=&ref,.generate=fake_fx,.fx=fx};
    struct mp_pin in={0}, out={0};
    struct mp_filter filter={.priv=&state,.ppins={&in,&out}};
    generated=0;
    for (int i=0;i<7;i++) {
        struct mp_image *anchor=calloc(1,sizeof(*anchor));
        anchor->w=anchor->h=8; anchor->hwctx=&ref; anchor->pts=i/72.;
        anchor->nominal_fps=72; anchor->pkt_duration=1./72;
        state.cut=i==3;
        assert(queue_fx(&filter,anchor));
        while(state.pending_count) drain_fx(&filter);
    }
    assert(generated==4); // no optical flow into or out of a cut
    assert(queue_fx(&filter,NULL));
    while(state.pending_count) drain_fx(&filter);
    assert(out.count==7*fx);
    for(int i=0;i<out.count;i++) {
        struct mp_image *frame=out.frames[i].data;
        assert(fabs(frame->pts-i/(72.*fx))<1e-8);
        assert(fabs(frame->pkt_duration-1./(72*fx))<1e-8);
        assert(frame->nominal_fps==72*fx);
        free(frame);
    }
    assert(queue_fx(&filter,calloc(1,sizeof(struct mp_image))));
    reset(&filter);
    assert(!state.previous && !state.pending_count && !state.fx_history);
    for (int i=0;i<4;i++) {
        struct mp_image *anchor=calloc(1,sizeof(*anchor));
        anchor->pts=i/72. + (i>=2 ? 20. : 0.);
        anchor->pkt_duration=1./72;
        assert(queue_fx(&filter,anchor));
        while(state.pending_count) drain_fx(&filter);
    }
    assert(generated==6);
    for(int i=7*fx;i<out.count;i++) free(out.frames[i].data);
    reset(&filter);
    assert(!state.fx_history);
}
static void reset_in_flight(void) {
    AVHWFramesContext frames = {.width=8,.height=8,.sw_format=IMGFMT_NV12};
    AVBufferRef ref = {.data=(void *)&frames};
    struct priv s = {.render=fake_render,.pool=&ref,.factor_num=3,.factor_den=1};
    struct mp_filter f = {.priv=&s};
    stub_thread_failure = true;
    assert(!start_worker(&s) && !s.job.running);
    stub_thread_failure = false;
    assert(start_worker(&s));
    rendered=0;
    for (int i=0;i<100;i++) {
        for (int k=0;k<2;k++) {
            s.queue[k]=calloc(1,sizeof(struct mp_image));
            s.queue[k]->w=s.queue[k]->h=8;
        }
        s.count=2;
        prefetch_next(&s);
        assert(s.job.output);
        reset(&f);
        assert(!s.job.output && !s.job.busy && requests[i].sequence==2*i);
    }
    stop_worker(&s.job);
    assert(rendered==100);
}
int main(void) {
    reset_in_flight();
    for(int fx=2;fx<=4;fx++) test_fx(fx);
    puts("PASS FXFG 2x/3x/4x timestamps, scene cut, EOF and reset");
    int ratios[][2]={{1,1},{2,1},{5,2},{3,1},{7,2},{4,1}};
    for (int a=0;a<2;a++)
        for(int r=0;r<6;++r)for(int n=1;n<=5;++n)for(int s=0;s<2;++s)for(int v=0;v<2;++v)
            run_case(ratios[r][0],ratios[r][1],n,v,s,a);
    puts("PASS 240 sync/async cases: 1x/2x/2.5x/3x/3.5x/4x, CFR/VFR, scaling, two-frame requests, EOF and reset");return 0;
}
