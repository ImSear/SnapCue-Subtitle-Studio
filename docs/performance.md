# Performance

Measurements of SnapCue 0.8.2 (release build). They describe **one machine in one session**; use them as orders of
magnitude, not guarantees.

| | |
| --- | --- |
| Machine | Acer Aspire A14 (laptop) |
| CPU | Intel Core Ultra 7 256V, 8 cores / 8 threads |
| Memory | 15.7 GB |
| Graphics | Intel Arc 140V (integrated, 8 GB shared) — **no discrete GPU** |
| System | Windows 11 Home 10.0.26200 |
| Test media | 4K HEVC Main 10 MKV, 21 min, 30 fps, two AAC tracks (1.4 GB); 1080p-wide H.264 MP4, 25 fps, 19 min |

Memory figures are the *private working set* (what Task Manager's «Memory» column shows) unless stated otherwise. On an
integrated GPU, video surfaces live in system memory and are counted there; a discrete GPU keeps them in its own memory,
so expect lower numbers on such machines. **Nothing here was measured on an NVIDIA/AMD discrete GPU.**

## Application

| Measurement | Result |
| --- | --- |
| Window created | 50–87 ms (5 runs, median 67 ms) |
| First painted interface | 516–612 ms (4 runs) |
| Open a 4K HEVC video with its script: index from cache | 256–288 ms |
| Open a 4K HEVC video: hardware decoder ready | 166–237 ms (3 runs) |
| Playback of 30 fps 4K HEVC (frames actually shown) | 29.9 frames/s average over 7 samples of 2 s |
| Playback of 25 fps 1080p H.264 (frames actually shown) | 25.0 frames/s average over 6 samples of 2 s |
| Switch between two tabs with different 4K videos | 8–21 ms, median 17 ms (16 switches) |
| Memory: script only (230 lines, no video) | 235 MB (peak 260 MB) |
| Memory: 20,000-line script | ≈ 250–270 MB |
| Memory: 1080p H.264 video + script | 466 MB (peak 598 MB) |
| Memory: 4K HEVC video, two audio tracks + script | 1,728 MB (peak 2,255 MB); working set 3.3 GB because the decoded audio is memory-mapped |
| Memory: two 4K documents in tabs after 16 switches | 1,218 MB |

## Decoding

Decoder benchmark: 4K 10-bit HEVC, 60 fps, 360 frames,
including the copy to RAM, three passes.

| Decoder | Throughput | Process CPU per pass |
| --- | --- | --- |
| Direct3D 11 hardware | 68.4 frames/s | 4.2 s (0.8 core) |
| Software (libavcodec) | 85.7 frames/s | 11.0 s (2.6 cores) |

Hardware decoding is not faster in wall-clock time on this machine; it uses about a third of the CPU. Seeking to an
arbitrary frame averaged 144 ms (max 274 ms) with hardware and 167 ms (max 224 ms) in software.

Serving 4K 60 fps to the player for 5 s: hardware 59.8 frames/s (5 frames more than 25 ms late), software 60.0 frames/s
(none late).

FFMS2 path (frame by frame, used for exact seeking, mean / p95 in ms per `frame()`):

| Clip | Output | Total |
| --- | --- | --- |
| 1080p H.264 | 1920×1080 | 8.3 / 9.8 |
| 4K HEVC 10-bit | 3840×2160 | 34.9 / 42.4 |
| 4K HEVC 10-bit, 86 Mb/s noise | 3840×2160 | 30.4 / 31.8 |
| 4K HEVC 10-bit with a 1920 px preview | 1920×1080 | 16.7 / 17.1 |
| 4K HDR (PQ) 10-bit, tone-mapped on the CPU | 3840×2160 | 293 / 333 |

## Subtitle rendering (libass)

20 simultaneous lines, mean / p95 in ms per frame:

| Frame | Rendering | Copy of the RGBA frame |
| --- | --- | --- |
| 1920×1080 | 7.1 / 8.4 | 2.8 / 3.4 |
| 3840×2160 | 23.7 / 28.1 | 12.0 / 14.3 |
| 1080×1920 (vertical) | 8.6 / 10.1 | 2.8 / 3.7 |

With no active line the rendering cost is below 0.02 ms. In the player the subtitle layer is drawn on the GPU over the
video, and only the small box that contains the active lines is uploaded.

## OCR and voice

| Measurement | Result |
| --- | --- |
| PP-OCRv5: load the models | 177 ms |
| PP-OCRv5, 1920×1080 frame | 255 ms median (248–270) |
| PP-OCRv5, 3840×2160 frame | 1,089 ms median (1,065–1,163) |
| whisper.cpp `tiny` + Silero VAD, 60 s of speech | 15.4 s wall time, including the self-test set-up |

The OCR frames were synthetic (a bar pattern without real text), so real frames with text cost somewhat more in the
recognition stage.

## Reproducing

The decoding and rendering tables come from the maintainers' measurement harness, which is not part of this tree. To check
the application yourself, run it with `SNAPCUE_TRACE=1`: it prints the video-open stages, slow frames, tab-switch times
and, while playing, the frames per second actually shown every two seconds. Memory can be sampled with Task Manager or
`Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=<pid>"` (`WorkingSetPrivate`).
