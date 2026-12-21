[Español](README.es.md) · English

# SnapCue Subtitle Studio

Edit ASS, SSA and SRT subtitles on Windows. Time dialogue against the waveform, position signs over video and review reading speed before export.

**[Download SnapCue 1.0.0 for Windows x64 · MSI · 195 MiB](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/download/v1.0.0/SnapCue-1.0.0-x64.msi)** &nbsp; · &nbsp; [SHA-256](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/download/v1.0.0/SnapCue-1.0.0-x64.msi.sha256) &nbsp; · &nbsp; [Release notes](https://github.com/ImSear/SnapCue-Subtitle-Studio/releases/tag/v1.0.0)

![SnapCue editing workspace with video preview, frame thumbnails and audio waveform](docs/screenshots/editing.png)

## Get started

1. Open the MSI and follow the installer. This build is unsigned. Windows may display an unknown publisher warning.
2. Open a video and subtitle file. Press **F5** for subtitling, **F6** for timing, **F7** for review or **F8** for editing.
3. Select a line to edit its text and timing. Press **Alt+Page Down** to jump to the next quality warning.

The installer includes PP-OCRv5 and Whisper tiny for offline use without Python. Choosing Google Lens sends the selected image to an external service. Gemini and DeepL are optional and require your own keys.

## Screenshots

| Subtitling and line inspector | Positioning a title |
|---|---|
| [![Subtitling with audio waveform](docs/screenshots/subtitling.png)](docs/screenshots/subtitling.png) | [![Positioning a title over the video](docs/screenshots/position.png)](docs/screenshots/position.png) |
| **Subtitle styles** | **Text recognition** |
| [![Document styles](docs/screenshots/styles.png)](docs/screenshots/styles.png) | [![Local and online OCR options](docs/screenshots/ocr.png)](docs/screenshots/ocr.png) |

These screenshots use the *Horizonte* demo project. Switch between English and Spanish in Preferences.

## Changes in 1.0.0

- Frame Engine reuses validated timelines and reduces reverse decoding work on supported H.264 sources.
- **File → Recover a subtitle copy…** opens SRT, ASS and SSA files in a separate tab and preserves unreadable events as comments.
- Quality checks support reading presets, shot change lists, glossary spelling, positioning and karaoke.
- Use [snapcue-sub](crates/editor/README.md) for local recovery and conversion and [snapcue-qc](crates/qc/README.md) for read-only checks.
- SRT and ASS conversion preserves supported font colors, sizes and faces. ASS timing rounds to the nearest centisecond and keeps positive durations from rounding to zero.

## Build

Requirements: Rust (edition 2024) with the MSVC toolchain, PowerShell and, for the native
parts, [mingw64] (only to build `whisper.dll`).

```powershell
Remove-Item Env:NoDefaultCurrentDirectoryInExePath -ErrorAction SilentlyContinue
cargo build --locked --release --workspace --bins
```

Native artifacts (not versioned; downloaded/built with the scripts):

| Artifact | Script |
| --- | --- |
| PP-OCRv5 models | `scripts\fetch-ppocrv5.ps1` |
| `whisper.dll` (whisper.cpp) | `scripts\build-whisper-mingw.ps1` |
| Whisper models and Silero VAD | `scripts\fetch-whisper-model.ps1 [-Model base\|small] [-Vad]` |
| libass bundle + dependencies | `scripts\fetch-libass-msys2.ps1` |
| FFMS2 5.0 | `scripts/fetch-ffms2.ps1` |
| FFmpeg 8.1 | `scripts/fetch-ffmpeg.ps1` |
| WiX 3.14 (installer only) | `scripts\fetch-wix3.ps1` |

## Run

```powershell
target\release\snapcue.exe                 # new document
target\release\snapcue.exe video.mkv subs.ass
```

Self-tests without a window:

```powershell
target\release\snapcue.exe --cloud-selftest
target\release\snapcue.exe --lens-selftest
target\release\snapcue.exe --voice-selftest [audio.wav]
target\release\snapcue.exe --import-ocr-snap [path]
```

## Editing mode and timeline

| Action | How |
|---|---|
| Editing mode (enlarged dialogue track over the waveform) | Mode bar ▸ Editing, or `--workspace montaje` |
| Scroll through time | Mouse wheel or two-finger trackpad scroll (ruler, track and waveform) |
| Time zoom | Ctrl + wheel, pinch, or the − / + / «View all» buttons of the floating bar |
| Waveform amplitude zoom | Alt + wheel, or the amplitude buttons of the floating bar |
| Dialogue track height | Drag the divider below the track, or ▲ ▼ and the toggle button |
| Select a span | Drag over the waveform; dragging inside moves it, the edges adjust it, double-click removes it |
| Zoom to the selection | Floating bar button (uses the active line if there is no selection) |
| Enlarged video | Ctrl + wheel or pinch = zoom; wheel or two fingers = pan the image |

## Keyboard shortcuts

The full list is in Help ▸ Keyboard shortcuts, and every binding can be changed there. Right Alt runs the same shortcuts as left Alt. In a text field, right Alt still types the character.

| Action | Shortcut |
|---|---|
| Large step back / forward | Alt+← / Alt+→, also Ctrl+Shift+← / Ctrl+Shift+→ |
| Previous / next search match | Shift+F3 / F3 |
| OCR the current frame | Ctrl+Shift+R |
| OCR a screen region | Ctrl+Shift+G |
| Save / copy the current frame | Ctrl+Shift+E / Ctrl+Shift+C |
| Toggle comment on the selection | Ctrl+Shift+K |
| Previous / next quality warning | Alt+Page Up / Alt+Page Down |
| Copy the playhead time | Ctrl+Shift+U |
| Workspaces: subtitling, timing, review, editing | F5, F6, F7, F8 |

## Structure

```
crates/
  contracts/   shared types and traits (Time, Document, ASS submodel, …)
  editor/      ASS document model, undo, styles, parser/writer
  media/       ffms2 (video/audio), analysis, frame cache, mapped PCM
  render/      libass + font provider + wgpu
  storage/     atomic ASS project, SQLite disk cache, SearOCR import
  platform/    paths, monitor/DPI, GDI capture, credentials, WASAPI audio
  automation/  Automation 4/LuaJIT host (macros, filters, forms, MoonScript)
  ai/          PP-OCRv5, Google Lens, cloud (Gemini/DeepL), whisper.cpp + VAD
  app/         services/job queue (automation, OCR, voice)
  ui/          port-based view (independent of egui)
  snapcue/     eframe/egui executable and panels
scripts/       artifact download/build and packaging
runtime/       native development artifacts (ignored by git)
docs/          branding, screenshots and examples
```

## Packaging

```powershell
powershell -ExecutionPolicy Bypass -File scripts\make-portable.ps1 -IncludeQc   # dist\SnapCue-portable
powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1 -SkipPortable  # MSI (WiX 3.14)
```

The package includes `README.txt`, `licenses/`, `LICENSE` and `THIRD-PARTY.md`.

## Tests

```powershell
cargo test --locked --workspace
```

## Licenses

- **Source code** (crates): **MIT** (`LICENSE`).
- **Distributed binary**: **GPLv3**, because the package includes `ffms2.dll`
  (FFMS2 5.0, which incorporates GPLv3 components). See `THIRD-PARTY.md` and
  `LICENSES/GPL-3.0-or-later.txt`.
- The native licenses (libass/ISC, whisper.cpp/MIT, PP-OCRv5/Apache-2.0,
  MoonScript and LPeg/MIT…) are kept and shipped in the `licenses/` folder of the package.

[mingw64]: https://www.mingw-w64.org/
