#ifndef DISTILDRBA_OUTPUT_AUDIT_H
#define DISTILDRBA_OUTPUT_AUDIT_H
/* Diagnostic only: explicit opt-in GPU readback. Never enabled for playback. */
struct distildrba_output_audit {
    bool checked, failed;
    FILE *file;
    uint64_t frames, epoch;
};
#ifdef NATIVE_FILTER_STUBS_H
static void distildrba_audit_frame(struct mp_filter *f, struct distildrba_output_audit *a,
                                 struct mp_image *image, uint64_t sequence, int phase) {}
static void distildrba_audit_close(struct mp_filter *f, struct distildrba_output_audit *a) {}
#else
#include <libavutil/sha.h>
#include <libavutil/mem.h>
#include "osdep/timer.h"

static void distildrba_audit_fail(struct mp_filter *filter,
                                  struct distildrba_output_audit *audit)
{
    audit->failed = true;
    MP_ERR(filter, "output-audit failed; local playback continues, audit is incomplete.\n");
}

static void distildrba_audit_frame(struct mp_filter *filter,
    struct distildrba_output_audit *audit, struct mp_image *image,
    uint64_t sequence, int phase)
{
    if (!audit->checked) {
        audit->checked = true;
        const char *path = getenv("DISTILDRBA_OUTPUT_AUDIT");
        if (!path || !path[0]) return;
        /* Exclusive creation: no accidental replacement of earlier evidence. */
        audit->file = fopen(path, "wx");
        if (!audit->file) { distildrba_audit_fail(filter, audit); return; }
        if (fprintf(audit->file, "sequence,epoch,phase,pts,duration,width,height,format,sha256,readback_hash_ns\n") < 0)
            distildrba_audit_fail(filter, audit);
    }
    if (!audit->file || audit->failed) return;
    int64_t start = mp_time_ns();
    AVFrame *hardware = mp_image_to_av_frame(image);
    AVFrame *cpu = av_frame_alloc();
    struct AVSHA *sha = av_sha_alloc();
    bool ok = hardware && cpu && sha && av_sha_init(sha, 256) == 0;
    if (ok) ok = av_hwframe_transfer_data(cpu, hardware, 0) >= 0;
    int bytes = cpu && cpu->format == AV_PIX_FMT_P010LE ? 2 : 1;
    if (ok) ok = (cpu->format == AV_PIX_FMT_NV12 || cpu->format == AV_PIX_FMT_P010LE) &&
                 cpu->width >= image->w && cpu->height >= image->h &&
                 cpu->data[0] && cpu->data[1];
    int row_bytes = image->w * bytes;
    if (ok) ok = cpu->linesize[0] >= row_bytes && cpu->linesize[1] >= row_bytes;
    if (ok) {
        for (int plane = 0; plane < 2; ++plane) {
            int rows = plane ? (image->h + 1) / 2 : image->h;
            for (int row = 0; row < rows; ++row)
                av_sha_update(sha, cpu->data[plane] + (size_t)row * cpu->linesize[plane], row_bytes);
        }
        unsigned char digest[32]; char hex[65];
        av_sha_final(sha, digest);
        for (int i = 0; i < 32; ++i) snprintf(hex + i * 2, 3, "%02x", digest[i]);
        ok = fprintf(audit->file, "%" PRIu64 ",%" PRIu64 ",%d,%.17g,%.17g,%d,%d,%d,%s,%" PRId64 "\n",
                     sequence, audit->epoch, phase, image->pts, image->pkt_duration,
                     image->w, image->h, cpu->format, hex, mp_time_ns() - start) >= 0;
        if (ok) ++audit->frames;
    }
    av_free(sha); av_frame_free(&cpu); av_frame_free(&hardware);
    if (!ok) distildrba_audit_fail(filter, audit);
}

static void distildrba_audit_close(struct mp_filter *filter,
                                  struct distildrba_output_audit *audit)
{
    if (!audit->file) return;
    if (fclose(audit->file)) audit->failed = true;
    audit->file = NULL;
    MP_INFO(filter, "output-audit frames=%" PRIu64 " complete=%d (diagnostic CPU readback, not GPU inference timing)\n",
            audit->frames, !audit->failed);
}
#endif
#endif
