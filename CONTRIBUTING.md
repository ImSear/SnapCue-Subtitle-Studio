# Contributing to SnapCue: Subtitle Studio

Thank you for helping. This page explains how the project is organised and what a good change looks like.
Spanish speakers are welcome: issues and pull requests can be written in Spanish or English.

## Building

Requirements: Rust (edition 2024, stable) with the MSVC toolchain on Windows x64, PowerShell 5.1+ and, only to build
`whisper.dll`, [mingw64](https://www.mingw-w64.org/). The native components are not versioned; fetch them with the
scripts listed in the [README](README.md#build):

```powershell
scripts\fetch-ffms2.ps1          # FFMS2 5.0 (video and audio decoding)
scripts\fetch-libass-msys2.ps1   # libass and its dependencies
scripts\fetch-ppocrv5.ps1        # OCR models
scripts\fetch-ffmpeg.ps1         # optional: GPU playback (Direct3D 11 decoding)
cargo build --release -p searsub
```

On Windows, run `cargo` with the environment variable `NoDefaultCurrentDirectoryInExePath` **unset**; otherwise the
LuaJIT build of `mlua` fails.

## Layout

- `crates/searsub/src/` (including `gui/`, `theme`, `settings`, `shortcuts`, `ocr_panel`, `voice_panel`, `gallery`,
  `screen_picker`) and `crates/ui` hold the interface.
- `crates/contracts`, `media`, `render`, `storage`, `platform`, `automation`, `app`, `editor`, `hwdec`, `ai` and
  `crates/searsub/src/{core,ports_real,migrate}.rs` hold the engine, the services and the application core.
- Keep the two sides apart: interface code reaches into engine crates only through their public API, and a change that
  needs a new contract is made in the owning crate first.

## Conventions

- User-visible text is written in Spanish in the source, wrapped in `t!` / `tf!`, with its English entry in
  `crates/searsub/src/i18n/shards/` (see [`docs/i18n-guide.md`](docs/i18n-guide.md)). Comments and developer messages
  are in English.
- The `.ass` files the application writes are UTF-8 with a byte order mark and use English names.
- Do not compare the application with, or name, other subtitle editors in the interface, the documentation or the
  commit messages. Format names that the application reads (for example the legacy project section) and the
  Automation 4 API namespace stay as they are: they are file and script formats.
- Keep third-party licences intact (`THIRD-PARTY.md`, `LICENSES/`, `runtime/downloads/*/licenses`).

## Pull requests

1. Work on a branch and keep the change focused; one topic per pull request.
2. Say what you changed, why, and how you checked it with real inputs (a video, a script, a window). A change that
   only compiles is not finished.
3. Add the English entry for any new user-visible Spanish string.
4. Do not commit binaries, models or media files.

Security issues: please follow [`SECURITY.md`](SECURITY.md) instead of opening a public issue.

By contributing you agree that your contribution is licensed under the project's MIT licence (see `LICENSE`).
