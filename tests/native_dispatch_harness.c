#define _POSIX_C_SOURCE 200809L
#define main scheduling_main
#include "native_filter_harness.c"
#undef main

#ifdef _WIN32
/* MinGW uses the CRT environment API rather than POSIX setenv. */
#define setenv(name, value, overwrite) _putenv_s((name), (value))
#define unsetenv(name) _putenv_s((name), "")
#endif

static void fanout_probe(void)
{
    AVCUDADeviceContext cuda = {0};
    AVHWDeviceContext device = {.hwctx = &cuda};
    AVHWFramesContext frames = {.device_ctx = &device, .width = 8, .height = 8,
                               .sw_format = IMGFMT_NV12};
    AVBufferRef reference = {.data = (void *)&frames};
    struct priv state = {.backend = (void *)(uintptr_t)1, .pool = &reference,
                         .factor = 2, .render = fake_render};
    struct mp_pin input = {0}, output = {0};
    struct mp_filter filter = {.priv = &state, .ppins = {&input, &output}};
#ifdef DISTILDRBA_FRAME_DISPATCH_H
    state.dispatch = distildrba_dispatch_create("fixture-session", 8, 8192,
                                               10000000000LL, false);
    assert(state.dispatch);
#endif
    for (int index = 0; index < 3; ++index) {
        struct mp_image *image = calloc(1, sizeof(*image));
        image->w = image->h = 8;
        image->imgfmt = IMGFMT_CUDA;
        image->hwctx = &reference;
        image->params.hw_subfmt = IMGFMT_NV12;
        image->params.repr.sys = PL_COLOR_SYSTEM_BT_709;
        image->planes[0] = (void *)(uintptr_t)(100 + index);
        image->planes[1] = (void *)(uintptr_t)(200 + index);
        image->stride[0] = image->stride[1] = 8;
        image->pts = index * 0.04;
        image->nominal_fps = 25;
        input.frames[input.count++] = MAKE_FRAME(MP_FRAME_VIDEO, image);
    }
    input.frames[input.count++] = MP_EOF_FRAME;
    rendered = 0;
    for (int iteration = 0; iteration < 1000; ++iteration) {
        process(&filter);
        assert(!filter.failed);
        if (output.count && output.frames[output.count - 1].type == MP_FRAME_EOF)
            break;
    }
    assert(output.count == 7 && rendered == 2);
    uint64_t checksum = 0;
    int sink_frames = 0;
    for (int index = 0; index < 6; ++index) {
        struct mp_image *image = output.frames[index].data;
        assert(fabs(image->pts - index * 0.02) < 0.000001);
        assert(fabs(image->pkt_duration - 0.02) < 0.000001);
        checksum += (uintptr_t)image->planes[0] + (uintptr_t)image->planes[1];
#ifdef DISTILDRBA_FRAME_DISPATCH_H
        assert(state.dispatch->count == 6);
        struct distildrba_frame_packet *packet = &state.dispatch->queue[index];
        assert(packet->frame_ref != image);
        assert(packet->sequence == (uint64_t)index && packet->epoch == 0);
        assert(!strcmp(packet->session_id, "fixture-session"));
        assert(packet->pts == image->pts && packet->duration == image->pkt_duration);
        assert(packet->frame_ref->planes[0] == image->planes[0]);
        assert(packet->frame_ref->params.hw_subfmt == image->params.hw_subfmt);
        assert(packet->ready == (index == 1 || index == 3));
        ++sink_frames;
#endif
        mp_image_unrefp(&image);
    }
    reset(&filter);
#ifdef DISTILDRBA_FRAME_DISPATCH_H
    assert(!state.dispatch->held_frames && !state.dispatch->held_bytes);
    assert(state.dispatch->epoch == 1);
    distildrba_dispatch_destroy(&state.dispatch);
    assert(!state.dispatch);
#endif
    printf("local_frames=6 checksum=%llu sink_frames=%d\n",
           (unsigned long long)checksum, sink_frames);
}

#ifdef DISTILDRBA_FRAME_DISPATCH_H
struct consumer_fixture { struct distildrba_dispatch *dispatch; atomic_bool entered, release; bool fail; };
static bool blocking_consumer(void *opaque, const struct distildrba_frame_packet *packet)
{
    struct consumer_fixture *fixture = opaque;
    /* Acquiring the queue mutex here proves callbacks execute outside it. */
    struct distildrba_dispatch_stats stats = distildrba_dispatch_snapshot(fixture->dispatch);
    assert(stats.held_frames >= 1 && packet->frame_ref);
    atomic_store(&fixture->entered, true);
    for (int wait = 0; !atomic_load(&fixture->release) && wait < 10000; ++wait) {
        struct timespec delay = {.tv_nsec = 1000000}; nanosleep(&delay, NULL);
    }
    assert(atomic_load(&fixture->release));
    return !fixture->fail;
}

static void queue_checks(void)
{
    AVCUDADeviceContext cuda = {.cuda_ctx = (void *)1, .stream = (void *)2};
    AVHWDeviceContext device = {.hwctx = &cuda};
    AVHWFramesContext frames = {.device_ctx = &device};
    AVBufferRef reference = {.data = (void *)&frames};
    struct mp_image *image = calloc(1, sizeof(*image));
    image->hwctx = &reference;
    image->h = 8;
    image->stride[0] = image->stride[1] = 16;
    image->params.hw_subfmt = IMGFMT_P010;
    image->params.crop.x1 = 8;
    image->params.crop.y1 = 8;
    image->params.repr.sys = PL_COLOR_SYSTEM_BT_601;
    image->params.repr.levels = PL_COLOR_LEVELS_FULL;
    image->surface_refs = malloc(sizeof(*image->surface_refs));
    atomic_init(image->surface_refs, 1);
    struct distildrba_dispatch *dispatch =
        distildrba_dispatch_create("fixture", 2, 200, 10000000000LL, false);
    assert(dispatch);
    assert(!distildrba_dispatch_publish(dispatch, NULL, 0, 100, true));
    assert(distildrba_dispatch_frame_bytes(image) == 192);
    frames.height = 16;
    assert(distildrba_dispatch_frame_bytes(image) == 384);
    image->stride[0] = -16;
    assert(distildrba_dispatch_frame_bytes(image) == 0);
    image->stride[0] = 16;
    stub_thread_failure = true;
    assert(!distildrba_dispatch_create("fixture", 2, 200, 100, true));
    stub_thread_failure = false;
    assert(!distildrba_dispatch_create(NULL, 2, 200, 100, false));
    assert(!distildrba_dispatch_create("fixture", 0, 200, 100, false));
    assert(!distildrba_dispatch_create("fixture", 9, 200, 100, false));
    assert(!distildrba_dispatch_create("fixture", 2, 0, 100, false));
    assert(!distildrba_dispatch_create("fixture", 2, 200, 0, false));
    char long_session[66];
    memset(long_session, 'x', sizeof(long_session));
    long_session[65] = 0;
    assert(!distildrba_dispatch_create(long_session, 2, 200, 100, false));
    assert(distildrba_dispatch_publish(dispatch, image, 0, 100, false));
    assert(dispatch->queue[0].frame_ref->params.hw_subfmt == IMGFMT_P010);
    assert(dispatch->queue[0].frame_ref->params.crop.x1 == 8);
    assert(dispatch->queue[0].frame_ref->params.repr.sys == PL_COLOR_SYSTEM_BT_601);
    assert(dispatch->queue[0].frame_ref->params.repr.levels == PL_COLOR_LEVELS_FULL);
    assert(dispatch->queue[0].producer_stream == cuda.stream);
    assert(dispatch->queue[0].cuda_context == cuda.cuda_ctx);
    assert(!dispatch->queue[0].ready && !dispatch->queue[0].ready_event);
    assert(distildrba_dispatch_publish(dispatch, image, 1, 100, true));
    assert(distildrba_dispatch_publish(dispatch, image, 2, 100, true));
    assert(dispatch->queue[0].sequence == 1 && dispatch->queue[1].sequence == 2);
    assert(dispatch->held_bytes == 200 && dispatch->held_frames == 2);
    assert(atomic_load(image->surface_refs) == 3);
    stub_reference_failure = true;
    assert(!distildrba_dispatch_publish(dispatch, image, 3, 100, true));
    stub_reference_failure = false;
    assert(!distildrba_dispatch_publish(dispatch, image, 3, 201, true));
    assert(!distildrba_dispatch_publish(dispatch, image, 3, 0, true));
    mp_mutex_lock(&dispatch->mutex);
    assert(!distildrba_dispatch_publish(dispatch, image, 3, 100, true));
    assert(atomic_load(&dispatch->busy_drops) == 1);
    dispatch->queue[0].published_ns = mp_time_ns() - dispatch->max_age_ns;
    distildrba_dispatch_expire_locked(dispatch, mp_time_ns());
    assert(dispatch->count == 0 && dispatch->held_frames == 0);
    mp_mutex_unlock(&dispatch->mutex);
    assert(distildrba_dispatch_publish(dispatch, image, 3, 100, true));
    mp_mutex_lock(&dispatch->mutex);
    struct distildrba_frame_packet in_flight = distildrba_dispatch_take_locked(dispatch);
    assert(dispatch->count == 0 && dispatch->held_frames == 1);
    mp_mutex_unlock(&dispatch->mutex);
    struct distildrba_dispatch_stats stats = distildrba_dispatch_snapshot(dispatch);
    assert(stats.peak_frames == 2 && stats.peak_bytes == 200);
    distildrba_dispatch_reset(dispatch);
    assert(in_flight.epoch != dispatch->epoch);
    assert(!distildrba_dispatch_publish(dispatch, image, 4, 200, true));
    assert(distildrba_dispatch_publish(dispatch, image, 4, 100, true));
    assert(dispatch->queue[0].epoch == dispatch->epoch);
    mp_mutex_lock(&dispatch->mutex);
    distildrba_dispatch_complete_locked(dispatch, &in_flight);
    mp_mutex_unlock(&dispatch->mutex);
    distildrba_dispatch_destroy(&dispatch);
    assert(!dispatch && atomic_load(image->surface_refs) == 1);
    for (int iteration = 0; iteration < 20; ++iteration) {
        dispatch = distildrba_dispatch_create("fixture", 2, 200, 10000000000LL, true);
        assert(dispatch);
        for (int sequence = 0; sequence < 500; ++sequence) {
            distildrba_dispatch_publish(dispatch, image, sequence, 100, true);
            if (sequence % 37 == 0)
                distildrba_dispatch_reset(dispatch);
        }
        for (int attempt = 0; attempt < 1000; ++attempt) {
            stats = distildrba_dispatch_snapshot(dispatch);
            assert(stats.held_frames <= 2 && stats.held_bytes <= 200);
            if (stats.consumed)
                break;
            struct timespec delay = {.tv_nsec = 1000000};
            nanosleep(&delay, NULL);
        }
        assert(stats.consumed);
        distildrba_dispatch_stop(dispatch);
        assert(!distildrba_dispatch_publish(dispatch, image, 999, 100, true));
        distildrba_dispatch_destroy(&dispatch);
        assert(atomic_load(image->surface_refs) == 1);
    }
    for (int fail = 0; fail < 2; ++fail) {
        dispatch = distildrba_dispatch_create("callback", 2, 200, 10000000000LL, false);
        assert(dispatch);
        struct consumer_fixture fixture = {.dispatch=dispatch, .fail=fail};
        atomic_init(&fixture.entered, false); atomic_init(&fixture.release, false);
        dispatch->consume = blocking_consumer; dispatch->consumer = &fixture;
        assert(!mp_thread_create(&dispatch->thread, distildrba_dispatch_null_worker, dispatch));
        dispatch->running = true;
        assert(distildrba_dispatch_publish(dispatch, image, 0, 100, true));
        for (int wait=0; !atomic_load(&fixture.entered) && wait<10000; ++wait) {
            struct timespec delay={.tv_nsec=1000000}; nanosleep(&delay,NULL);
        }
        assert(atomic_load(&fixture.entered));
        assert(distildrba_dispatch_publish(dispatch, image, 1, 100, true));
        assert(distildrba_dispatch_publish(dispatch, image, 2, 100, true));
        struct distildrba_dispatch_stats stats=distildrba_dispatch_snapshot(dispatch);
        assert(stats.held_frames == 2 && stats.held_bytes == 200);
        distildrba_dispatch_reset(dispatch);
        stats=distildrba_dispatch_snapshot(dispatch);
        assert(stats.held_frames == 1 && stats.held_bytes == 100);
        atomic_store(&fixture.release,true);
        distildrba_dispatch_stop(dispatch);
        stats=distildrba_dispatch_snapshot(dispatch);
        assert(stats.held_frames == 0 && stats.held_bytes == 0);
        if (fail) assert(stats.consumed == 0 && stats.dropped >= 1);
        else assert(stats.consumed == 1);
        distildrba_dispatch_destroy(&dispatch);
        assert(atomic_load(image->surface_refs) == 1);
    }
    mp_image_unrefp(&image);
}
#endif

int main(int argc, char **argv)
{
    fanout_probe();
    if (argc > 1 && !strcmp(argv[1], "--transaction-probe"))
        return 0;
    scheduling_main();
#ifdef DISTILDRBA_FRAME_DISPATCH_H
    assert(dispatch_limit("DISTILDRBA_FIXTURE_UNSET", 4, 8) == 4);
    const char *invalid[] = {"", "0", "-1", "9", "2junk", "999999999999999999999999999"};
    for (size_t index = 0; index < sizeof(invalid) / sizeof(invalid[0]); ++index) {
#ifdef _WIN32
        /* Windows CRT removes an empty variable; it cannot represent POSIX empty. */
        if (!invalid[index][0]) continue;
#endif
        setenv("DISTILDRBA_FIXTURE_LIMIT", invalid[index], 1);
        assert(dispatch_limit("DISTILDRBA_FIXTURE_LIMIT", 4, 8) == 0);
    }
    setenv("DISTILDRBA_FIXTURE_LIMIT", "2", 1);
    assert(dispatch_limit("DISTILDRBA_FIXTURE_LIMIT", 4, 8) == 2);
    unsetenv("DISTILDRBA_FIXTURE_LIMIT");
    queue_checks();
#endif
    return 0;
}
