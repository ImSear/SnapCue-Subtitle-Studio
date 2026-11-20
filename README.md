[Español](README.es.md) · English

# SnapCue: Subtitle Studio

**ASS/SSA** subtitle editor for Windows x64 with local OCR, local speech transcription and Lua automation
(Automation 4), **without Python at runtime**. Written in Rust (egui/wgpu); subtitles are rendered with libass.

> Formerly «SearSub AI». The brand is described in [`docs/brand/BRAND.md`](docs/brand/BRAND.md); the executable is
> `snapcue.exe`. The Rust crates keep their internal `searsub-*` names.

## Features

- **OCR**: PP-OCRv5 (ONNX Runtime in Rust) and Google Lens, selectable.
- **Voice**: local transcription with `whisper.cpp` (models `tiny`/`base`/`small`…) and sherpa-onnx engines
  (Parakeet TDT v3, Qwen3-ASR 0.6B, Moonshine, SenseVoice), plus **VAD** (Silero or energy-based).
- **Automation**: LuaJIT host of **Automation 4** (macros, filters, forms, MoonScript) with the full ASS model in `subs`.
- **Video and audio**: FFMS2 for frame-accurate indexing, a Direct3D 11 hardware decoder for 4K playback, WASAPI audio.
- **Cloud** (optional): Gemini and DeepL with your own keys.
- **Styles**: global library, copying between scripts, saved resolution and resampling of the script and its styles.
- **Visual tools on the video**: position, movement, rotation, scale, rectangular and vector clipping, fade.
- **36 animations** (titles, text, karaoke presets, movement) with live preview.
- **Timing**: shift/scale, two-point sync and difference between scripts.
- **Several documents in tabs**, several audio tracks, embedded subtitles (MKV and MP4) to choose and edit.
- **Interface** in Spanish and English (Preferences ▸ Language).

## Build

Requirements: Rust (edition 2024, stable) with the MSVC toolchain, PowerShell 5.1+ and, only to build `whisper.dll`,
[mingw64](https://www.mingw-w64.org/).

```powershell
cargo build --release -p searsub
```

The native components are **not** part of the repository. Fetch or build them with the scripts (each one verifies what it
downloads):

| Artifact | Script |
| --- | --- |
| `ffms2.dll` (FFMS2 5.0) | `scripts\fetch-ffms2.ps1` |
| libass bundle + dependencies | `scripts\fetch-libass-msys2.ps1` |
| PP-OCRv5 models | `scripts\fetch-ppocrv5.ps1` |
| FFmpeg shared (LGPL) for GPU playback — optional | `scripts\fetch-ffmpeg.ps1`, then `SNAPCUE_FFMPEG_DIR=runtime\downloads\ffmpeg-8.1-lgpl-shared` |
| `whisper.dll` (whisper.cpp) | `scripts\build-whisper-mingw.ps1` |
| Whisper models and Silero VAD | `scripts\fetch-whisper-model.ps1 [-Model base\|small] [-Vad]` |
| sherpa-onnx engines and models | `scripts\fetch-sherpa.ps1` |
| WiX 3.14 (installer only) | `scripts\fetch-wix3.ps1` |

Without FFmpeg the application still builds and plays through FFMS2 only.

## Run

```powershell
target\release\snapcue.exe                 # new document
target\release\snapcue.exe video.mkv subs.ass
```

Set `SNAPCUE_TRACE=1` to print timings (opening a video, slow frames, tab switches, playback frame rate) to the
console.

## Performance

Measured numbers, the method and the machine they come from are in [`docs/performance.md`](docs/performance.md).

## Keyboard shortcuts

The full list is in Help ▸ Keyboard shortcuts and every binding can be changed there. Right Alt runs the same shortcuts
as left Alt; in a text field, right Alt still types the character.

## Structure

```
crates/
  contracts/   shared types and traits (Time, Document, ASS submodel, …)
  editor/      ASS document model, undo, styles, parser/writer
  media/       FFMS2 (video/audio), analysis, frame cache, mapped PCM
  hwdec/       libavcodec + Direct3D 11 video decoder (optional, LGPL FFmpeg)
  render/      libass + font provider
  storage/     atomic ASS project, SQLite disk cache
  platform/    paths, monitor/DPI, GDI capture, credentials, WASAPI audio
  automation/  Automation 4 / LuaJIT host (macros, filters, forms, MoonScript)
  ai/          PP-OCRv5, Google Lens, cloud (Gemini/DeepL), whisper.cpp, sherpa-onnx, VAD
  app/         services and job queue (automation, OCR, voice)
  ui/          port-based view (independent of egui)
  searsub/     eframe/egui executable and panels
scripts/       artifact download/build and packaging
runtime/       native artifacts (fetched, not versioned) and their licence texts
docs/          brand assets, i18n guide, model licence report
```

## Packaging

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1                    # dist\SnapCue-portable
powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1 -Version X.Y.Z    # MSI (WiX 3.14)
```

The package includes `README.txt`, `licenses/`, `LICENSE` and `THIRD-PARTY.md`.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). Security issues: [`SECURITY.md`](SECURITY.md).

## Licences

- **Source code** (crates, scripts, docs): **MIT** — [`LICENSE`](LICENSE).
- **Distributed binary**: **GPLv3**, because the package includes `ffms2.dll` (FFMS2 5.0, which incorporates GPLv3
  components). See [`THIRD-PARTY.md`](THIRD-PARTY.md) and [`LICENSES/GPL-3.0-or-later.txt`](LICENSES/GPL-3.0-or-later.txt).
- The native licences (libass/ISC, whisper.cpp/MIT, PP-OCRv5/Apache-2.0, MoonScript and LPeg/MIT…) are kept and shipped in
  the `licenses/` folder of the package.
