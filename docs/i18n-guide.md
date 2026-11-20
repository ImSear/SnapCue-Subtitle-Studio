# Translating the SnapCue interface (Spanish → English)

Every user-visible string in the code is written in **Spanish** and wrapped in a macro. English is looked up in a
dictionary at run time (`crates/searsub/src/i18n/`). When an entry is missing the Spanish text is shown, so nothing breaks.

## The two macros

```rust
ui.label(t!("Guardar"));                              // plain text -> &str
self.status = tf!("Línea {id} insertada", id = id);   // text with placeholders -> String
```

* `t!("literal")` returns `&str` (it is `'static` for a literal, so it also works in `fn label(self) -> &'static str`).
* `tf!("template with {name}", name = value, …)` returns `String`. Placeholders are **named**; `{name:.2}` rounds a float to 2
  decimals. For any other format spec (`{:>5}`, `{:02}`, `{:?}`) format the value to a `String` first and pass that.
* Both need a string **literal**. `format!` strings that are shown to the user become `tf!`; positional `{}` become named.
* In source files use the macros as `crate::t!(…)` / `crate::tf!(…)` (they are exported at the crate root); `use crate::{t, tf};`
  at the top of the file is fine.

## The dictionary

`crates/searsub/src/i18n/shards/en_<area>.rs`, one entry per distinct Spanish text:

```rust
pub const PAIRS: &[(&str, &str)] = &[
    ("Guardar", "Save"),
    ("Línea {id} insertada", "Line {id} inserted"),
];
```

* The key is the Spanish text **exactly** as the literal reads after Rust unescaping (`\n` is a real newline, `\"` a quote).
* The English text must have **the same placeholders** (`{id}` stays `{id}`).
* A key may appear in only one shard and only once. Write only to the shard files named in your task.
* English style: natural UI English, sentence case, concise ("Open video…", "Save as…", "Cancel"). Keep leading icons,
  punctuation (`…`, `:`), and capitalisation conventions. Do not translate product names (SnapCue), file extensions, ASS tag
  syntax (`\fn`, `{\an8}`) or technical terms that are the same in English (ASS, SRT, CPS, VAD, OCR, FFmpeg).

## What to wrap

User-visible text: labels, buttons, menu items, tooltips (`on_hover_text`), headings, section headers, placeholders/hints,
dialog text, status-bar messages (`self.status = …`, `say(kind, …)`), toast messages, error messages that are shown in the UI
(`core.error = Some(…)`), command labels, workspace/tool/tab names, empty-state texts, window titles.

## What NOT to wrap

* Test code (`#[cfg(test)]`) and `assert!` messages.
* Logs and debug output: `eprintln!`, `println!`, `panic!`, `expect("…")`, `unwrap_or_else(|| panic…)`.
* Identifiers and keys: `id_salt`, `Id::new`, settings/JSON keys, command ids (`"edit/line/insert"`), file names, extensions,
  accesskit/`widget_info` labels that must match texts used by tests (they are built from the same translated text: wrap the
  text, not the id).
* Text that is data, not UI: ASS fields and tags, regular expressions, paths, URLs, hotkey names.
* Strings already inside `t!`/`tf!`.

## Rules

1. Do not change behaviour. Only replace literals by macros (and add the dictionary entries).
2. If a string is built from pieces (`format!("{}  {}", icon, text)`), translate the text part: `format!("{icon}  {}", t!("Guardar"))`
   is fine; do not concatenate translated fragments into sentences — use a single `tf!` with placeholders instead.
3. Plurals like `"{n} línea(s)"` keep the `(s)` style in English: `"{n} line(s)"`.
4. The same Spanish text always gets the same English text (the dictionary is keyed by Spanish).
5. Existing GUI tests click on Spanish texts (`ui.click("Cerrar")`); the test harness forces Spanish, so tests keep working.
6. Verify before finishing: `cargo test -p searsub --lib i18n` (every `t!`/`tf!` literal must have an entry, placeholders must
   match) and `cargo test -p searsub --lib` (nothing else may break).

## Lower crates (ai, editor, automation, platform, media, render, app, storage, hwdec, contracts)

Messages that can reach the user from the lower crates use the **same macros**, from `searsub_contracts`:

```rust
use searsub_contracts::{t, tf};
Err(error(tf!("No se pudo leer {path}: {e}", path = path.display(), e = e)))
```

* They return a `String` (unlike `searsub::t!`, which returns `&str`). Until the application registers its translator,
  and in the unit tests of those crates, the Spanish text is returned unchanged, so existing tests keep passing.
* The English entries go in the shard named in your task; the dictionary test scans **every** crate under `crates/`.
* `thiserror` `#[error("...")]` attributes cannot call a macro: replace the derive by a manual `Display` impl when the text
  is user-visible.
* Technical errors for developers only (`expect`, `panic!`, `eprintln!`, trace logs, FFI diagnostics printed to the console)
  stay as they are, but write them in **English** if you touch them.

## Comments

All code comments and doc comments are English (the project is going open source). Translate every Spanish comment in the
files of your task, keeping the meaning, the tone and the comment position; do not touch code. Comment-only tasks are
verified with `python scripts/check_comment_only.py verify` (any non-comment difference fails) and
`python scripts/check_comment_only.py spanish <paths>` (lists what is still Spanish). Leave Spanish text that is **data**
(string literals, test inputs, examples of what a user types) untouched.
