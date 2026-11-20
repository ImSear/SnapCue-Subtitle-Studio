# SnapCue: Subtitle Studio — identity

![SnapCue](snapcue-banner.png)

**SnapCue** is the application name (formerly «SearSub AI»); **Subtitle Studio** is the descriptor.
In running text it is written «SnapCue» (one word, capital C); the full name is «SnapCue: Subtitle Studio».

## Idea

- **Snap** — captures the exact frame (the four corners of a viewfinder).
- **Cue** — the input signal of the subtitle (playhead and subtitle bars).
- **AI** — the four-pointed flash over the playhead: what it detects, recognizes and proposes.

## Mark

| Piece | File |
|---|---|
| Tile mark (vector) | `snapcue-mark.svg` |
| Mark PNG 1024/512/256/128/64/32 | `snapcue-mark-*.png` |
| Glyph only (no tile) | `snapcue-glyph-512.png` |
| Horizontal logotype, dark / light background | `snapcue-logo-dark.(svg\|png)` · `snapcue-logo-light.(svg\|png)` |
| Windows icon (16–256 px) | `snapcue.ico` |
| Presentation banner | `snapcue-banner.png` |
| Installer wizard | `installer/banner.bmp` · `installer/dialog.bmp` |

All of them are regenerated with `python scripts/brand/make_brand.py` (Pillow). The application draws the same
geometry with the egui painter (`crates/searsub/src/brand.rs`), so it scales without loss and animates.

## Color

| Name | Hex | Use |
|---|---|---|
| Cue Mint | `#3DDC97` | accent, «Cue», upper-left corner |
| Snap Blue | `#4EA1F5` | end of the gradient, lower-right corner |
| Ink | `#0B0E13` | presentation and mark background |
| Tile | `#0F161E` | icon tile |
| Mist | `#E7EBF2` | «Snap», bars and text on dark |
| Weak | `#9AA3B2` | «SUBTITLE STUDIO» and secondary texts |

The gradient always goes from Cue Mint to Snap Blue (diagonal in the mark, horizontal in «Cue»).

## Typography

The word «SnapCue»: Segoe UI Bold (`snapcue` family in `fonts.rs`; without it, the interface typography).
Descriptor: uppercase with wide tracking (≈0.3 em), medium weight, Weak color.

## Usage

- Free margin around the mark: at least the width of a viewfinder corner (≈15 % of the side).
- Minimum size: 16 px (the stroke thickens only in the icon to stay legible).
- On a light background use `snapcue-logo-light`; do not change the gradient colors or distort the mark.

## Animation

Everything lives in `brand.rs` and shares a single state, `Pose { build, time, busy }`:

| Moment | Animation |
|---|---|
| Presentation on opening (≈1.1 s, does not block the interface and is skipped with a click or key; Preferences ▸ «SnapCue intro animation on startup») | scan beam → the tile appears → the viewfinder corners slide in from outside → the playhead and bars grow → the flash enters with a bounce → «SnapCue» letter by letter → «SUBTITLE STUDIO» → fades into the application |
| Menu bar | small mark; the flash pulses when the pointer passes over it; a click opens «About» |
| About | the mark builds when opened and then «breathes» |
| Opening a video | the mark in working state: the flash spins, the corners pulse and the second bar «types» |

Command-line flags: `--splash` forces the presentation (also with `--screenshot`), `--no-splash` skips it.

## User data

The name changed but the data folders are kept so that settings, shortcuts, gallery and models are not lost:
`%APPDATA%\SearSubAI` and `%LOCALAPPDATA%\SearSubAI`. The executable is now `snapcue.exe`.
