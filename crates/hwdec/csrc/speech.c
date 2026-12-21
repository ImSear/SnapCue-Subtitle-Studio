/* Band-limited mono input for speech engines, independent of video decoding. */
#include <libswresample/swresample.h>
#include <libavutil/channel_layout.h>
#include <stdint.h>

/* The arithmetic mean of input channels is deliberate. Speech models were
 * tuned for the existing mix, not the surround matrices of a media player. */
int sc_speech_16k(const float *input, int64_t frames, int channels, int rate,
                  float *out, int64_t count)
{
    SwrContext *swr = NULL;
    AVChannelLayout mono = AV_CHANNEL_LAYOUT_MONO;
    float mix[4096];
    int result = -1;
    int64_t produced = 0;
    if (!input || !out || frames <= 0 || count <= 0 || channels < 1 ||
        channels > 64 || rate <= 16000 || rate > 384000) return -1;
    if (swr_alloc_set_opts2(&swr, &mono, AV_SAMPLE_FMT_FLT, 16000, &mono,
            AV_SAMPLE_FMT_FLT, rate, 0, NULL) < 0 || swr_init(swr) < 0) goto done;
    while (frames > 0) {
        int chunk = (int)FFMIN(frames, 4096);
        for (int n = 0; n < chunk; ++n) {
            float sum = 0;
            for (int c = 0; c < channels; ++c) sum += *input++;
            mix[n] = sum / channels;
        }
        const uint8_t *src = (const uint8_t *)mix;
        uint8_t *dst = (uint8_t *)(out + produced);
        int n = swr_convert(swr, &dst, (int)FFMIN(count-produced, 4096), &src, chunk);
        if (n < 0) goto done;
        produced += n;
        frames -= chunk;
    }
    while (produced < count) {
        uint8_t *dst = (uint8_t *)(out + produced);
        int n = swr_convert(swr, &dst, (int)FFMIN(count-produced,4096), NULL, 0);
        if (n <= 0) goto done;
        produced += n;
    }
    result = 0;
done:
    swr_free(&swr);
    return result;
}
