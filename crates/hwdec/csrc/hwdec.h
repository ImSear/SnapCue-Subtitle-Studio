/* Flat API of the C layer over libavcodec (D3D11VA). Rust calls it through FFI
  * from src/ffi.rs; the structs here and there must keep the same order. */
#ifndef SNAPCUE_HWDEC_H
#define SNAPCUE_HWDEC_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct hwdec_ctx hwdec_ctx;

/* Return codes. Functions with err/err_len fill a message in err. */
#define HWDEC_OK 0
#define HWDEC_EOF 1
#define HWDEC_ERR_ARG -1
#define HWDEC_ERR_OPEN -2
#define HWDEC_ERR_CODEC -3
#define HWDEC_ERR_DECODE -4
#define HWDEC_ERR_SEEK -5
#define HWDEC_ERR_XFER -6
#define HWDEC_ERR_FMT -7
#define HWDEC_ERR_ALLOC -8

typedef struct hwdec_info {
    int32_t width;
    int32_t height;
    double fps;
    int64_t duration_us;
    int32_t hardware;
    int32_t rotation;
    char codec[32];
    char pix_fmt[32];
} hwdec_info;

/* Frame in RAM. The planes live in the context until the next
  * call to hwdec_next_frame; query them with hwdec_plane. */
typedef struct hwdec_frame {
    int64_t pts_us;
    int32_t width;
    int32_t height;
    int32_t p010;      /* 0 = NV12 (8 bits), 1 = P010 (10 bits in 16) */
    int32_t matrix;    /* 0 = BT.601, 1 = BT.709, 2 = BT.2020 */
    int32_t full_range;
    int32_t linesize[2];
    int32_t rows[2];
} hwdec_frame;

/* Where hwdec_next_frame_to left the frame. A hardware frame copied to a
 * shared slot stays on the GPU (on_gpu); otherwise, or when asked for a RAM
 * copy too, its planes are in RAM (in_ram, read them with hwdec_plane).
 * A slot is two shared textures: luma (R8 or R16, tex_width x tex_height) and
 * chroma (R8G8 or R16G16, half of each). `handle_y`/`handle_uv` are their NT
 * handles (owned by the context, valid until the slot is recreated or the
 * context closed); `generation` changes every time the slot is recreated. */
typedef struct hwdec_gpu_frame {
    int32_t on_gpu;
    int32_t in_ram;
    int32_t slot;
    int32_t generation;
    void *handle_y;
    void *handle_uv;
    int32_t tex_width;
    int32_t tex_height;
    /* The copy to the slot failed (message in err); the frame is in RAM. */
    int32_t gpu_failed;
    int32_t reserved;
} hwdec_gpu_frame;

/* Most shared slots a context can hold. */
#define HWDEC_MAX_SLOTS 32

int hwdec_open(const char *path_utf8, int prefer_hw, hwdec_ctx **out,
               char *err, int err_len);
/* Like hwdec_open, but with `has_luid` the D3D11 device is created on the
 * adapter whose LUID is `luid` (when it exists). */
int hwdec_open_on(const char *path_utf8, int prefer_hw, int has_luid,
                  int64_t luid, hwdec_ctx **out, char *err, int err_len);
/* Writes the LUID of the adapter that decodes and returns 1; returns 0 when
 * decoding in software. */
int hwdec_adapter_luid(const hwdec_ctx *h, int64_t *luid);
/* Next frame like hwdec_next_frame, but a hardware frame is copied on the GPU
 * into shared slot `slot` (0..HWDEC_MAX_SLOTS-1) instead of to RAM; `slot` < 0
 * delivers it to RAM. `also_ram` copies it to RAM as well. */
int hwdec_next_frame_to(hwdec_ctx *h, int slot, int also_ram,
                        hwdec_frame *frame, hwdec_gpu_frame *gpu,
                        char *err, int err_len);
void hwdec_close(hwdec_ctx *h);
/* Release one idle slot on the decoder thread. */
void hwdec_release_slot(hwdec_ctx *h, int slot);
void hwdec_get_info(const hwdec_ctx *h, hwdec_info *info);
int hwdec_seek(hwdec_ctx *h, int64_t target_us, char *err, int err_len);
/* Like hwdec_seek; with `from_keyframe` the following frames start at the
 * keyframe before the target instead of at the target. */
int hwdec_seek_ex(hwdec_ctx *h, int64_t target_us, int from_keyframe, char *err,
                  int err_len);
int hwdec_next_frame(hwdec_ctx *h, hwdec_frame *frame, char *err, int err_len);
/* Inspect presentation bounds before copying the picture into a shared
 * texture or downloading it. A normal next call consumes the inspected frame. */
int hwdec_sparse_targets(hwdec_ctx *h, const int64_t *pts, int count, int64_t through);

int hwdec_peek_span(hwdec_ctx *h, int64_t *pts, int64_t *next, int *last,
                    char *err, int err_len);
void hwdec_discard_peeked(hwdec_ctx *h);
const uint8_t *hwdec_plane(const hwdec_ctx *h, int plane);
int hwdec_yuv_to_rgba(int width, int height, int p010, int matrix,
                      int full_range, const uint8_t *y, int y_stride,
                      const uint8_t *uv, int uv_stride, uint8_t *rgba,
                      int rgba_stride, char *err, int err_len);

#ifdef __cplusplus
}
#endif

#endif
