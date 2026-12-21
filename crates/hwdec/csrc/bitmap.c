/* Local PGS / DVD subtitle demux and palette expansion for offline OCR.
 * The caller owns no AV objects. Output is valid until the next call. */
#include <stdint.h>
#include <string.h>
#include <limits.h>
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/mem.h>

typedef struct {
    AVFormatContext *fmt;
    AVCodecContext *codec;
    AVPacket *pkt;
    int stream;
    int64_t origin;
    uint8_t *rgb;
} sc_bitmap;

void sc_bitmap_close(sc_bitmap *ctx)
{
    if (!ctx) return;
    av_free(ctx->rgb);
    av_packet_free(&ctx->pkt);
    avcodec_free_context(&ctx->codec);
    avformat_close_input(&ctx->fmt);
    av_free(ctx);
}

/* Ordinal is among subtitle streams of the selected codec only. */
sc_bitmap *sc_bitmap_open(const char *path, int dvd, int ordinal)
{
    sc_bitmap *ctx = av_mallocz(sizeof(*ctx));
    if (!ctx) return NULL;
    AVDictionary *options = NULL;
    av_dict_set(&options, "protocol_whitelist", "file", 0);
    int rc = avformat_open_input(&ctx->fmt, path, NULL, &options);
    av_dict_free(&options);
    if (rc < 0 || avformat_find_stream_info(ctx->fmt, NULL) < 0) goto fail;
    int v = av_find_best_stream(ctx->fmt, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (v >= 0) {
        AVStream *video = ctx->fmt->streams[v];
        if (video->start_time != AV_NOPTS_VALUE)
            ctx->origin = av_rescale_q(video->start_time, video->time_base, AV_TIME_BASE_Q);
    }
    const enum AVCodecID id = dvd ? AV_CODEC_ID_DVD_SUBTITLE : AV_CODEC_ID_HDMV_PGS_SUBTITLE;
    for (unsigned i = 0; i < ctx->fmt->nb_streams; ++i) {
        AVStream *st = ctx->fmt->streams[i];
        if (st->codecpar->codec_id != id || ordinal-- != 0) continue;
        const AVCodec *dec = avcodec_find_decoder(id);
        if (!dec) goto fail;
        ctx->stream = (int)i;
        ctx->codec = avcodec_alloc_context3(dec);
        ctx->pkt = av_packet_alloc();
        if (!ctx->codec || !ctx->pkt ||
            avcodec_parameters_to_context(ctx->codec, st->codecpar) < 0) goto fail;
        ctx->codec->pkt_timebase = st->time_base;
        if (avcodec_open2(ctx->codec, dec, NULL) < 0) goto fail;
        return ctx;
    }
fail:
    sc_bitmap_close(ctx);
    return NULL;
}

static int compose(sc_bitmap *ctx, const AVSubtitle *sub, int *w, int *h)
{
    int left = INT_MAX, top = INT_MAX, right = 0, bottom = 0;
    if (!sub->num_rects) return 0;
    for (unsigned i = 0; i < sub->num_rects; ++i) {
        AVSubtitleRect *r = sub->rects[i];
        if (!r || r->type != SUBTITLE_BITMAP || !r->data[0] || !r->data[1] ||
            r->w <= 0 || r->h <= 0 || r->x < 0 || r->y < 0 || r->x > 16384 || r->y > 16384 ||
            r->w > 16384 || r->h > 16384 || r->linesize[0] < r->w ||
            r->nb_colors <= 0 || r->nb_colors > 256) return -1;
        left = FFMIN(left,r->x); top = FFMIN(top,r->y);
        right = FFMAX(right,r->x+r->w); bottom = FFMAX(bottom,r->y+r->h);
    }
    *w = right - left + 32;
    *h = bottom - top + 32;
    if ((int64_t)*w * *h > 36000000) return -1;
    ctx->rgb = av_calloc((size_t)*w * *h,3);
    if (!ctx->rgb) return -1;
    for (unsigned i = 0; i < sub->num_rects; ++i) {
        AVSubtitleRect *r = sub->rects[i];
        for (int y = 0; y < r->h; ++y) {
            const uint8_t *src = r->data[0] + (size_t)y*r->linesize[0];
            uint8_t *dst = ctx->rgb + 3*((size_t)(y+r->y-top+16)* *w + r->x-left+16);
            for (int x = 0; x < r->w; ++x, dst+=3) {
                if (src[x] >= r->nb_colors) continue;
                uint32_t color;
                memcpy(&color,r->data[1]+4*src[x],4);
                unsigned alpha = color >> 24;
                for (int c = 0; c < 3; ++c)
                    dst[c] = (uint8_t)((alpha*((color >> (16-8*c))&255)+(255-alpha)*dst[c]+127)/255);
            }
        }
    }
    return 0;
}

/* 0 EOF, 1 display or clear, 2 yield to cancellation, negative error. */
int sc_bitmap_next(sc_bitmap *ctx, int64_t *start, int64_t *end, int *w, int *h, const uint8_t **data)
{
    av_freep(&ctx->rgb);
    *w = *h = 0;
    *data = NULL;
    for (int n=0; n<128; ++n) {
        AVPacket *pkt = ctx->pkt;
        av_packet_unref(pkt);
        int rc = av_read_frame(ctx->fmt,pkt);
        if (rc < 0) return rc == AVERROR_EOF ? 0 : -1;
        if (pkt->stream_index != ctx->stream) continue;
        AVRational tb = ctx->fmt->streams[ctx->stream]->time_base;
        int64_t pos = pkt->pts, duration = pkt->duration;
        AVSubtitle sub = {0};
        int got = 0;
        rc = avcodec_decode_subtitle2(ctx->codec,&sub,&got,pkt);
        if (rc < 0) { avsubtitle_free(&sub); return -1; }
        if (!got) { avsubtitle_free(&sub); continue; }
        int64_t pts = sub.pts != AV_NOPTS_VALUE ? sub.pts : av_rescale_q(pos,tb,AV_TIME_BASE_Q);
        if ((sub.pts == AV_NOPTS_VALUE && pos == AV_NOPTS_VALUE) ||
            pts > INT64_MAX/4 || pts < INT64_MIN/4 || ctx->origin > INT64_MAX/4 || ctx->origin < INT64_MIN/4) {
            avsubtitle_free(&sub); return -1;
        }
        pts -= ctx->origin;
        *start = pts + (int64_t)sub.start_display_time*1000;
        *end = INT64_MAX;
        if (sub.end_display_time != UINT32_MAX && sub.end_display_time > sub.start_display_time)
            *end = pts + (int64_t)sub.end_display_time*1000;
        if (duration > 0) {
            int64_t us = av_rescale_q(duration,tb,AV_TIME_BASE_Q);
            /* DVD control times are quantized to 1024 ticks at 90 kHz.
             * Prefer Matroska's duration when the difference fits one tick. */
            if (us > 0 && us < INT64_MAX/4 &&
                (*end == INT64_MAX || (ctx->codec->codec_id == AV_CODEC_ID_DVD_SUBTITLE &&
                 FFABS((*end - pts) - us) <= 11378))) *end = pts + us;
        }
        rc = compose(ctx,&sub,w,h);
        avsubtitle_free(&sub);
        if (rc < 0) return -1;
        *data = ctx->rgb;
        return 1;
    }
    return 2;
}
