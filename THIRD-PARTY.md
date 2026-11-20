# Third-party components and licenses

SnapCue: Subtitle Studio (formerly «SearSub AI») is a program that combines its own code with third-party native
components. The repository does not contain those binaries: the scripts in `scripts/` download them from their
official sources and verify them (the text of their licences is kept under `runtime/downloads/*/`). This file clarifies
license consistency:

- **Own source code** of this repository (`crates/`, `scripts/`, `docs/`
  and original files): **MIT**, see `LICENSE`. This is the value declared in
  `Cargo.toml` (`[workspace.package] license = "MIT"`).
- **Distributed package** (portable or MSI): it also contains third-party components under
  **their own licenses**. It is not correct to describe the package as "entirely MIT": in particular
  `ffms2.dll` is a **GPLv3** binary.

MIT is compatible with GPLv3. FFMS2 is used as an *independent module* loaded at
runtime with `libloading` (it is not linked or modified), so the distribution is treated as an
aggregate of separate works: the own source code keeps the MIT license and each third-party
component keeps its own.

## Components included in the distribution

| Component | Use | License | Text/attribution |
| --- | --- | --- | --- |
| FFMS2 5.0 (MSVC x64) | Video/audio decoding (`ffms2.dll`) | **GPLv3** (precompiled binary; the FFMS2 SOURCE is MIT, but the binary incorporates GPL FFmpeg) | `runtime/downloads/ffms2-5.0-msvc/COPYING.GPLv3` |
| FFmpeg 8.1 shared (BtbN LGPL build, x64) | GPU playback: D3D11VA decoding with libavcodec (`avcodec-62.dll`, `avformat-62.dll`, `avutil-60.dll`, `swscale-9.dll`, `swresample-6.dll`) | **LGPLv3** (build without GPL components; the DLLs are dynamically linked and can be replaced). Source code: https://ffmpeg.org and https://github.com/BtbN/FFmpeg-Builds | `licenses/ffmpeg-LICENSE.txt` |
| FFmpeg (inside the FFMS2 binary) | Decoders/demuxers | **GPLv3** | in `COPYING.GPLv3` |
| libass 0.17.5 + MSYS2 bundle | Subtitle rendering (`libass-9.dll` and dependencies) | libass **ISC**; dependencies **LGPL-2.1+ / MIT / zlib / BSD / ISC**; GCC runtime **GPLv3+ with GCC Runtime Library Exception** | `runtime/downloads/libass-0.17.5-ucrt64/licenses/` and `PROVENANCE.md` |
| whisper.cpp b5454 + ggml | Local voice transcription (`whisper.dll`) | **MIT** | `runtime/downloads/whisper-b5454-mingw/LICENSE-whisper.cpp.txt` |
| GGML Whisper models | Speech recognition (`ggml-*.bin`) | **MIT** (OpenAI Whisper weights) | `runtime/downloads/whisper-b5454-mingw/PROVENANCE-whisper.md` |
| sherpa-onnx 2.0.0 (`sherpa-onnx-c-api.dll`) | Speech recognizers Parakeet, SenseVoice, Moonshine and Qwen3-ASR; loaded at runtime | **Apache-2.0** | https://github.com/k2-fsa/sherpa-onnx |
| ONNX Runtime included with sherpa-onnx | Execution of the speech models | **MIT** | https://github.com/microsoft/onnxruntime |
| sherpa-onnx speech models | Downloaded from the app; not inside the package | Parakeet v3: CC-BY-4.0 / NVIDIA Open Model License (discrepancy); SenseVoice: FunASR Model License; Moonshine EN: MIT; other Moonshine languages: Moonshine Community License (non-commercial); Qwen3-ASR: Apache-2.0 (base model) | `docs/sherpa-models-report.md` |
| PP-OCRv5 models (PaddlePaddle) | OCR (`ppocrv5/*.onnx`) | **Apache-2.0** | `runtime/downloads/ppocrv5/README.md` |
| ONNX Runtime (`ort` crate) | Execution of the OCR models | **MIT** | metadata of the `ort` crate |
| MoonScript 0.7.0 (`moonscript.lua`) | MoonScript interpreter of Automation 4 | **MIT** | `crates/automation/assets/LICENSE-moonscript.txt` |
| LPeg | Pattern-matching library for LuaJIT | **MIT** | `crates/automation/assets/lpeg/LICENSE-lpeg.txt` |

The Rust dependencies (egui/eframe, wgpu, serde, image, rusqlite, cpal, reqwest,
windows, mlua, rfd, arboard, blake3, etc.) are distributed under their own
licenses, mostly **MIT and/or Apache-2.0**; the authoritative source is
`Cargo.lock` and the `license` field of each crate.

## Obligations when distributing

1. **Include the license texts.** The package copies `COPYING.GPLv3` from FFMS2
   and the libass licenses to `licenses/`, together with this `THIRD-PARTY.md` and the
   project's own `LICENSE` (MIT) (`scripts/make-portable.ps1`).
2. **Offer the corresponding source code of the GPLv3 components.** When redistributing
   `ffms2.dll` (GPLv3) it must be possible to provide its source code:
   - FFMS2: <https://github.com/FFMS/ffms2/> (5.0)
   - FFmpeg: <https://ffmpeg.org/download.html> (the version used by the official FFMS2 5.0
     build)
   FFMS2 and FFmpeg are not modified; they are redistributed unchanged.
3. **Do not relicense** third-party components: their native licenses are kept intact.

WiX Toolset 3.14 (`runtime/downloads/wix-3.14`) is a **build** tool (MS-RL) and is
**not** part of the distributed package.
