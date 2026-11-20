/* Flat API of the C layer over libavcodec (D3D11VA). Rust calls it through FFI
  * from src/ffi.rs; the structs here and there must keep the same order. */
#ifndef SNAPCUE_HWDEC_H
#define SNAPCUE_HWDEC_H

#include <stdint.h>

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

int hwdec_open(const char *path_utf8, int prefer_hw, hwdec_ctx **out,
               char *err, int err_len);
void hwdec_close(hwdec_ctx *h);
void hwdec_get_info(const hwdec_ctx *h, hwdec_info *info);
int hwdec_seek(hwdec_ctx *h, int64_t target_us, char *err, int err_len);
int hwdec_next_frame(hwdec_ctx *h, hwdec_frame *frame, char *err, int err_len);
const uint8_t *hwdec_plane(const hwdec_ctx *h, int plane);
int hwdec_yuv_to_rgba(int width, int height, int p010, int matrix,
                      int full_range, const uint8_t *y, int y_stride,
                      const uint8_t *uv, int uv_stride, uint8_t *rgba,
                      int rgba_stride, char *err, int err_len);

#ifdef __cplusplus
}
#endif

#endif
