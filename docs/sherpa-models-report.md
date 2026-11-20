# sherpa-onnx: artifact and model report (real investigation)

Date: 2026-10-26. Sources: GitHub API (`k2-fsa/sherpa-onnx`), archives
downloaded and verified on this machine, `c-api.h` from version 2.0.0, and real
runs with the CLI `sherpa-onnx-offline.exe`. Anything not verified is marked as
not confirmed.

## 1. Libraries for Windows x64

Latest version at the time of the investigation: **v2.0.0** (published
2026-10-23). Base URL:
<https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.0>.

Official assets for Windows x64 (all with a SHA-256 published by GitHub):

| Asset | Size | SHA-256 | Status |
|---|---:|---|---|
| `sherpa-onnx-v2.0.0-win-x64-shared-MT-Release.tar.bz2` | 26.570.586 | `a66a89c6f3401f3f26a6f53d39ea632900884cbd6a116155e2a85f434b6a7bda` | **Selected**: static CRT (MT), no dependency on the VC++ redistributable |
| `sherpa-onnx-v2.0.0-win-x64-shared-MD-Release.tar.bz2` | 21.842.012 | `509a008a1703ae04f71b1c3902d92835ab57ceb3f6142ae7857c225e9a4315af` | Alternative with dynamic CRT (MD) |
| `sherpa-onnx-v2.0.0-win-x64-shared-MT-Release-no-tts.tar.bz2` | 25.466.572 | `1541b4d89eae11829ebbe2167c6ad2cf790e09fcd8bd844112bdc6a98eefd619` | No TTS; not needed for ASR |
| `sherpa-onnx-v2.0.0-cuda-12.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2` | 597.164.474 | `3f26bc3ab384cb62e001fcd4eeadb7ab93fb61c8443593cbe1cd831034557efd` | NVIDIA GPU with CUDA 12.x + cuDNN 9 (not tested here: there is no NVIDIA hardware) |
| `sherpa-onnx-v2.0.0-cuda-13.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2` | 480.352.316 | `9ebf79f814d3c26df501647042cc08383121b473d3a43d22a17c4f35d524b128` | NVIDIA GPU with CUDA 13.x + cuDNN 9 (not tested) |

Contents of the selected MT package:

```
sherpa-onnx-v2.0.0-win-x64-shared-MT-Release/
  bin/onnxruntime.dll
  bin/onnxruntime_providers_shared.dll
  bin/sherpa-onnx-offline.exe   (and other utilities)
  include/sherpa-onnx/c-api/c-api.h
  include/sherpa-onnx/c-api/cxx-api.h
  lib/onnxruntime.dll
  lib/onnxruntime_providers_shared.dll
  lib/sherpa-onnx-c-api.dll     <- the one the application loads
  lib/sherpa-onnx-cxx-api.dll
  lib/*.lib
```

**DirectML**: there is no official asset with DirectML in v2.0.0. The CLI only
advertises `cpu`, `cuda` and `coreml` as providers; the official Windows runtime
uses CPU or CUDA. The `directml` option is kept in the code in case a build with
`onnxruntime_providers_dml.dll` is published in the future, but today it is not
available and is not advertised as functional. **Not confirmed**: a custom build
with DirectML.

The app loads `sherpa-onnx-c-api.dll` with `libloading` (never a build-time
link) and resolves `onnxruntime.dll` from the same directory, the same way as
whisper.cpp. If the DLLs are missing, the engine returns "not available" and the
app still starts.

## 2. Models from the `asr-models` release

Release: <https://github.com/k2-fsa/sherpa-onnx/releases/tag/asr-models>.
All files are `.tar.bz2` with a root folder that is removed on extraction. The
file SHA-256 values were computed locally after extraction.

### 2.1 Parakeet TDT 0.6B v3 int8 (Spanish supported)

- Asset: `sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2`
- URL: <https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2>
- File size: 487.170.055 bytes.
- File SHA-256: `5793d0fd397c5778d2cf2126994d58e9d56b1be7c04d13c7a15bb1b4eafb16bf`.
- Destination folder: `parakeet-tdt-0.6b-v3`.
- Files:

| File | Bytes | SHA-256 |
|---|---:|---|
| `encoder.int8.onnx` | 652.184.281 | `acfc2b4456377e15d04f0243af540b7fe7c992f8d898d751cf134c3a55fd2247` |
| `decoder.int8.onnx` | 11.845.275 | `179e50c43d1a9de79c8a24149a2f9bac6eb5981823f2a2ed88d655b24248db4e` |
| `joiner.int8.onnx` | 6.355.277 | `3164c13fc2821009440d20fcb5fdc78bff28b4db2f8d0f0b329101719c0948b3` |
| `tokens.txt` | 93.939 | `d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d` |

- C configuration: `transducer.encoder/decoder/joiner`, `tokens`,
  `model_type = "nemo_transducer"`, `decoding_method = "greedy_search"`.
- Languages: 25 European languages, including `es` (NVIDIA model card). Spanish
  verified with `test_wavs/es.wav`.
- License: the Hugging Face card says CC-BY-4.0; build.nvidia.com refers to the
  NVIDIA Open Model License. **Unresolved discrepancy.**
- Includes `test_wavs/{de,en,es,fr}.wav`.

### 2.2 SenseVoice Small int8 (no Spanish)

- Asset: `sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2`
  (there is an equivalent 2024-07-17 version; the 2025-09-09 one is chosen).
- URL: <https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2>
- Size: 165.783.878 bytes.
- SHA-256: `7305f7905bfcf77fa0b39388a313f3da35c68d971661a65475b56fb2162c8e63`.
- Destination folder: `sensevoice-small`.
- Files:

| File | Bytes | SHA-256 |
|---|---:|---|
| `model.int8.onnx` | 237.115.547 | `12ca1a2ae7ecf3e0019ef2822307ee0b5cadc9196569e379b4c4026f8205276d` |
| `tokens.txt` | 315.894 | `f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc` |

- Official languages: `zh`, `en`, `ja`, `ko`, `yue`. **Spanish is not
  included.** Real test with `parakeet-v3/test_wavs/es.wav`: empty transcription.
- License: FunASR Model License (non-standard; review `MODEL_LICENSE` before
  redistributing). **Not confirmed** whether it allows commercial redistribution.

### 2.3 Moonshine (English and new multilingual variants)

The release includes new multilingual variants (2026-02-27) that were not in the
previous report: `es`, `ja`, `ko`, `zh`, `vi`, `uk`, `ar`. They are Moonshine v2
models in `.ort` format (optimized ORT), not `.onnx`.

Bundled models:

| Model | Asset | Bytes | File SHA-256 | Folder | Spanish | License |
|---|---|---:|---|---|---|---|
| Moonshine Base EN | `sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2` | 111.266.225 | `43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891` | `moonshine-base` | No | MIT |
| Moonshine Tiny EN | `sherpa-onnx-moonshine-tiny-en-quantized-2026-02-27.tar.bz2` | 29.858.559 | `9ec31b342d8fa3240c3b81b8f82e1cf7e3ac467c93ca5a999b741d5887164f8d` | `moonshine-tiny` | No | MIT |
| Moonshine Base ES | `sherpa-onnx-moonshine-base-es-quantized-2026-02-27.tar.bz2` | 50.846.902 | `850c3dcc5dfccc8b1feb10bb221b11d6039b6f5c626241729f46863771016383` | `moonshine-base-es` | **Yes** | Moonshine Community License (non-commercial) |

URLs (same base):
`https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/<asset>`.

Common files: `encoder_model.ort`, `decoder_model_merged.ort`, `tokens.txt`,
`LICENSE` and `test_wavs/0.wav`. Hashes per file:

| File | Base EN | Tiny EN | Base ES |
|---|---|---|---|
| `encoder_model.ort` | 31.326.816 / `7c66495948d0d08ec1af454cd4b5514862ae6511e94712a60e6d83eaec8dc8cf` | 13.281.600 / `94e90a4654fc45cdfedb77c4c08e1739f48862998e58fada384b25118134f221` | 20.964.320 / `331aafa2fc7f7e55ba28376eef08eaf919ae105bb719cd64ba6875505dca72b3` |
| `decoder_model_merged.ort` | 109.424.400 / `d9d7b333af34bc552580576ddcf248a1c6c839e0d3b43b09afb9376ed009899d` | 30.412.256 / `cf524c4862d36e9e5ab032eddc73637efd822d70e868ac575cf1a46e1e4708a0` | 43.612.200 / `8e6513ad66a3a71ca86824746a09051eeb60468940eaf8201ce758e8919e2b5d` |
| `tokens.txt` | 549.350 / `2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049` | 549.350 / `2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049` | 532.090 / `c6e35883ba038f70ceea8b4a21cf79742adbda7e6730cbff27460857e0667a02` |

- C configuration: `moonshine.encoder` and `moonshine.merged_decoder`; the rest
  empty. `tokens` separate.
- English verified with `test_wavs/0.wav`; Spanish verified with the `0.wav` of
  the ES model (correct transcription except for one repeated word).
- **License**: the package's `LICENSE` says the English models are MIT and the
  models for other languages are the **non-commercial** Moonshine Community
  License. The Spanish model is therefore not suitable for commercial
  distribution without reviewing the license.
- The name "quantized" does not imply int8: the Spanish model is slow on CPU
  (see speed) and no int8 variant is published.

### 2.4 Qwen3-ASR (only 0.6B in sherpa-onnx)

- Asset: `sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25.tar.bz2`
- URL: <https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25.tar.bz2>
- Size: 878.702.423 bytes.
- SHA-256: `393f8a14e2f5fb96746aaab342997a40641001fbd5bf9592a080a8329178ee96`.
- Destination folder: `qwen3-asr-0.6b`.
- Files:

| File | Bytes | SHA-256 |
|---|---:|---|
| `conv_frontend.onnx` | 44.148.281 | `d22dc4423e0940e49884e903d2ea2f7e5567c14fc1aed97e4e26d6b8f208ef9e` |
| `encoder.int8.onnx` | 182.491.662 | `60748d3e6744a57c9c91e1b17424a6c2990567e8adceb0783940c03ed98fa9d9` |
| `decoder.int8.onnx` | 755.914.231 | `4f6885be5959ae26af3089d38ee7972c5fafbeeb1cf8d5e76eab6d8b61ca5771` |
| `tokenizer/vocab.json` | 2.776.833 | `ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910` |
| `tokenizer/merges.txt` | 1.671.853 | `8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5` |
| `tokenizer/tokenizer_config.json` | 12.487 | `4942d005604266809309cabc9f4e9cb89ce855d59b14681fdc0e1cc62ea26c4c` |

- C configuration: `qwen3_asr.conv_frontend/encoder/decoder/tokenizer`;
  `max_total_len = 512`, `max_new_tokens = 128`, `temperature = 1e-6`,
  `top_p = 0.8`, `seed = 42`. It does not use `tokens.txt`.
- Languages: 30, including `es`. Verified with `test_wavs/es1.wav` ("This
  garment is roomy, I recommend choosing a size smaller than usual").
- **Qwen3-ASR 1.7B is not in sherpa-onnx** (only the 0.6B was published). The
  1.7B model in the catalog still has no engine.
- License: the base Qwen model is Apache-2.0; the ONNX conversion by
  `zengshuishui`/`Wasser1462` does not declare its own license in the package.
  **Not confirmed**.

## 3. Measured speed (CPU, Intel Core Ultra 7 256V, 8 cores, no GPU)

Two measurements: the official CLI (`Elapsed seconds` = decoding only) and the
Rust engine of this branch (model loading separate; the measurement includes
feature extraction and decoding, with one warm-up call). RTF = processing seconds
/ audio seconds; "x real time" = 1/RTF. Variation between runs is high (±30 %)
due to CPU frequency and load.

**Rust engine (`crates/ai/src/sherpa`) on CPU:**

| Model | Audio | Threads | Processing | x real time | Model load |
|---|---:|---:|---:|---:|---:|
| Parakeet TDT v3 | 5,33 s | 4 | 0,48–0,79 s | 6,8–11,2× | ~4 s |
| SenseVoice Small | 7,15 s | 4 | 0,15–0,47 s | 15–48× | ~2,5 s |
| Moonshine Base EN | 3,85 s | 2 | 0,10–0,29 s | 13–37× | <1 s |
| Moonshine Tiny EN | 3,85 s | 2 | 0,06–0,17 s | 23–63× | <1 s |
| Moonshine Base ES | 5,33 s | 2 | 1,29–1,30 s | 4,1× | <1 s |
| Qwen3-ASR 0.6B | 5,15 s | 4 | 1,13–1,69 s | 3,0–4,5× | ~8,5 s |

**Official CLI (reference, decoding only):**

| Model | Audio | Threads | Decoding | x real time |
|---|---:|---:|---:|---:|
| Parakeet TDT v3 | 5,33 s | 1 / 4 / 8 | 0,912 / 1,119 / 2,096 s | 5,8 / 4,8 / 2,5× |
| SenseVoice Small | 7,15 s | 4 / 8 | 0,461 / 0,716 s | 15,5 / 10,0× |
| Moonshine Base EN | 3,85 s | 1 / 8 | 0,309 / 0,588 s | 12,5 / 6,5× |
| Moonshine Tiny EN | 3,85 s | 2 / 8 | 0,175 / 0,376 s | 21,9 / 10,2× |
| Moonshine Base ES | 5,33 s | 1 / 4 | 4,062 / 4,048 s | 1,3 / 1,3× |
| Qwen3-ASR 0.6B | 5,15 s | 4 | 1,137 s | 4,5× |

Conclusions: SenseVoice, Moonshine EN and Parakeet are the fastest on CPU;
Moonshine ES is the slowest (4,1×, enough for the Fast mode but with little
margin). Cancellation in the Rust engine was handled in **247 ms** (32 s of audio
with Parakeet) and returns `Error::Cancelled`. On an RTX 5070 with the CUDA build
more speed is expected, especially for Qwen3-ASR and Parakeet, but this **could
not be tested** (there is no NVIDIA GPU on this machine).

## 4. Test audio

- No Spanish voice is installed on Windows (only `Microsoft David` and
  `Microsoft Zira`, en-US). Therefore Spanish could not be generated with
  `System.Speech`.
- Real Spanish verified with the official WAV files from the packages:
  `parakeet-tdt-0.6b-v3/test_wavs/es.wav`,
  `moonshine-base-es/test_wavs/0.wav` and
  `qwen3-asr-0.6b/test_wavs/es1.wav` (known transcriptions in
  `test_wavs/transcript.txt` for Qwen).
- English generated with SAPI (`Microsoft Zira`) and with the official WAV files
  (`sensevoice-small/test_wavs/en.wav`, `moonshine-*/test_wavs/0.wav`).

## 5. Pending / not confirmed

1. Speed and quality with CUDA/DirectML (no NVIDIA hardware here).
2. Exact license of SenseVoice (FunASR Model License) and of the ONNX conversion
   of Qwen3-ASR.
3. Confirm the license of Parakeet v3 (CC-BY-4.0 vs NVIDIA Open Model License).
4. Moonshine Spanish base is non-commercial; decide whether to offer it in the app.
5. Qwen3-ASR 1.7B has no sherpa-onnx package; it is not integrated.
6. Measure on the end user's RTX 5070.
