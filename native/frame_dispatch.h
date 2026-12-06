#ifndef DISTILDRBA_FRAME_DISPATCH_H
#define DISTILDRBA_FRAME_DISPATCH_H

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_cuda.h>
#include "osdep/threads.h"
#include "osdep/timer.h"
#include "video/mp_image.h"

#define DISTILDRBA_DISPATCH_CAPACITY 8

struct distildrba_frame_packet {
    char session_id[65];
    uint64_t epoch, sequence;
    double pts, duration;
    int64_t published_ns;
    size_t bytes;
    bool ready;
    void *ready_event, *producer_stream, *cuda_context;
    struct mp_image *frame_ref;
};

struct distildrba_dispatch {
    mp_mutex mutex;
    mp_cond wake;
    mp_thread thread;
    bool running, stopping;
    bool (*consume)(void *, const struct distildrba_frame_packet *);
    void *consumer;
    char session_id[65];
    uint64_t epoch, published, consumed, dropped;
    atomic_uint_fast64_t busy_drops;
    size_t byte_limit, held_bytes;
    int frame_limit, count, held_frames;
    int64_t max_age_ns;
    struct distildrba_frame_packet queue[DISTILDRBA_DISPATCH_CAPACITY];
    size_t peak_bytes;
    int peak_frames;
};

struct distildrba_dispatch_stats {
    uint64_t epoch, published, consumed, dropped, busy_drops;
    size_t held_bytes, peak_bytes;
    int held_frames, peak_frames;
};

static inline size_t distildrba_dispatch_frame_bytes(struct mp_image *image)
{
    if (!image || !image->hwctx || image->stride[0] <= 0 || image->stride[1] <= 0 ||
        image->h <= 0)
        return 0;
    AVHWFramesContext *pool = (void *)image->hwctx->data;
    size_t rows = pool->height > image->h ? pool->height : image->h;
    size_t chroma_rows = (rows + 1) / 2;
    if (rows > SIZE_MAX / image->stride[0] ||
        chroma_rows > SIZE_MAX / image->stride[1])
        return 0;
    size_t luma = rows * image->stride[0];
    size_t chroma = chroma_rows * image->stride[1];
    return luma <= SIZE_MAX - chroma ? luma + chroma : 0;
}

static inline struct distildrba_dispatch_stats distildrba_dispatch_snapshot(
    struct distildrba_dispatch *dispatch)
{
    mp_mutex_lock(&dispatch->mutex);
    struct distildrba_dispatch_stats stats = {
        .epoch = dispatch->epoch, .published = dispatch->published,
        .consumed = dispatch->consumed, .dropped = dispatch->dropped,
        .busy_drops = atomic_load_explicit(&dispatch->busy_drops, memory_order_relaxed),
        .held_bytes = dispatch->held_bytes, .peak_bytes = dispatch->peak_bytes,
        .held_frames = dispatch->held_frames, .peak_frames = dispatch->peak_frames,
    };
    mp_mutex_unlock(&dispatch->mutex);
    return stats;
}

static inline void distildrba_packet_release(struct distildrba_frame_packet *packet)
{
    mp_image_unrefp(&packet->frame_ref);
}

static inline void distildrba_dispatch_complete_locked(
    struct distildrba_dispatch *dispatch, struct distildrba_frame_packet *packet)
{
    dispatch->held_bytes -= packet->bytes;
    --dispatch->held_frames;
    distildrba_packet_release(packet);
}

static inline struct distildrba_frame_packet distildrba_dispatch_take_locked(
    struct distildrba_dispatch *dispatch)
{
    struct distildrba_frame_packet packet = dispatch->queue[0];
    --dispatch->count;
    memmove(dispatch->queue, dispatch->queue + 1,
            dispatch->count * sizeof(dispatch->queue[0]));
    memset(&dispatch->queue[dispatch->count], 0, sizeof(dispatch->queue[0]));
    return packet;
}

static inline void distildrba_dispatch_drop_locked(struct distildrba_dispatch *dispatch)
{
    struct distildrba_frame_packet packet = distildrba_dispatch_take_locked(dispatch);
    distildrba_dispatch_complete_locked(dispatch, &packet);
    ++dispatch->dropped;
}

static inline void distildrba_dispatch_expire_locked(
    struct distildrba_dispatch *dispatch, int64_t now)
{
    while (dispatch->count &&
           now - dispatch->queue[0].published_ns >= dispatch->max_age_ns)
        distildrba_dispatch_drop_locked(dispatch);
}

static inline void distildrba_dispatch_reset(struct distildrba_dispatch *dispatch)
{
    if (!dispatch)
        return;
    mp_mutex_lock(&dispatch->mutex);
    ++dispatch->epoch;
    while (dispatch->count)
        distildrba_dispatch_drop_locked(dispatch);
    mp_mutex_unlock(&dispatch->mutex);
}

static inline bool distildrba_dispatch_publish(struct distildrba_dispatch *dispatch,
    struct mp_image *image, uint64_t sequence, size_t bytes, bool ready)
{
    if (!dispatch)
        return false;
    if (mp_mutex_trylock(&dispatch->mutex)) {
        atomic_fetch_add_explicit(&dispatch->busy_drops, 1, memory_order_relaxed);
        return false;
    }
    int64_t now = mp_time_ns();
    distildrba_dispatch_expire_locked(dispatch, now);
    bool accepted = false;
    if (!dispatch->stopping && image && image->hwctx && image->hwctx->data &&
        bytes && bytes <= dispatch->byte_limit) {
        while (dispatch->count && (dispatch->held_frames >= dispatch->frame_limit ||
               bytes > dispatch->byte_limit - dispatch->held_bytes))
            distildrba_dispatch_drop_locked(dispatch);
        if (dispatch->held_frames < dispatch->frame_limit &&
            bytes <= dispatch->byte_limit - dispatch->held_bytes) {
            struct mp_image *reference = mp_image_new_ref(image);
            if (reference) {
                struct distildrba_frame_packet *packet = &dispatch->queue[dispatch->count++];
                memcpy(packet->session_id, dispatch->session_id, sizeof(packet->session_id));
                packet->epoch = dispatch->epoch;
                packet->sequence = sequence;
                packet->pts = image->pts;
                packet->duration = image->pkt_duration;
                packet->published_ns = now;
                packet->bytes = bytes;
                packet->ready = ready;
                AVCUDADeviceContext *cuda =
                    ((AVHWFramesContext *)image->hwctx->data)->device_ctx->hwctx;
                packet->ready_event = NULL;
                packet->producer_stream = cuda->stream;
                packet->cuda_context = cuda->cuda_ctx;
                packet->frame_ref = reference;
                dispatch->held_bytes += bytes;
                ++dispatch->held_frames;
                if (dispatch->held_frames > dispatch->peak_frames)
                    dispatch->peak_frames = dispatch->held_frames;
                if (dispatch->held_bytes > dispatch->peak_bytes)
                    dispatch->peak_bytes = dispatch->held_bytes;
                ++dispatch->published;
                accepted = true;
                mp_cond_signal(&dispatch->wake);
            }
        }
    }
    if (!accepted)
        ++dispatch->dropped;
    mp_mutex_unlock(&dispatch->mutex);
    return accepted;
}

static MP_THREAD_VOID distildrba_dispatch_null_worker(void *opaque)
{
    struct distildrba_dispatch *dispatch = opaque;
    mp_mutex_lock(&dispatch->mutex);
    for (;;) {
        distildrba_dispatch_expire_locked(dispatch, mp_time_ns());
        if (dispatch->stopping && !dispatch->count)
            break;
        if (!dispatch->count) {
            mp_cond_wait(&dispatch->wake, &dispatch->mutex);
            continue;
        }
        struct distildrba_frame_packet packet = distildrba_dispatch_take_locked(dispatch);
        bool current = packet.epoch == dispatch->epoch;
        mp_mutex_unlock(&dispatch->mutex);
        bool accepted = current && (!dispatch->consume || dispatch->consume(dispatch->consumer, &packet));
        mp_mutex_lock(&dispatch->mutex);
        if (accepted) ++dispatch->consumed;
        else {
            ++dispatch->dropped;
            if (current && dispatch->consume) dispatch->stopping = true;
        }
        distildrba_dispatch_complete_locked(dispatch, &packet);
    }
    mp_mutex_unlock(&dispatch->mutex);
    MP_THREAD_RETURN();
}

static inline struct distildrba_dispatch *distildrba_dispatch_create(
    const char *session_id, int frames, size_t bytes, int64_t max_age_ns, bool worker)
{
    if (!session_id || !session_id[0] || strlen(session_id) > 64 || frames < 1 ||
        frames > DISTILDRBA_DISPATCH_CAPACITY || !bytes || max_age_ns <= 0)
        return NULL;
    struct distildrba_dispatch *dispatch = calloc(1, sizeof(*dispatch));
    if (!dispatch)
        return NULL;
    if (mp_mutex_init(&dispatch->mutex)) {
        free(dispatch);
        return NULL;
    }
    if (mp_cond_init(&dispatch->wake)) {
        mp_mutex_destroy(&dispatch->mutex);
        free(dispatch);
        return NULL;
    }
    memcpy(dispatch->session_id, session_id, strlen(session_id) + 1);
    atomic_init(&dispatch->busy_drops, 0);
    dispatch->frame_limit = frames;
    dispatch->byte_limit = bytes;
    dispatch->max_age_ns = max_age_ns;
    if (worker && mp_thread_create(&dispatch->thread, distildrba_dispatch_null_worker, dispatch)) {
        mp_cond_destroy(&dispatch->wake);
        mp_mutex_destroy(&dispatch->mutex);
        free(dispatch);
        return NULL;
    }
    dispatch->running = worker;
    return dispatch;
}

static inline void distildrba_dispatch_stop(struct distildrba_dispatch *dispatch)
{
    if (!dispatch)
        return;
    mp_mutex_lock(&dispatch->mutex);
    dispatch->stopping = true;
    mp_cond_signal(&dispatch->wake);
    mp_mutex_unlock(&dispatch->mutex);
    if (dispatch->running) {
        mp_thread_join(dispatch->thread);
        dispatch->running = false;
    }
}

static inline void distildrba_dispatch_destroy(struct distildrba_dispatch **owner)
{
    struct distildrba_dispatch *dispatch = *owner;
    if (!dispatch)
        return;
    distildrba_dispatch_stop(dispatch);
    distildrba_dispatch_reset(dispatch);
    mp_cond_destroy(&dispatch->wake);
    mp_mutex_destroy(&dispatch->mutex);
    free(dispatch);
    *owner = NULL;
}

#endif
