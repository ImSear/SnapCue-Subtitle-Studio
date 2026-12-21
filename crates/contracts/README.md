# snapcue-contracts

Common Rust types and interfaces for SnapCue documents, subtitle lines, video frames, media providers and background work. Time values are in microseconds. This crate has no dependency on the desktop, native media libraries or recognition models.

```rust
use snapcue_contracts::{Document, SubtitleLine, Time};
let mut doc = Document::default();
doc.lines.push(SubtitleLine { text: "Hola".into(), start: Time(0), end: Time(1_250_000), ..Default::default() });
assert_eq!(doc.lines[0].end.0, 1_250_000);
```

The API is experimental. Run `cargo test -p snapcue-contracts` to exercise the contracts.
