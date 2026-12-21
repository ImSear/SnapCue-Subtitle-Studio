# snapcue-qc

Read-only subtitle diagnostics. Run in a terminal with `cargo run --offline -p snapcue-qc -- file.ass file.srt`. Supported inputs include ASS, SSA, SubRip, WebVTT and SBV. The output is JSON Lines. Exit 0 means clean, 1 means warnings and 2 means invalid input. The command never rewrites files. Reports omit subtitle text and replacement proposals. They can include file names and style names.

Optional arguments before the file list are `--min-gap-ms 80`, `--max-duration-ms 7000` and `--max-lines 2`. Gap and maximum duration checks are disabled by default. Two lines are allowed by default. The CLI uses the library defaults for reading speed and width. Desktop project settings, ignored warnings and the video end are only available in the editor.

```rust
use snapcue_qc::{review, Rules, reading::Checks};
let doc = snapcue_editor::parse_srt("1\n00:00:01,000 --> 00:00:01,100\nHola\n").unwrap();
let rows = review(&doc, &Checks::default(), &Rules::default(), None);
assert!(rows[0].problems.iter().any(|p| p.code == "short_duration"));
```

Library row indices are zero-based. Command-line row numbers are one-based and refer to original dialogue order, including comments. The library leaves all edits for the caller. Diagnostic codes are language independent. A structural check can detect unmatched parentheses in ASS overrides without evaluating the full ASS grammar.

## Optional context

`review_with` accepts a `References` value with verified shot changes in milliseconds and approved term spellings. The two adjustable presets are `readable` and `compact`. Place `--profile` before threshold flags. Both presets are starting points for a project. Use the same shot list only for subtitles that belong to the same video.

Run `snapcue-qc --profile readable --terms names.txt --cuts-ms shots.txt --cut-margin-ms 80 episode.ass`. Each reference file is UTF-8, one item per line. Exact cuts are accepted. The glossary check compares word capitalization. Shared explicit ASS anchors indicate a possible collision and require visual inspection. The checks do not rasterize glyphs or evaluate animated transformations.
