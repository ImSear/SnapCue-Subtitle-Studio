/* Thin layer over libavformat/libavcodec (D3D11VA) and libswscale.
 *
 * Flow: the decoder delivers frames in presentation order. With
 * hardware the frame lives in GPU memory (AV_PIX_FMT_D3D11) and is copied to
 * RAM with av_hwframe_transfer_data as NV12 or P010. With software the frame
 * is already in RAM (yuv420p or yuv420p10le) and is repacked to NV12/P010 so that
 * Rust always receives the same semi-planar format.
 *
 * PTS: the stream's start_time (its first frame) is subtracted and the result is
 * converted to microseconds, so the first frame is at zero, as in the FFMS2
 * timecodes the application uses. Frames without PTS get the previous one plus
 * the nominal frame duration (average fps).
 *
 * Seek: av_seek_frame BACKWARD to the previous keyframe, flush of the
 * decoder and, on the next next_frame, frames are decoded discarding those
 * with PTS less than or equal to the target, keeping the last one (the one shown
 * at the target instant); the first frame after it stays pending.
 *
 * Zero copy (hwdec_next_frame_to): a hardware frame is copied on the GPU from
 * the decoder's texture array into an NV12/P010 texture of our own, and a
 * compute shader splits its planes into a "slot": a luma texture (R8/R16) and
 * a chroma texture (R8G8/R16G16), both created with NT shared handles. The
 * renderer imports them (Vulkan external memory) and draws the frame without it
 * ever reaching RAM. Single-plane textures are shared because importers do not
 * agree on the plane layout of large NV12/P010 textures (on an Intel Arc the
 * chroma of a 4K P010 texture came out misplaced). The work is waited for with
 * a D3D11 fence (or an event query on older drivers) before the frame is handed
 * over, so the importer reads a finished picture. */

#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>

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
#include <libavutil/hwcontext_d3d11va.h>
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
    int peeked;          /* scratch holds the picture awaiting delivery */
    int seeking;
    int64_t target_us;
    /* Seek that delivers every frame from the keyframe on (not only the one at
     * the target): frames before the first keyframe frame are dropped. */
    int from_kf;
    int kf_seen;
    int64_t kf_pts_us;
    int sparse_count;
    int64_t sparse_pts[32];
    int64_t sparse_through;

    AVFrame *out;       /* RAM frame NV12/P010 delivered to Rust */
    int64_t out_pts_us;

    /* Adapter requested by hwdec_open_on. */
    int has_luid;
    int64_t luid;

    /* Zero copy, on slot_dev: the NV12/P010 copy of the frame with a view of
     * each plane, the plane splitter and the shared slots (luma and chroma
     * textures, all of the same format and size). */
    ID3D11Device *slot_dev;
    ID3D11Texture2D *mid;
    ID3D11ShaderResourceView *mid_srv[2];
    ID3D11ComputeShader *splitter;
    ID3D11Texture2D *slot_tex[HWDEC_MAX_SLOTS][2];
    ID3D11UnorderedAccessView *slot_uav[HWDEC_MAX_SLOTS][2];
    HANDLE slot_handle[HWDEC_MAX_SLOTS][2];
    int32_t slot_gen[HWDEC_MAX_SLOTS];
    int32_t gen_counter;
    DXGI_FORMAT slot_fmt;
    UINT slot_w;
    UINT slot_h;
    /* Completion of the copies: a fence when the driver has one, else a query. */
    ID3D11Fence *fence;
    ID3D11DeviceContext4 *ctx4;
    HANDLE fence_event;
    UINT64 fence_value;
    ID3D11Query *query;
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

/* A single-threaded AVC decoder can leave unreferenced pictures out of a
 * reverse pass. Keep the requested frames, their neighbours, every reference
 * and the entire stream from the goal on. Unknown timestamps take the full
 * path. The caller validates every captured PTS against the index. */
int hwdec_sparse_targets(hwdec_ctx *h, const int64_t *pts, int count, int64_t through)
{
    if (!h || !h->from_kf || !h->dec || h->dec->codec_id != AV_CODEC_ID_H264 ||
        h->dec->thread_count != 1 || !h->hardware || !pts || count < 1 || count > 32 ||
        h->frame_dur_us <= 0 || h->frame_dur_us > 100000 || through < 0)
        return 0;
    memcpy(h->sparse_pts, pts, sizeof(int64_t) * count);
    h->sparse_through = through;
    h->sparse_count = count;
    return 1;
}

static int disposable_packet(const hwdec_ctx *h)
{
    int i;
    int64_t pts, guard;
    if (!h->sparse_count || h->pkt->pts == AV_NOPTS_VALUE || (h->pkt->flags & AV_PKT_FLAG_KEY))
        return 0;
    pts = av_rescale_q(h->pkt->pts, h->st->time_base, AV_TIME_BASE_Q);
    if (h->origin_us < 0 || pts < h->origin_us)
        return 0;
    pts -= h->origin_us;
    guard = 2 * h->frame_dur_us + 2000;
    if (pts >= h->sparse_through - guard)
        return 0;
    for (i = 0; i < h->sparse_count; ++i) {
        int64_t t = h->sparse_pts[i];
        if (t < 0 || (pts >= t - guard && pts - t <= guard))
            return 0;
    }
    return 1;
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
        {
            enum AVDiscard saved = h->dec->skip_frame;
            if (disposable_packet(h))
                h->dec->skip_frame = AVDISCARD_NONREF;
            r = avcodec_send_packet(h->dec, h->pkt);
            h->dec->skip_frame = saved;
        }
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

/* Frees the frame copy, its plane views and the splitter. */
static void mid_release(hwdec_ctx *h)
{
    int p;
    for (p = 0; p < 2; p++) {
        if (h->mid_srv[p])
            ID3D11ShaderResourceView_Release(h->mid_srv[p]);
        h->mid_srv[p] = NULL;
    }
    if (h->mid)
        ID3D11Texture2D_Release(h->mid);
    if (h->splitter)
        ID3D11ComputeShader_Release(h->splitter);
    h->mid = NULL;
    h->splitter = NULL;
}

/* Frees the shared slots and the completion objects. A texture already
 * imported elsewhere keeps its memory: the import holds its own reference. */
void hwdec_release_slot(hwdec_ctx *h, int i)
{
    int p;
    if (h && i >= 0 && i < HWDEC_MAX_SLOTS) {
        for (p = 0; p < 2; p++) {
            if (h->slot_uav[i][p])
                ID3D11UnorderedAccessView_Release(h->slot_uav[i][p]);
            if (h->slot_tex[i][p])
                ID3D11Texture2D_Release(h->slot_tex[i][p]);
            if (h->slot_handle[i][p])
                CloseHandle(h->slot_handle[i][p]);
            h->slot_uav[i][p] = NULL;
            h->slot_tex[i][p] = NULL;
            h->slot_handle[i][p] = NULL;
        }
        h->slot_gen[i] = 0;
    }
}

static void slots_release(hwdec_ctx *h)
{
    int i;
    for (i = 0; i < HWDEC_MAX_SLOTS; i++)
        hwdec_release_slot(h, i);
    mid_release(h);
    if (h->fence)
        ID3D11Fence_Release(h->fence);
    if (h->ctx4)
        ID3D11DeviceContext4_Release(h->ctx4);
    if (h->fence_event)
        CloseHandle(h->fence_event);
    if (h->query)
        ID3D11Query_Release(h->query);
    if (h->slot_dev)
        ID3D11Device_Release(h->slot_dev);
    h->fence = NULL;
    h->ctx4 = NULL;
    h->fence_event = NULL;
    h->fence_value = 0;
    h->query = NULL;
    h->slot_dev = NULL;
    h->slot_fmt = DXGI_FORMAT_UNKNOWN;
    h->slot_w = 0;
    h->slot_h = 0;
}

/* Copies each plane of the NV12/P010 frame into its own single-plane texture.
 * The values are moved through unorm floats, which is exact for 8 and 16 bits. */
static const char SPLITTER_HLSL[] =
    "Texture2D<float> src_y : register(t0);\n"
    "Texture2D<float2> src_uv : register(t1);\n"
    "RWTexture2D<unorm float> dst_y : register(u0);\n"
    "RWTexture2D<unorm float2> dst_uv : register(u1);\n"
    "[numthreads(16, 16, 1)]\n"
    "void main(uint3 id : SV_DispatchThreadID) {\n"
    "    uint w, h;\n"
    "    dst_y.GetDimensions(w, h);\n"
    "    if (id.x < w && id.y < h) dst_y[id.xy] = src_y.Load(int3(id.xy, 0));\n"
    "    dst_uv.GetDimensions(w, h);\n"
    "    if (id.x < w && id.y < h) dst_uv[id.xy] = src_uv.Load(int3(id.xy, 0));\n"
    "}\n";

typedef HRESULT(WINAPI *d3d_compile_fn)(LPCVOID, SIZE_T, LPCSTR, const D3D_SHADER_MACRO *,
                                        ID3DInclude *, LPCSTR, LPCSTR, UINT, UINT, ID3DBlob **,
                                        ID3DBlob **);

/* The splitter's bytecode, compiled once per process with the system's
 * d3dcompiler_47.dll (part of Windows 10 and later). */
static INIT_ONCE splitter_once = INIT_ONCE_STATIC_INIT;
static ID3DBlob *splitter_code;

static BOOL CALLBACK compile_splitter(PINIT_ONCE once, PVOID param, PVOID *ctx)
{
    HMODULE lib = LoadLibraryW(L"d3dcompiler_47.dll");
    d3d_compile_fn compile = lib ? (d3d_compile_fn)(void *)GetProcAddress(lib, "D3DCompile") : NULL;
    ID3DBlob *errors = NULL;
    (void)once;
    (void)param;
    (void)ctx;
    if (compile && FAILED(compile(SPLITTER_HLSL, sizeof SPLITTER_HLSL - 1, "hwdec-splitter", NULL,
                                  NULL, "main", "cs_5_0", 0, 0, &splitter_code, &errors)))
        splitter_code = NULL;
    if (errors)
        ID3D10Blob_Release(errors);
    return TRUE;
}

/* Fence (D3D11.4) to wait for the GPU work without spinning; an event query
 * when the driver has no fences. */
static int sync_prepare(hwdec_ctx *h, ID3D11Device *dev, ID3D11DeviceContext *ctx,
                        char *err, int err_len)
{
    ID3D11Device5 *dev5 = NULL;
    D3D11_QUERY_DESC qd;
    if (h->fence || h->query)
        return HWDEC_OK;
    if (SUCCEEDED(ID3D11Device_QueryInterface(dev, &IID_ID3D11Device5, (void **)&dev5))) {
        HRESULT hr = ID3D11Device5_CreateFence(dev5, 0, D3D11_FENCE_FLAG_NONE, &IID_ID3D11Fence,
                                               (void **)&h->fence);
        ID3D11Device5_Release(dev5);
        if (SUCCEEDED(hr) &&
            SUCCEEDED(ID3D11DeviceContext_QueryInterface(ctx, &IID_ID3D11DeviceContext4,
                                                         (void **)&h->ctx4))) {
            h->fence_event = CreateEventW(NULL, FALSE, FALSE, NULL);
            if (h->fence_event)
                return HWDEC_OK;
        }
        if (h->ctx4)
            ID3D11DeviceContext4_Release(h->ctx4);
        if (h->fence)
            ID3D11Fence_Release(h->fence);
        h->ctx4 = NULL;
        h->fence = NULL;
    }
    memset(&qd, 0, sizeof qd);
    qd.Query = D3D11_QUERY_EVENT;
    if (FAILED(ID3D11Device_CreateQuery(dev, &qd, &h->query))) {
        h->query = NULL;
        return set_err(err, err_len, HWDEC_ERR_XFER, "ID3D11Device::CreateQuery", 0);
    }
    return HWDEC_OK;
}

/* Formats of the luma and chroma planes of a 4:2:0 surface format. */
static void plane_formats(DXGI_FORMAT fmt, DXGI_FORMAT planes[2])
{
    const int deep = fmt == DXGI_FORMAT_P010;
    planes[0] = deep ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM;
    planes[1] = deep ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM;
}

/* The NV12/P010 copy of the frame, its plane views and the splitter, for
 * frames of this format and size (a change of either recreates everything). */
static int mid_prepare(hwdec_ctx *h, ID3D11Device *dev, DXGI_FORMAT fmt, UINT w, UINT hgt,
                       char *err, int err_len)
{
    D3D11_TEXTURE2D_DESC d;
    D3D11_SHADER_RESOURCE_VIEW_DESC v;
    DXGI_FORMAT planes[2];
    int p;

    if (h->slot_dev != dev || h->slot_fmt != fmt || h->slot_w != w || h->slot_h != hgt) {
        slots_release(h);
        h->slot_dev = dev;
        ID3D11Device_AddRef(dev);
        h->slot_fmt = fmt;
        h->slot_w = w;
        h->slot_h = hgt;
    }
    if (h->mid && h->splitter && h->mid_srv[0] && h->mid_srv[1])
        return HWDEC_OK;
    mid_release(h); /* whatever a failed attempt left */

    InitOnceExecuteOnce(&splitter_once, compile_splitter, NULL, NULL);
    if (!splitter_code)
        return set_err(err, err_len, HWDEC_ERR_XFER, "D3DCompile (plane splitter)", 0);
    if (FAILED(ID3D11Device_CreateComputeShader(dev, ID3D10Blob_GetBufferPointer(splitter_code),
                                                ID3D10Blob_GetBufferSize(splitter_code), NULL,
                                                &h->splitter))) {
        h->splitter = NULL;
        return set_err(err, err_len, HWDEC_ERR_XFER, "CreateComputeShader", 0);
    }

    memset(&d, 0, sizeof d);
    d.Width = w;
    d.Height = hgt;
    d.MipLevels = 1;
    d.ArraySize = 1;
    d.Format = fmt;
    d.SampleDesc.Count = 1;
    d.Usage = D3D11_USAGE_DEFAULT;
    d.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    if (FAILED(ID3D11Device_CreateTexture2D(dev, &d, NULL, &h->mid))) {
        h->mid = NULL;
        mid_release(h);
        return set_err(err, err_len, HWDEC_ERR_XFER, "CreateTexture2D (frame copy)", 0);
    }
    plane_formats(fmt, planes);
    for (p = 0; p < 2; p++) {
        memset(&v, 0, sizeof v);
        v.Format = planes[p]; /* the view format selects the plane */
        v.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
        v.Texture2D.MipLevels = 1;
        if (FAILED(ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)h->mid, &v,
                                                         &h->mid_srv[p]))) {
            h->mid_srv[p] = NULL;
            mid_release(h);
            return set_err(err, err_len, HWDEC_ERR_XFER, "CreateShaderResourceView (plane)", 0);
        }
    }
    return HWDEC_OK;
}

/* Creates slot `slot` if it does not exist yet: a shared luma texture and a
 * shared chroma texture, each writable by the splitter. */
static int slot_prepare(hwdec_ctx *h, ID3D11Device *dev, int slot, char *err, int err_len)
{
    D3D11_TEXTURE2D_DESC d;
    DXGI_FORMAT planes[2];
    int p;

    if (h->slot_handle[slot][0] && h->slot_handle[slot][1])
        return HWDEC_OK;
    plane_formats(h->slot_fmt, planes);
    for (p = 0; p < 2; p++) {
        IDXGIResource1 *res = NULL;
        HANDLE handle = NULL;
        HRESULT hr;
        if (h->slot_handle[slot][p])
            continue;
        /* What a failed attempt left behind. */
        if (h->slot_uav[slot][p])
            ID3D11UnorderedAccessView_Release(h->slot_uav[slot][p]);
        if (h->slot_tex[slot][p])
            ID3D11Texture2D_Release(h->slot_tex[slot][p]);
        h->slot_uav[slot][p] = NULL;
        h->slot_tex[slot][p] = NULL;
        memset(&d, 0, sizeof d);
        d.Width = p ? h->slot_w / 2 : h->slot_w;
        d.Height = p ? h->slot_h / 2 : h->slot_h;
        d.MipLevels = 1;
        d.ArraySize = 1;
        d.Format = planes[p];
        d.SampleDesc.Count = 1;
        d.Usage = D3D11_USAGE_DEFAULT;
        d.BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS;
        d.MiscFlags = D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;
        if (FAILED(ID3D11Device_CreateTexture2D(dev, &d, NULL, &h->slot_tex[slot][p])))
            return set_err(err, err_len, HWDEC_ERR_XFER, "CreateTexture2D (shared plane)", 0);
        if (FAILED(ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)h->slot_tex[slot][p],
                                                          NULL, &h->slot_uav[slot][p])))
            return set_err(err, err_len, HWDEC_ERR_XFER, "CreateUnorderedAccessView (plane)", 0);
        hr = ID3D11Texture2D_QueryInterface(h->slot_tex[slot][p], &IID_IDXGIResource1, (void **)&res);
        if (SUCCEEDED(hr)) {
            hr = IDXGIResource1_CreateSharedHandle(
                res, NULL, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE, NULL, &handle);
            IDXGIResource1_Release(res);
        }
        if (FAILED(hr) || !handle)
            return set_err(err, err_len, HWDEC_ERR_XFER, "CreateSharedHandle", 0);
        h->slot_handle[slot][p] = handle;
    }
    h->slot_gen[slot] = ++h->gen_counter;
    return HWDEC_OK;
}

/* Waits (sleeping, not spinning) until the GPU has finished the last frame. */
static int wait_copies(hwdec_ctx *h, const AVD3D11VADeviceContext *dh, char *err, int err_len)
{
    if (h->fence) {
        if (ID3D11Fence_GetCompletedValue(h->fence) >= h->fence_value)
            return HWDEC_OK;
        if (FAILED(ID3D11Fence_SetEventOnCompletion(h->fence, h->fence_value, h->fence_event)))
            return set_err(err, err_len, HWDEC_ERR_XFER, "ID3D11Fence::SetEventOnCompletion", 0);
        if (WaitForSingleObject(h->fence_event, 5000) != WAIT_OBJECT_0)
            return set_err(err, err_len, HWDEC_ERR_XFER, "the GPU did not finish the copy", 0);
        return HWDEC_OK;
    }
    {
        DWORD start = GetTickCount();
        for (;;) {
            HRESULT hr;
            dh->lock(dh->lock_ctx);
            hr = ID3D11DeviceContext_GetData(dh->device_context, (ID3D11Asynchronous *)h->query,
                                             NULL, 0, 0);
            dh->unlock(dh->lock_ctx);
            if (hr == S_OK)
                return HWDEC_OK;
            if (FAILED(hr))
                return set_err(err, err_len, HWDEC_ERR_XFER, "ID3D11DeviceContext::GetData", 0);
            if (GetTickCount() - start > 5000)
                return set_err(err, err_len, HWDEC_ERR_XFER, "the GPU did not finish the copy", 0);
            Sleep(1);
        }
    }
}

/* Puts a D3D11 frame (a slice of the decoder's texture array) into a slot:
 * copy to `mid`, split the planes into the slot textures, wait for the GPU. */
static int copy_to_slot(hwdec_ctx *h, AVFrame *src, int slot, hwdec_gpu_frame *g,
                        char *err, int err_len)
{
    const AVHWFramesContext *hfc = (const AVHWFramesContext *)src->hw_frames_ctx->data;
    const AVD3D11VADeviceContext *dh = (const AVD3D11VADeviceContext *)hfc->device_ctx->hwctx;
    ID3D11Texture2D *tex = (ID3D11Texture2D *)src->data[0];
    const UINT index = (UINT)(intptr_t)src->data[1];
    ID3D11ShaderResourceView *no_srv[2] = { NULL, NULL };
    ID3D11UnorderedAccessView *no_uav[2] = { NULL, NULL };
    D3D11_TEXTURE2D_DESC sd;
    D3D11_BOX box;
    UINT w, hgt;
    int r;

    if (!tex)
        return set_err(err, err_len, HWDEC_ERR_XFER, "D3D11 frame without a texture", 0);
    ID3D11Texture2D_GetDesc(tex, &sd);
    if (sd.Format != DXGI_FORMAT_NV12 && sd.Format != DXGI_FORMAT_P010)
        return set_err(err, err_len, HWDEC_ERR_FMT, "unsupported D3D11 surface format", 0);
    /* 4:2:0 surfaces have even sizes; the decoder's own is already aligned. */
    w = ((UINT)src->width + 1u) & ~1u;
    hgt = ((UINT)src->height + 1u) & ~1u;
    if (w > sd.Width)
        w = sd.Width & ~1u;
    if (hgt > sd.Height)
        hgt = sd.Height & ~1u;

    r = mid_prepare(h, dh->device, sd.Format, w, hgt, err, err_len);
    if (r < 0)
        return r;
    r = slot_prepare(h, dh->device, slot, err, err_len);
    if (r < 0)
        return r;
    r = sync_prepare(h, dh->device, dh->device_context, err, err_len);
    if (r < 0)
        return r;

    box.left = 0;
    box.top = 0;
    box.front = 0;
    box.right = w;
    box.bottom = hgt;
    box.back = 1;
    dh->lock(dh->lock_ctx);
    ID3D11DeviceContext_CopySubresourceRegion(dh->device_context, (ID3D11Resource *)h->mid, 0, 0,
                                              0, 0, (ID3D11Resource *)tex, index, &box);
    ID3D11DeviceContext_CSSetShader(dh->device_context, h->splitter, NULL, 0);
    ID3D11DeviceContext_CSSetShaderResources(dh->device_context, 0, 2, h->mid_srv);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(dh->device_context, 0, 2, h->slot_uav[slot],
                                                  NULL);
    ID3D11DeviceContext_Dispatch(dh->device_context, (w + 15u) / 16u, (hgt + 15u) / 16u, 1);
    /* Nothing stays bound: the next copy writes `mid`. */
    ID3D11DeviceContext_CSSetShaderResources(dh->device_context, 0, 2, no_srv);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(dh->device_context, 0, 2, no_uav, NULL);
    ID3D11DeviceContext_CSSetShader(dh->device_context, NULL, NULL, 0);
    if (h->fence)
        ID3D11DeviceContext4_Signal(h->ctx4, h->fence, ++h->fence_value);
    else
        ID3D11DeviceContext_End(dh->device_context, (ID3D11Asynchronous *)h->query);
    ID3D11DeviceContext_Flush(dh->device_context);
    dh->unlock(dh->lock_ctx);

    r = wait_copies(h, dh, err, err_len);
    if (r < 0)
        return r;

    g->on_gpu = 1;
    g->slot = slot;
    g->generation = h->slot_gen[slot];
    g->handle_y = h->slot_handle[slot][0];
    g->handle_uv = h->slot_handle[slot][1];
    g->tex_width = (int32_t)w;
    g->tex_height = (int32_t)hgt;
    return HWDEC_OK;
}

/* Index of the DXGI adapter with this LUID (the order FFmpeg uses for its
 * device string), or -1. */
static int adapter_index(int64_t luid)
{
    IDXGIFactory1 *factory = NULL;
    IDXGIAdapter1 *adapter = NULL;
    UINT i;
    int found = -1;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)))
        return -1;
    for (i = 0; IDXGIFactory1_EnumAdapters1(factory, i, &adapter) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 desc;
        if (SUCCEEDED(IDXGIAdapter1_GetDesc1(adapter, &desc))) {
            const int64_t id = ((int64_t)desc.AdapterLuid.HighPart << 32) |
                               (int64_t)desc.AdapterLuid.LowPart;
            if (id == luid)
                found = (int)i;
        }
        IDXGIAdapter1_Release(adapter);
        if (found >= 0)
            break;
    }
    IDXGIFactory1_Release(factory);
    return found;
}

static void reset_input(hwdec_ctx *h)
{
    slots_release(h);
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
    h->peeked = 0;
    h->seeking = 0;
    h->out_pts_us = 0;
}

static int open_once(hwdec_ctx *h, const char *path, int prefer_hw, char *err, int err_len)
{
    const AVCodec *codec = NULL;
    AVCodecParameters *par;
    AVRational fr;
    enum AVPixelFormat shown;
    char device_name[16];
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
    /* Frame threads each retain large decoded reference pictures. */
    h->dec->thread_count = (int)GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
    if (h->dec->thread_count < 1 || h->dec->thread_count > 4)
        h->dec->thread_count = 4;

    /* The adapter the renderer uses, when it asked for one: frames can only be
     * shared between devices of the same adapter. */
    device_name[0] = '\0';
    if (prefer_hw && h->has_luid) {
        const int index = adapter_index(h->luid);
        if (index >= 0)
            snprintf(device_name, sizeof device_name, "%d", index);
    }
    if (prefer_hw && codec_has_d3d11(codec) &&
        av_hwdevice_ctx_create(&h->hw_dev, AV_HWDEVICE_TYPE_D3D11VA,
                               device_name[0] ? device_name : NULL, NULL, 0) >= 0) {
        h->dec->hw_device_ctx = av_buffer_ref(h->hw_dev);
        if (!h->dec->hw_device_ctx)
            return set_err(err, err_len, HWDEC_ERR_ALLOC, "av_buffer_ref(dispositivo)", 0);
        h->dec->get_format = pick_hw_format;
        /* D3D11VA already supplies the codec's reference pool. The player
         * copies each result into its own slot and holds no decoder surfaces. */
        h->dec->thread_count = 1;
        h->dec->extra_hw_frames = 0;
    }

    r = avcodec_open2(h->dec, codec, NULL);
    if (r < 0)
        return set_err(err, err_len, HWDEC_ERR_CODEC, "avcodec_open2", r);

    /* The timeline starts at the first frame of the stream, like the FFMS2
     * timecodes (normalized so frame 0 is at zero), the audio and the subtitle
     * times: a Matroska whose first frame is at 84 ms shows that frame at 0. */
    h->origin_us = h->st->start_time != AV_NOPTS_VALUE
                       ? av_rescale_q(h->st->start_time, h->st->time_base, AV_TIME_BASE_Q)
                       : 0;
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
    return hwdec_open_on(path_utf8, prefer_hw, 0, 0, out, err, err_len);
}

int hwdec_open_on(const char *path_utf8, int prefer_hw, int has_luid, int64_t luid,
                  hwdec_ctx **out, char *err, int err_len)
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
    h->has_luid = has_luid;
    h->luid = luid;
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
    if (prefer_hw && (r < 0 || (h->hw_dev && !h->hardware))) {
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
    return hwdec_seek_ex(h, target_us, 0, err, err_len);
}

int hwdec_seek_ex(hwdec_ctx *h, int64_t target_us, int from_keyframe, char *err, int err_len)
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
    av_frame_unref(h->scratch);
    h->peeked = 0;
    h->seeking = !from_keyframe;
    h->sparse_count = 0;
    h->from_kf = from_keyframe;
    h->kf_seen = 0;
    h->kf_pts_us = 0;
    h->target_us = target_us;
    return HWDEC_OK;
}

/* Decodes the next frame to deliver into h->scratch (its PTS in out_pts_us),
 * resolving a pending seek first. */
static int decode_next(hwdec_ctx *h, char *err, int err_len)
{
    int r;

    if (h->from_kf && !h->kf_seen) {
        /* Frames from the keyframe on. What comes before the keyframe frame in
         * presentation order (leading pictures of an open GOP) may reference
         * the previous GOP and is dropped. A stream that flags no keyframe is
         * delivered from the target on. */
        for (;;) {
            r = fetch(h, h->scratch, err, err_len);
            if (r != HWDEC_OK)
                return r;
            if ((h->scratch->flags & AV_FRAME_FLAG_KEY) || h->out_pts_us >= h->target_us) {
                h->kf_seen = 1;
                h->kf_pts_us = h->out_pts_us;
                return HWDEC_OK;
            }
            av_frame_unref(h->scratch);
        }
    }
    if (h->from_kf) {
        for (;;) {
            r = fetch(h, h->scratch, err, err_len);
            if (r != HWDEC_OK)
                return r;
            if (h->out_pts_us >= h->kf_pts_us)
                return HWDEC_OK;
            av_frame_unref(h->scratch);
        }
    }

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
    return HWDEC_OK;
}

/* Keep only decoder references until the caller decides whether the
 * requested timecodes use this frame. Use the next real PTS even on VFR
 * streams. An exact seek may already have placed it in pending. */
int hwdec_peek_span(hwdec_ctx *h, int64_t *pts, int64_t *next, int *last,
                    char *err, int err_len)
{
    int r;
    if (!h || !h->dec || !pts || !next || !last)
        return set_err(err, err_len, HWDEC_ERR_ARG, "invalid frame span", 0);
    if (!h->peeked) {
        r = decode_next(h, err, err_len);
        if (r != HWDEC_OK)
            return r;
        if (!h->has_pending) {
            /* decode_next has finished resolving any seek, so cand is free. */
            int64_t current = h->out_pts_us;
            av_frame_move_ref(h->cand, h->scratch);
            r = decode_next(h, err, err_len);
            if (r == HWDEC_OK) {
                av_frame_move_ref(h->pending, h->scratch);
                h->pending_pts_us = h->out_pts_us;
                h->has_pending = 1;
            } else if (r != HWDEC_EOF) {
                av_frame_unref(h->cand);
                return r;
            }
            av_frame_move_ref(h->scratch, h->cand);
            h->out_pts_us = current;
        }
        h->peeked = 1;
    }
    *pts = h->out_pts_us;
    *last = !h->has_pending;
    *next = h->has_pending ? h->pending_pts_us : 0;
    return HWDEC_OK;
}

void hwdec_discard_peeked(hwdec_ctx *h)
{
    if (h && h->peeked) {
        av_frame_unref(h->scratch);
        h->peeked = 0;
    }
}

/* Copies h->scratch to RAM (h->out) and describes it in fr. */
static int deliver_ram(hwdec_ctx *h, hwdec_frame *fr, char *err, int err_len)
{
    int r = to_cpu(h, h->scratch, err, err_len);
    if (r < 0)
        return r;
    fr->width = h->out->width;
    fr->height = h->out->height;
    fr->p010 = h->out->format == AV_PIX_FMT_P010LE;
    fr->linesize[0] = h->out->linesize[0];
    fr->linesize[1] = h->out->linesize[1];
    fr->rows[0] = h->out->height;
    fr->rows[1] = (h->out->height + 1) >> 1;
    return HWDEC_OK;
}

int hwdec_next_frame(hwdec_ctx *h, hwdec_frame *fr, char *err, int err_len)
{
    return hwdec_next_frame_to(h, -1, 0, fr, NULL, err, err_len);
}

int hwdec_next_frame_to(hwdec_ctx *h, int slot, int also_ram, hwdec_frame *fr,
                        hwdec_gpu_frame *gpu, char *err, int err_len)
{
    hwdec_gpu_frame unused;
    int r;
    int ram = 1;

    if (!h || !fr || !h->dec)
        return set_err(err, err_len, HWDEC_ERR_ARG, "contexto no abierto", 0);
    if (!gpu)
        gpu = &unused;
    memset(gpu, 0, sizeof *gpu);
    gpu->slot = -1;

    if (h->peeked) {
        h->peeked = 0;
    } else {
        r = decode_next(h, err, err_len);
        if (r != HWDEC_OK)
            return r;
    }

    memset(fr, 0, sizeof *fr);
    fr->pts_us = h->out_pts_us;
    fr->matrix = matrix_of(h->scratch);
    fr->full_range = h->scratch->color_range == AVCOL_RANGE_JPEG;
    fr->width = h->scratch->width;
    fr->height = h->scratch->height;

    if (slot >= 0 && slot < HWDEC_MAX_SLOTS && h->scratch->format == AV_PIX_FMT_D3D11 &&
        h->scratch->hw_frames_ctx) {
        r = copy_to_slot(h, h->scratch, slot, gpu, err, err_len);
        if (r == HWDEC_OK) {
            fr->p010 = h->slot_fmt == DXGI_FORMAT_P010;
            ram = also_ram;
        } else {
            /* The frame still reaches the caller, through RAM. */
            memset(gpu, 0, sizeof *gpu);
            gpu->slot = -1;
            gpu->gpu_failed = 1;
        }
    }
    if (ram) {
        r = deliver_ram(h, fr, err, err_len);
        if (r < 0) {
            av_frame_unref(h->scratch);
            return r;
        }
        gpu->in_ram = 1;
    } else if (h->out->buf[0]) {
        /* Frames now stay on the GPU: the RAM buffer of an earlier frame
         * (up to 25 MB at 4K) is not needed any more. */
        av_frame_unref(h->out);
    }
    av_frame_unref(h->scratch);
    return HWDEC_OK;
}

int hwdec_adapter_luid(const hwdec_ctx *h, int64_t *luid)
{
    const AVHWDeviceContext *dc;
    const AVD3D11VADeviceContext *dh;
    IDXGIDevice *dxgi = NULL;
    IDXGIAdapter *adapter = NULL;
    DXGI_ADAPTER_DESC desc;
    int ok = 0;

    if (!h || !luid || !h->hardware || !h->hw_dev)
        return 0;
    dc = (const AVHWDeviceContext *)h->hw_dev->data;
    dh = (const AVD3D11VADeviceContext *)dc->hwctx;
    if (!dh->device)
        return 0;
    if (SUCCEEDED(ID3D11Device_QueryInterface(dh->device, &IID_IDXGIDevice, (void **)&dxgi))) {
        if (SUCCEEDED(IDXGIDevice_GetAdapter(dxgi, &adapter))) {
            if (SUCCEEDED(IDXGIAdapter_GetDesc(adapter, &desc))) {
                *luid = ((int64_t)desc.AdapterLuid.HighPart << 32) |
                        (int64_t)desc.AdapterLuid.LowPart;
                ok = 1;
            }
            IDXGIAdapter_Release(adapter);
        }
        IDXGIDevice_Release(dxgi);
    }
    return ok;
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
