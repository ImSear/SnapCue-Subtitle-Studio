# snapcue-editor

Rust subtitle document editing for ASS, SSA, SRT, WebVTT and SBV. This crate works without the desktop application or a video decoder. It uses `snapcue-contracts` for the shared document and timeline types. The API is experimental.

```rust
use snapcue_editor::{parse_ass, parse_srt, write_ass, write_srt};

let doc = parse_srt("1\n00:00:00,100 --> 00:00:01,500\nUno\nDos\n").unwrap();
let ass = write_ass(&doc, false);
let copy = parse_ass(&ass).unwrap();
assert_eq!(copy.lines[0].text, r"Uno\NDos");
let (srt, warnings) = write_srt(&copy);
assert!(srt.contains("Uno\nDos"));
```

Times are in microseconds internally. ASS serialization uses centiseconds and SRT uses milliseconds. SRT export flattens ASS formatting and returns warnings. Review the warnings before replacing a source file. Run `cargo test -p snapcue-editor` for round-trip, history and tag tests.

## Recovery and interchange

`recover_srt` and `recover_ass` return a new document and structured notices. The source line and destination row start at one. Unreadable events are preserved in comments. Check `ass_precision` before writing ASS. `styled_srt` preserves basic emphasis, underline, strike-through, primary colour, face and size, reports unsupported overrides and omits comments and drawing commands. ASS serialization rounds to the nearest centisecond and keeps short positive intervals visible. The document retains the original times. The plain `write_srt` function keeps its existing behavior.

Build the local command-line bridge with `cargo build --release -p snapcue-editor --bin snapcue-sub`. Run `snapcue-sub --recover --document episode.srt` to read a UTF-8 file as JSON, including dialogue. Use `snapcue-sub --recover --to ass --out-dir repaired episode.srt` to create a separate file. Conversion stops on reported losses unless `--allow-loss` is supplied. Existing files are never replaced. The status is 0 for clean inputs, 1 for notices or accepted losses, and 2 on any failure.
