#ifndef DISTILDRBA_MOBILE_ENCODE_H
#define DISTILDRBA_MOBILE_ENCODE_H
/* Experimental video-only GPU branch. No second decoder and no CPU pixel pipe. */
#ifdef NATIVE_FILTER_STUBS_H
struct distildrba_mobile { uint64_t encoded, packets, limited; bool failed; };
static struct distildrba_mobile *distildrba_mobile_create(const char *path, int fps, struct mp_filter *filter) { return NULL; }
static bool distildrba_mobile_consume(void *ctx, const struct distildrba_frame_packet *p) { return false; }
static void distildrba_mobile_destroy(struct distildrba_mobile **ctx) {}
static void distildrba_mobile_close(struct distildrba_mobile *ctx) {}
#else
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/opt.h>
#include <libavutil/mem.h>

struct distildrba_mobile {
    char *base;
    struct mp_filter *filter;
    int fps;
    uint64_t epoch, encoded, packets, limited;
    bool active, failed, header, transport;
    double origin, next_pts, start_pts, end_pts;
    int64_t last_pts;
    HMODULE driver;
    tcuCtxPushCurrent_v2 *push;
    tcuCtxPopCurrent_v2 *pop;
    tcuStreamSynchronize *sync;
    tcuMemcpy2D_v2 *copy;
    AVCodecContext *codec;
    AVBufferRef *pool;
    AVFormatContext *mux;
    AVIOContext *io;
    FILE *file;
};

static int distildrba_mobile_write(void *opaque, const uint8_t *data, int size)
{
    struct distildrba_mobile *m = opaque;
    return fwrite(data, 1, size, m->file) == (size_t)size ? size : AVERROR(EIO);
}

static bool distildrba_mobile_packets(struct distildrba_mobile *m)
{
    AVPacket *packet = av_packet_alloc();
    if (!packet) return false;
    int result;
    while ((result = avcodec_receive_packet(m->codec, packet)) >= 0) {
        if (packet->duration <= 0)
            packet->duration = av_rescale_q(1, av_inv_q(m->codec->framerate), m->codec->time_base);
        av_packet_rescale_ts(packet, m->codec->time_base, m->mux->streams[0]->time_base);
        packet->stream_index = 0;
        result = av_interleaved_write_frame(m->mux, packet);
        av_packet_unref(packet);
        if (result < 0) { av_packet_free(&packet); return false; }
        ++m->packets;
    }
    av_packet_free(&packet);
    return result == AVERROR(EAGAIN) || result == AVERROR_EOF;
}

static void distildrba_mobile_close(struct distildrba_mobile *m)
{
    if (m->header && m->codec) {
        int sent = avcodec_send_frame(m->codec, NULL);
        if (sent < 0 && sent != AVERROR_EOF) m->failed = true;
        if (!distildrba_mobile_packets(m)) m->failed = true;
        if (av_write_trailer(m->mux) < 0) m->failed = true;
    }
    m->header = false;
    avcodec_free_context(&m->codec);
    av_buffer_unref(&m->pool);
    if (m->transport && m->mux && m->mux->pb) avio_closep(&m->mux->pb);
    if (m->mux) { m->mux->pb = NULL; avformat_free_context(m->mux); m->mux = NULL; }
    if (m->io) { av_freep(&m->io->buffer); avio_context_free(&m->io); }
    if (m->file && fclose(m->file)) m->failed = true;
    m->file = NULL; m->active = false;
}

static bool distildrba_mobile_open(struct distildrba_mobile *m,
                                   const struct distildrba_frame_packet *p)
{
    struct mp_image *image = p->frame_ref;
    AVHWFramesContext *input = (void *)image->hwctx->data;
    bool ten_bit = input->sw_format == AV_PIX_FMT_P010;
    if (input->sw_format != AV_PIX_FMT_NV12 && !ten_bit) return false;
    m->pool = av_hwframe_ctx_alloc(input->device_ref);
    if (!m->pool) return false;
    AVHWFramesContext *frames = (void *)m->pool->data;
    frames->format = AV_PIX_FMT_CUDA; frames->sw_format = input->sw_format;
    frames->width = image->w; frames->height = image->h; frames->initial_pool_size = 4;
    if (av_hwframe_ctx_init(m->pool) < 0) return false;
    const AVCodec *codec = avcodec_find_encoder_by_name(ten_bit ? "hevc_nvenc" : "h264_nvenc");
    if (!codec) return false;
    m->codec = avcodec_alloc_context3(codec);
    if (!m->codec) return false;
    m->codec->width = image->w; m->codec->height = image->h;
    m->codec->pix_fmt = AV_PIX_FMT_CUDA;
    m->codec->time_base = (AVRational){1, 1000000};
    m->codec->framerate = av_d2q(fmin(m->fps, image->nominal_fps > 0 ? image->nominal_fps : m->fps), 100000);
    m->codec->bit_rate = 50000000;
    m->codec->gop_size = m->fps * 2; m->codec->max_b_frames = 0;
    AVFrame *metadata = mp_image_to_av_frame(image);
    if (!metadata) return false;
    m->codec->color_range = metadata->color_range;
    m->codec->colorspace = metadata->colorspace;
    m->codec->color_primaries = metadata->color_primaries;
    m->codec->color_trc = metadata->color_trc;
    av_frame_free(&metadata);
    m->codec->hw_frames_ctx = av_buffer_ref(m->pool);
    if (!m->codec->hw_frames_ctx) return false;
    m->codec->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    AVDictionary *options = NULL;
    av_dict_set(&options, "preset", "p1", 0); av_dict_set(&options, "tune", "ull", 0);
    av_dict_set(&options, "zerolatency", "1", 0); av_dict_set(&options, "rc-lookahead", "0", 0);
    av_dict_set(&options, "surfaces", "4", 0); av_dict_set(&options, "delay", "0", 0);
    if (ten_bit) av_dict_set(&options, "profile", "main10", 0);
    int result = avcodec_open2(m->codec, codec, &options); av_dict_free(&options);
    if (result < 0) return false;
    MP_INFO(m->filter, "mobile-video %s, %s GPU copy (no bit-depth conversion)\n",
            ten_bit ? "HEVC Main 10" : "H.264", ten_bit ? "P010" : "NV12");
    if (avformat_alloc_output_context2(&m->mux, NULL, m->transport ? "mpegts" : "matroska", NULL) < 0 || !m->mux) return false;
    AVStream *stream = avformat_new_stream(m->mux, NULL);
    if (!stream || avcodec_parameters_from_context(stream->codecpar, m->codec) < 0) return false;
    stream->time_base = m->codec->time_base;
    if (m->transport) {
        /* Only compressed video crosses this loopback TCP connection. */
        AVDictionary *io_options = NULL;
        av_dict_set(&io_options, "rw_timeout", "2000000", 0);
        int opened = avio_open2(&m->mux->pb, m->base, AVIO_FLAG_WRITE, NULL, &io_options);
        av_dict_free(&io_options);
        if (opened < 0) return false;
        m->mux->flags |= AVFMT_FLAG_FLUSH_PACKETS;
    } else {
    size_t size = strlen(m->base) + 48;
    char *path = malloc(size);
    if (!path) return false;
    snprintf(path, size, "%s.epoch-%" PRIu64 ".mkv", m->base, p->epoch);
    m->file = fopen(path, "wx"); free(path);
    if (!m->file) return false;
    unsigned char *buffer = av_malloc(32768);
    if (!buffer) return false;
    m->io = avio_alloc_context(buffer, 32768, 1, m, NULL, distildrba_mobile_write, NULL);
    if (!m->io) { av_free(buffer); return false; }
    m->io->seekable = 0; m->mux->pb = m->io; m->mux->flags |= AVFMT_FLAG_CUSTOM_IO;
    }
    if (avformat_write_header(m->mux, NULL) < 0) return false;
    m->header = true; m->active = true; m->epoch = p->epoch;
    m->origin = p->pts; m->next_pts = p->pts; m->last_pts = -1;
    return true;
}

static bool distildrba_mobile_fail(struct distildrba_mobile *m)
{
    m->failed = true;
    MP_ERR(m->filter, "mobile-video failed (encoder, output path or GPU copy); local output continues.\n");
    distildrba_mobile_close(m);
    return false;
}

static bool distildrba_mobile_consume(void *opaque, const struct distildrba_frame_packet *p)
{
    struct distildrba_mobile *m = opaque;
    if (m->failed) return false;
    if (!isfinite(p->pts)) return distildrba_mobile_fail(m);
    if (m->transport && (p->pts + 0.000001 < m->start_pts || (m->end_pts > m->start_pts && p->pts >= m->end_pts - 0.000001))) { ++m->limited; return true; }
    if (m->active && m->epoch != p->epoch) {
        if (m->transport) return distildrba_mobile_fail(m);
        distildrba_mobile_close(m);
    }
    if (m->failed) return false;
    if (!m->active && !distildrba_mobile_open(m, p)) { return distildrba_mobile_fail(m); }
    if (p->pts + 0.000001 < m->next_pts) { ++m->limited; return true; }
    AVFrame *frame = av_frame_alloc();
    if (!frame) { return distildrba_mobile_fail(m); }
    bool ok = av_hwframe_get_buffer(m->pool, frame, 0) >= 0;
    CUcontext context;
    if (ok) {
        ok = m->push(p->cuda_context) == CUDA_SUCCESS;
        if (ok) {
            /* Decode dependency for original frames; generated frames already synchronized. */
            if (!p->ready) ok = m->sync(p->producer_stream) == CUDA_SUCCESS;
            for (int plane = 0; ok && plane < 2; ++plane) {
                CUDA_MEMCPY2D copy = {0};
                copy.srcMemoryType = CU_MEMORYTYPE_DEVICE; copy.dstMemoryType = CU_MEMORYTYPE_DEVICE;
                copy.srcDevice = (CUdeviceptr)(uintptr_t)p->frame_ref->planes[plane];
                copy.dstDevice = (CUdeviceptr)(uintptr_t)frame->data[plane];
                copy.srcPitch = p->frame_ref->stride[plane]; copy.dstPitch = frame->linesize[plane];
                AVHWFramesContext *pool = (void *)m->pool->data;
                copy.WidthInBytes = frame->width * (pool->sw_format == AV_PIX_FMT_P010 ? 2 : 1); copy.Height = plane ? (frame->height + 1) / 2 : frame->height;
                ok = m->copy(&copy) == CUDA_SUCCESS;
            }
            if (m->pop(&context) != CUDA_SUCCESS) ok = false;
        }
    }
    int64_t pts = llround((p->pts - m->origin) * 1000000);
    if (pts <= m->last_pts) ok = false;
    frame->pts = pts;
    frame->duration = llround(fmax(p->duration, 1.0 / m->fps) * 1000000);
    frame->color_range = m->codec->color_range; frame->colorspace = m->codec->colorspace;
    frame->color_primaries = m->codec->color_primaries; frame->color_trc = m->codec->color_trc;
    if (ok) ok = avcodec_send_frame(m->codec, frame) >= 0 && distildrba_mobile_packets(m);
    av_frame_free(&frame);
    if (!ok) { return distildrba_mobile_fail(m); }
    m->last_pts = pts; ++m->encoded;
    do { m->next_pts += 1.0 / m->fps; } while (m->next_pts <= p->pts + 0.000001);
    return true;
}

static struct distildrba_mobile *distildrba_mobile_create(const char *path, int fps, struct mp_filter *filter)
{
    if (!path || !path[0] || fps < 24 || fps > 240) return NULL;
    struct distildrba_mobile *m = calloc(1, sizeof(*m));
    if (!m) return NULL;
    m->base = strdup(path); m->transport = strncmp(path, "tcp://127.0.0.1:", 16) == 0; m->fps = fps; m->filter = filter;
    const char *start = getenv("DISTILDRBA_MOBILE_START");
    const char *end = getenv("DISTILDRBA_MOBILE_END");
    m->start_pts = start ? strtod(start, NULL) : 0;
    m->end_pts = end ? strtod(end, NULL) : 0;
    if (!isfinite(m->start_pts) || !isfinite(m->end_pts)) { free(m->base); free(m); return NULL; }
    m->driver = LoadLibraryW(L"nvcuda.dll");
    if (m->driver) {
        m->push = (tcuCtxPushCurrent_v2 *)GetProcAddress(m->driver, "cuCtxPushCurrent_v2");
        m->pop = (tcuCtxPopCurrent_v2 *)GetProcAddress(m->driver, "cuCtxPopCurrent_v2");
        m->sync = (tcuStreamSynchronize *)GetProcAddress(m->driver, "cuStreamSynchronize");
        m->copy = (tcuMemcpy2D_v2 *)GetProcAddress(m->driver, "cuMemcpy2D_v2");
    }
    if (!m->base || !m->driver || !m->push || !m->pop || !m->sync || !m->copy) {
        if (m->driver) FreeLibrary(m->driver);
        free(m->base); free(m); return NULL;
    }
    return m;
}

static void distildrba_mobile_destroy(struct distildrba_mobile **owner)
{
    struct distildrba_mobile *m = *owner;
    if (!m) return;
    distildrba_mobile_close(m);
    if (m->driver) FreeLibrary(m->driver);
    free(m->base); free(m); *owner = NULL;
}
#endif
#endif
