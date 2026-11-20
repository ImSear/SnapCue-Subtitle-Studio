/* Thin layer over libavformat/libavcodec (D3D11VA) and libswscale.
 *
 * Flow: the decoder delivers frames in presentation order. With
 * hardware the frame lives in GPU memory (AV_PIX_FMT_D3D11) and is copied to
 * RAM with av_hwframe_transfer_data as NV12 or P010. With software the frame
 * is already in RAM (yuv420p or yuv420p10le) and is repacked to NV12/P010 so that
 * Rust always receives the same semi-planar format.
 *
 * PTS: the container's timestamps converted to microseconds, as they are (the
 * same ones FFMS2 reports, even if the first frame is not at zero). Frames
 * without PTS get the previous one plus the nominal frame duration (average fps).
 *
 * Seek: av_seek_frame BACKWARD to the previous keyframe, flush of the
 * decoder and, on the next next_frame, frames are decoded discarding those
 * with PTS less than or equal to the target, keeping the last one (the one shown
 * at the target instant); the first frame after it stays pending. */

#include <math.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/display.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/pixdesc.h>
#include <libswscale/swscale.h>

#include "hwdec.h"

struct hwdec_ctx {
    AVFormatContext *fmt;
    AVStream *st;
    AVCodecContext *dec;
    AVBufferRef *hw_dev;
    int stream_idx;
    int hardware;
    int64_t origin_us;
    int64_t frame_dur_us;
    int64_t last_pts_us;
    int have_last;
    int64_t duration_us;
    int32_t rotation;
    double fps;
    char codec_name[32];
    char pix_fmt_name[32];

    AVPacket *pkt;
    int pkt_held;
    int input_eof;
    int drain_sent;

    AVFrame *scratch;   /* frame in progress (receive output) */
    AVFrame *pending;   /* decoded but not yet delivered */
    int64_t pending_pts_us;
    int has_pending;
    AVFrame *cand;      /* seek: last frame with PTS <= target */
    int64_t cand_pts_us;
    int has_cand;
    int seeking;
    int64_t target_us;

    AVFrame *out;       /* RAM frame NV12/P010 delivered to Rust */
    int64_t out_pts_us;
};

static int set_err(char *err, int err_len, int code, const char *what, int averr)
{
    if (err && err_len > 0) {
        char buf[AV_ERROR_MAX_STRING_SIZE] = "";
        if (averr < 0)
            av_strerror(averr, buf, sizeof buf);
        snprintf(err, (size_t)err_len, "%s%s%s", what, averr < 0 ? ": " : "", buf);
    }
    return code;
}

/* Chooses AV_PIX_FMT_D3D11 if the decoder offers it; otherwise the first
 * software format (same as libavcodec's default). */
static enum AVPixelFormat pick_hw_format(AVCodecContext *c, const enum AVPixelFormat *fmts)
{
    const enum AVPixelFormat *p;
    (void)c;
    for (p = fmts; *p != AV_PIX_FMT_NONE; p++)
        if (*p == AV_PIX_FMT_D3D11)
            return *p;
    for (p = fmts; *p != AV_PIX_FMT_NONE; p++) {
        const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(*p);
        if (d && !(d->flags & AV_PIX_FMT_FLAG_HWACCEL))
            return *p;
    }
    return AV_PIX_FMT_NONE;
}

static int codec_has_d3d11(const AVCodec *codec)
{
    int i;
    for (i = 0;; i++) {
        const AVCodecHWConfig *cfg = avcodec_get_hw_config(codec, i);
        if (!cfg)
            return 0;
        if (cfg->device_type == AV_HWDEVICE_TYPE_D3D11VA)
            return 1;
    }
}

/* Rotation as reported by ffprobe (av_display_rotation_get, in degrees). */
static int32_t read_rotation(const AVStream *st)
{
    const AVCodecParameters *par = st->codecpar;
    const AVPacketSideData *sd = av_packet_side_data_get(
        par->coded_side_data, par->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    double angle;
    if (!sd || sd->size < 9 * (int)sizeof(int32_t))
        return 0;
    angle = av_display_rotation_get((const int32_t *)sd->data);
    if (isnan(angle))
        return 0;
    return (int32_t)lround(angle);
}

/* Color matrix: the frame declares it, or 709 is assumed for HD. */
static int32_t matrix_of(const AVFrame *f)
{
    switch (f->colorspace) {
    case AVCOL_SPC_BT709:
        return 1;
    case AVCOL_SPC_BT2020_NCL:
    case AVCOL_SPC_BT2020_CL:
        return 2;
    case AVCOL_SPC_BT470BG:
    case AVCOL_SPC_SMPTE170M:
        return 0;
    default:
        return f->height >= 720 ? 1 : 0;
    }
}

static int64_t frame_pts_us(hwdec_ctx *h, const AVFrame *f)
{
    int64_t ts = f->best_effort_timestamp;
    int64_t us;
    if (ts == AV_NOPTS_VALUE)
        ts = f->pts;
    if (ts != AV_NOPTS_VALUE) {
        us = av_rescale_q(ts, h->st->time_base, AV_TIME_BASE_Q) - h->origin_us;
    } else {
        us = h->have_last ? h->last_pts_us + h->frame_dur_us : 0;
    }
    h->last_pts_us = us;
    h->have_last = 1;
    return us;
}

/* Reads from the demuxer and feeds the decoder until a frame is obtained in
 * presentation order. If one is already pending, it is delivered first. */
static int fetch(hwdec_ctx *h, AVFrame *dst, char *err, int err_len)
{
    if (h->has_pending) {
        av_frame_unref(dst);
        av_frame_move_ref(dst, h->pending);
        h->has_pending = 0;
        h->out_pts_us = h->pending_pts_us;
        return HWDEC_OK;
    }
    for (;;) {
        int r;
        av_frame_unref(dst);
        r = avcodec_receive_frame(h->dec, dst);
        if (r == 0) {
            h->out_pts_us = frame_pts_us(h, dst);
            return HWDEC_OK;
        }
        if (r == AVERROR_EOF)
            return HWDEC_EOF;
        if (r != AVERROR(EAGAIN))
            return set_err(err, err_len, HWDEC_ERR_DECODE, "avcodec_receive_frame", r);
        if (h->drain_sent)
            return set_err(err, err_len, HWDEC_ERR_DECODE,
                           "el decodificador no devuelve salida tras vaciarlo", 0);
        if (h->input_eof) {
            r = avcodec_send_packet(h->dec, NULL);
            if (r < 0 && r != AVERROR_EOF)
                return set_err(err, err_len, HWDEC_ERR_DECODE, "avcodec_send_packet(vaciado)", r);
            h->drain_sent = 1;
            continue;
        }
        if (!h->pkt_held) {
            r = av_read_frame(h->fmt, h->pkt);
            if (r == AVERROR_EOF) {
                h->input_eof = 1;
                continue;
            }
            if (r == AVERROR_INVALIDDATA)
                continue;
            if (r < 0)
                return set_err(err, err_len, HWDEC_ERR_DECODE, "av_read_frame", r);
            if (h->pkt->stream_index != h->stream_idx) {
                av_packet_unref(h->pkt);
                continue;
            }
            h->pkt_held = 1;
        }
        r = avcodec_send_packet(h->dec, h->pkt);
        if (r == AVERROR(EAGAIN))
            continue; /* output pending to read before sending: retry */
        h->pkt_held = 0;
        av_packet_unref(h->pkt);
        if (r == AVERROR_INVALIDDATA)
            continue; /* corrupt packet: discarded */
        if (r < 0)
            return set_err(err, err_len, HWDEC_ERR_DECODE, "avcodec_send_packet", r);
    }
}

/* Prepares h->out for a frame of the given format/size. Reuses its
 * buffers while they do not change (avoids reserving ~25 MB per 4K frame). */
static int out_prepare(hwdec_ctx *h, enum AVPixelFormat fmt, int w, int hgt,
                       char *err, int err_len)
{
    AVFrame *o = h->out;
    if (o->buf[0] && o->format == fmt && o->width == w && o->height == hgt)
        return HWDEC_OK;
    av_frame_unref(o);
    o->format = fmt;
    o->width = w;
    o->height = hgt;
    if (av_frame_get_buffer(o, 0) < 0)
        return set_err(err, err_len, HWDEC_ERR_ALLOC, "av_frame_get_buffer", 0);
    return HWDEC_OK;
}

/* Copies a frame from GPU to RAM as NV12/P010, or repacks software. */
static int convert_sw(hwdec_ctx *h, AVFrame *src, char *err, int err_len)
{
    const int w = src->width, hgt = src->height;
    const int cw = (w + 1) >> 1, ch = (hgt + 1) >> 1;
    enum AVPixelFormat target;
    int bps, planar, y, x, r;
    AVFrame *o = h->out;

    switch (src->format) {
    case AV_PIX_FMT_YUV420P:
        target = AV_PIX_FMT_NV12; bps = 1; planar = 1; break;
    case AV_PIX_FMT_YUV420P10LE:
        target = AV_PIX_FMT_P010LE; bps = 2; planar = 1; break;
    case AV_PIX_FMT_NV12:
        target = AV_PIX_FMT_NV12; bps = 1; planar = 0; break;
    case AV_PIX_FMT_P010LE:
        target = AV_PIX_FMT_P010LE; bps = 2; planar = 0; break;
    default:
        return set_err(err, err_len, HWDEC_ERR_FMT, "formato de pixel no soportado",
                       0);
    }

    r = out_prepare(h, target, w, hgt, err, err_len);
    if (r < 0)
        return r;

    /* Y plane: in 10 bits the value is shifted to the high bits (P010). */
    for (y = 0; y < hgt; y++) {
        const uint8_t *s = src->data[0] + (ptrdiff_t)y * src->linesize[0];
        uint8_t *d = o->data[0] + (ptrdiff_t)y * o->linesize[0];
        if (bps == 1 || !planar) {
            memcpy(d, s, (size_t)(w * bps));
        } else {
            for (x = 0; x < w; x++) {
                uint16_t v = (uint16_t)(((const uint16_t *)s)[x] << 6);
                ((uint16_t *)d)[x] = v;
            }
        }
    }

    /* UV plane: interleaved U,V,U,V. */
    for (y = 0; y < ch; y++) {
        uint8_t *d = o->data[1] + (ptrdiff_t)y * o->linesize[1];
        if (!planar) {
            const uint8_t *s = src->data[1] + (ptrdiff_t)y * src->linesize[1];
            memcpy(d, s, (size_t)(2 * cw * bps));
            continue;
        }
        {
            const uint8_t *su = src->data[1] + (ptrdiff_t)y * src->linesize[1];
            const uint8_t *sv = src->data[2] + (ptrdiff_t)y * src->linesize[2];
            if (bps == 1) {
                for (x = 0; x < cw; x++) {
                    d[2 * x] = su[x];
                    d[2 * x + 1] = sv[x];
                }
            } else {
                uint16_t *d16 = (uint16_t *)d;
                for (x = 0; x < cw; x++) {
                    d16[2 * x] = (uint16_t)(((const uint16_t *)su)[x] << 6);
                    d16[2 * x + 1] = (uint16_t)(((const uint16_t *)sv)[x] << 6);
                }
            }
        }
    }
    return HWDEC_OK;
}

static int to_cpu(hwdec_ctx *h, AVFrame *src, char *err, int err_len)
{
    if (src->format == AV_PIX_FMT_D3D11 && src->hw_frames_ctx) {
        const AVHWFramesContext *hfc = (const AVHWFramesContext *)src->hw_frames_ctx->data;
        enum AVPixelFormat target;
        int r;
        if (hfc->sw_format == AV_PIX_FMT_NV12)
            target = AV_PIX_FMT_NV12;
        else if (hfc->sw_format == AV_PIX_FMT_P010LE)
            target = AV_PIX_FMT_P010LE;
        else
            return set_err(err, err_len, HWDEC_ERR_FMT,
                           "formato de superficie D3D11 no soportado", 0);
        r = out_prepare(h, target, src->width, src->height, err, err_len);
        if (r < 0)
            return r;
        r = av_hwframe_transfer_data(h->out, src, 0);
        if (r < 0) {
            av_frame_unref(h->out);
            return set_err(err, err_len, HWDEC_ERR_XFER, "av_hwframe_transfer_data", r);
        }
        return HWDEC_OK;
    }
    return convert_sw(h, src, err, err_len);
}

static void reset_input(hwdec_ctx *h)
{
    av_frame_unref(h->scratch);
    av_frame_unref(h->pending);
    av_frame_unref(h->cand);
    av_frame_unref(h->out);
    if (h->pkt)
        av_packet_unref(h->pkt);
    avcodec_free_context(&h->dec);
    av_buffer_unref(&h->hw_dev);
    avformat_close_input(&h->fmt);
    h->st = NULL;
    h->stream_idx = -1;
    h->hardware = 0;
    h->origin_us = 0;
    h->frame_dur_us = 40000;
    h->last_pts_us = 0;
    h->have_last = 0;
    h->duration_us = 0;
    h->rotation = 0;
    h->fps = 0.0;
    h->codec_name[0] = '\0';
    h->pix_fmt_name[0] = '\0';
    h->pkt_held = 0;
    h->input_eof = 0;
    h->drain_sent = 0;
    h->has_pending = 0;
    h->has_cand = 0;
    h->seeking = 0;
    h->out_pts_us = 0;
}

static int open_once(hwdec_ctx *h, const char *path, int prefer_hw, char *err, int err_len)
{
    const AVCodec *codec = NULL;
    AVCodecParameters *par;
    AVRational fr;
    enum AVPixelFormat shown;
    int r;

    r = avformat_open_input(&h->fmt, path, NULL, NULL);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_OPEN, "avformat_open_input", r);
    r = avformat_find_stream_info(h->fmt, NULL);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_OPEN, "avformat_find_stream_info", r);
    r = av_find_best_stream(h->fmt, AVMEDIA_TYPE_VIDEO, -1, -1, &codec, 0);
    if (r == AVERROR_STREAM_NOT_FOUND)
        return set_err(err, err_len, HWDEC_ERR_OPEN, "el contenedor no tiene pista de video", 0);
    if (r == AVERROR_DECODER_NOT_FOUND || !codec)
        return set_err(err, err_len, HWDEC_ERR_CODEC, "no hay decodificador para la pista de video", 0);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_OPEN, "av_find_best_stream", r);

    h->stream_idx = r;
    h->st = h->fmt->streams[r];
    par = h->st->codecpar;

    h->dec = avcodec_alloc_context3(codec);
    if (!h->dec)
        return set_err(err, err_len, HWDEC_ERR_ALLOC, "avcodec_alloc_context3", 0);
    r = avcodec_parameters_to_context(h->dec, par);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_CODEC, "avcodec_parameters_to_context", r);
    h->dec->pkt_timebase = h->st->time_base;
    h->dec->thread_count = 0; /* automatic: multithreaded in software */

    if (prefer_hw && codec_has_d3d11(codec) &&
        av_hwdevice_ctx_create(&h->hw_dev, AV_HWDEVICE_TYPE_D3D11VA, NULL, NULL, 0) >= 0) {
        h->dec->hw_device_ctx = av_buffer_ref(h->hw_dev);
        if (!h->dec->hw_device_ctx)
            return set_err(err, err_len, HWDEC_ERR_ALLOC, "av_buffer_ref(dispositivo)", 0);
        h->dec->get_format = pick_hw_format;
        h->dec->extra_hw_frames = 4;
    }

    r = avcodec_open2(h->dec, codec, NULL);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_CODEC, "avcodec_open2", r);

    /* The timeline is the container's own, the one FFMS2 indexes (the picture, the
     * subtitle layer and the line times are all paired on it). A video stream
     * that starts after zero (Matroska with a first frame at 84 ms) keeps that
     * offset: removing it shifted every picture by the start time and no
     * subtitle layer ever matched its picture. */
    h->origin_us = 0;
    if (h->fmt->duration != AV_NOPTS_VALUE)
        h->duration_us = h->fmt->duration;
    else if (h->st->duration != AV_NOPTS_VALUE)
        h->duration_us = av_rescale_q(h->st->duration, h->st->time_base, AV_TIME_BASE_Q);

    fr = av_guess_frame_rate(h->fmt, h->st, NULL);
    h->fps = (fr.num > 0 && fr.den > 0) ? av_q2d(fr) : 0.0;
    h->frame_dur_us = h->fps > 0.0 ? (int64_t)llround(1e6 / h->fps) : 40000;
    h->rotation = read_rotation(h->st);
    snprintf(h->codec_name, sizeof h->codec_name, "%s", avcodec_get_name(par->codec_id));

    /* First frame: confirms whether the hardware really works (if the
     * driver rejects the decoder it fails here and the caller retries). */
    r = fetch(h, h->scratch, err, err_len);
    if (r == HWDEC_OK) {
        av_frame_move_ref(h->pending, h->scratch);
        h->pending_pts_us = h->out_pts_us;
        h->has_pending = 1;
    } else if (r != HWDEC_EOF) {
        return r;
    }

    h->hardware = (h->has_pending ? h->pending->format : h->dec->pix_fmt) == AV_PIX_FMT_D3D11;
    if (h->has_pending && h->pending->hw_frames_ctx && h->hardware)
        shown = ((const AVHWFramesContext *)h->pending->hw_frames_ctx->data)->sw_format;
    else
        shown = h->has_pending ? h->pending->format : h->dec->pix_fmt;
    snprintf(h->pix_fmt_name, sizeof h->pix_fmt_name, "%s",
             av_get_pix_fmt_name(shown) ? av_get_pix_fmt_name(shown) : "desconocido");
    return HWDEC_OK;
}

int hwdec_open(const char *path_utf8, int prefer_hw, hwdec_ctx **out, char *err, int err_len)
{
    hwdec_ctx *h;
    int r;

    if (out)
        *out = NULL;
    if (!path_utf8 || !out)
        return set_err(err, err_len, HWDEC_ERR_ARG, "argumentos nulos", 0);

    h = calloc(1, sizeof *h);
    if (!h)
        return set_err(err, err_len, HWDEC_ERR_ALLOC, "calloc", 0);
    h->stream_idx = -1;
    h->pkt = av_packet_alloc();
    h->scratch = av_frame_alloc();
    h->pending = av_frame_alloc();
    h->cand = av_frame_alloc();
    h->out = av_frame_alloc();
    if (!h->pkt || !h->scratch || !h->pending || !h->cand || !h->out) {
        r = set_err(err, err_len, HWDEC_ERR_ALLOC, "av_*_alloc", 0);
        hwdec_close(h);
        return r;
    }

    r = open_once(h, path_utf8, prefer_hw, err, err_len);
    if (r < 0 && prefer_hw) {
        /* No usable D3D11VA (driver, codec or hwaccel): same file in software. */
        reset_input(h);
        r = open_once(h, path_utf8, 0, err, err_len);
    }
    if (r < 0) {
        hwdec_close(h);
        return r;
    }
    *out = h;
    return HWDEC_OK;
}

void hwdec_close(hwdec_ctx *h)
{
    if (!h)
        return;
    reset_input(h);
    av_packet_free(&h->pkt);
    av_frame_free(&h->scratch);
    av_frame_free(&h->pending);
    av_frame_free(&h->cand);
    av_frame_free(&h->out);
    free(h);
}

void hwdec_get_info(const hwdec_ctx *h, hwdec_info *info)
{
    if (!h || !info)
        return;
    memset(info, 0, sizeof *info);
    info->width = h->dec ? h->dec->width : 0;
    info->height = h->dec ? h->dec->height : 0;
    info->fps = h->fps;
    info->duration_us = h->duration_us;
    info->hardware = h->hardware;
    info->rotation = h->rotation;
    snprintf(info->codec, sizeof info->codec, "%s", h->codec_name);
    snprintf(info->pix_fmt, sizeof info->pix_fmt, "%s", h->pix_fmt_name);
}

int hwdec_seek(hwdec_ctx *h, int64_t target_us, char *err, int err_len)
{
    int64_t ts;
    int r;

    if (!h || !h->fmt || !h->dec)
        return set_err(err, err_len, HWDEC_ERR_ARG, "contexto no abierto", 0);
    if (target_us < 0)
        target_us = 0;

    ts = av_rescale_q(target_us + h->origin_us, AV_TIME_BASE_Q, h->st->time_base);
    r = av_seek_frame(h->fmt, h->stream_idx, ts, AVSEEK_FLAG_BACKWARD);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_SEEK, "av_seek_frame", r);

    avcodec_flush_buffers(h->dec);
    av_packet_unref(h->pkt);
    h->pkt_held = 0;
    h->input_eof = 0;
    h->drain_sent = 0;
    av_frame_unref(h->pending);
    h->has_pending = 0;
    av_frame_unref(h->cand);
    h->has_cand = 0;
    h->seeking = 1;
    h->target_us = target_us;
    return HWDEC_OK;
}

int hwdec_next_frame(hwdec_ctx *h, hwdec_frame *fr, char *err, int err_len)
{
    int r;
    int32_t matrix;
    int full_range;

    if (!h || !fr || !h->dec)
        return set_err(err, err_len, HWDEC_ERR_ARG, "contexto no abierto", 0);

    if (h->seeking) {
        h->seeking = 0;
        for (;;) {
            r = fetch(h, h->scratch, err, err_len);
            if (r == HWDEC_EOF)
                break;
            if (r < 0)
                return r;
            if (h->out_pts_us <= h->target_us) {
                /* Discarded, but it is the best candidate so far. */
                av_frame_unref(h->cand);
                av_frame_move_ref(h->cand, h->scratch);
                h->cand_pts_us = h->out_pts_us;
                h->has_cand = 1;
            } else {
                av_frame_unref(h->pending);
                av_frame_move_ref(h->pending, h->scratch);
                h->pending_pts_us = h->out_pts_us;
                h->has_pending = 1;
                break;
            }
        }
        if (h->has_cand) {
            av_frame_unref(h->scratch);
            av_frame_move_ref(h->scratch, h->cand);
            h->has_cand = 0;
            h->out_pts_us = h->cand_pts_us;
        } else if (h->has_pending) {
            r = fetch(h, h->scratch, err, err_len); /* delivers the pending one */
            if (r < 0)
                return r;
        } else {
            return HWDEC_EOF;
        }
    } else {
        r = fetch(h, h->scratch, err, err_len);
        if (r == HWDEC_EOF)
            return HWDEC_EOF;
        if (r < 0)
            return r;
    }

    matrix = matrix_of(h->scratch);
    full_range = h->scratch->color_range == AVCOL_RANGE_JPEG;
    r = to_cpu(h, h->scratch, err, err_len);
    if (r < 0)
        return r;
    av_frame_unref(h->scratch);

    memset(fr, 0, sizeof *fr);
    fr->pts_us = h->out_pts_us;
    fr->width = h->out->width;
    fr->height = h->out->height;
    fr->p010 = h->out->format == AV_PIX_FMT_P010LE;
    fr->matrix = matrix;
    fr->full_range = full_range;
    fr->linesize[0] = h->out->linesize[0];
    fr->linesize[1] = h->out->linesize[1];
    fr->rows[0] = h->out->height;
    fr->rows[1] = (h->out->height + 1) >> 1;
    return HWDEC_OK;
}

const uint8_t *hwdec_plane(const hwdec_ctx *h, int plane)
{
    if (!h || plane < 0 || plane > 1 || !h->out->buf[0])
        return NULL;
    return h->out->data[plane];
}

int hwdec_yuv_to_rgba(int width, int height, int p010, int matrix, int full_range,
                      const uint8_t *y, int y_stride, const uint8_t *uv, int uv_stride,
                      uint8_t *rgba, int rgba_stride, char *err, int err_len)
{
    struct SwsContext *sws;
    const int *coef;
    const uint8_t *src[4];
    int src_ls[4];
    uint8_t *dst[4];
    int dst_ls[4];
    enum AVPixelFormat src_fmt;
    int r;

    if (!y || !uv || !rgba || width <= 0 || height <= 0)
        return set_err(err, err_len, HWDEC_ERR_ARG, "argumentos nulos", 0);

    src_fmt = p010 ? AV_PIX_FMT_P010LE : AV_PIX_FMT_NV12;
    sws = sws_getContext(width, height, src_fmt, width, height, AV_PIX_FMT_RGBA,
                         SWS_BICUBIC, NULL, NULL, NULL);
    if (!sws)
        return set_err(err, err_len, HWDEC_ERR_FMT, "sws_getContext", 0);

    switch (matrix) {
    case 1:  coef = sws_getCoefficients(SWS_CS_ITU709); break;
    case 2:  coef = sws_getCoefficients(SWS_CS_BT2020); break;
    default: coef = sws_getCoefficients(SWS_CS_ITU601); break;
    }
    sws_setColorspaceDetails(sws, coef, full_range ? 1 : 0,
                             sws_getCoefficients(SWS_CS_DEFAULT), 1, 0, 1 << 16, 1 << 16);

    src[0] = y;
    src[1] = uv;
    src[2] = NULL;
    src[3] = NULL;
    src_ls[0] = y_stride;
    src_ls[1] = uv_stride;
    src_ls[2] = src_ls[3] = 0;
    dst[0] = rgba;
    dst[1] = dst[2] = dst[3] = NULL;
    dst_ls[0] = rgba_stride;
    dst_ls[1] = dst_ls[2] = dst_ls[3] = 0;

    r = sws_scale(sws, src, src_ls, 0, height, dst, dst_ls);
    sws_freeContext(sws);
    if (r != height)
        return set_err(err, err_len, HWDEC_ERR_FMT, "sws_scale", 0);
    return HWDEC_OK;
}
