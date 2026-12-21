//! Interface language: Spanish (the source language of every UI string) and English.
//!
//! Every user-visible string in the code is written in Spanish and wrapped with [`t!`] (plain text) or [`tf!`] (text with
//! `{name}` placeholders). At run time [`tr`] looks the Spanish text up in the English dictionary when the language is
//! English and falls back to the Spanish text when an entry is missing, so a missing translation never breaks the UI.
//!
//! The dictionary is split in shards (one file per area of the program, see `shards`) so several people can fill them in
//! parallel. A test (`tests::every_literal_used_in_the_code_has_an_english_entry`) scans the sources and fails when a
//! `t!("…")` / `tf!("…", …)` literal has no entry, when an entry has different placeholders than its Spanish text, or
//! when a key is duplicated.

use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashMap,
    fmt::Display,
    sync::{
        atomic::{AtomicU8, Ordering},
        OnceLock,
    },
};

mod shards;

/// Language the user picked in the preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Follow the operating system (Spanish if it is Spanish, English otherwise).
    #[default]
    Auto,
    Es,
    En,
}

/// Language actually used to draw the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::Es, Language::En];

    /// Name shown in the preferences; each language is always written in its own language.
    pub fn label(self) -> &'static str {
        match self {
            Language::Auto => "Auto / Automático",
            Language::Es => "Español",
            Language::En => "English",
        }
    }

    /// Resolves `Auto` with the operating system language (the `SNAPCUE_LANG` variable forces `es` or `en`).
    pub fn resolve(self) -> Lang {
        match self {
            Language::Es => Lang::Es,
            Language::En => Lang::En,
            Language::Auto => {
                let name = std::env::var("SNAPCUE_LANG").ok().or_else(snapcue_platform::locale::ui_language).unwrap_or_default();
                if name.to_ascii_lowercase().starts_with("es") {
                    Lang::Es
                } else {
                    Lang::En
                }
            }
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Sets the language used by [`tr`] from now on.
pub fn set(lang: Lang) {
    // Unit tests run in parallel threads and each drives its own application: the language is per thread there, so a
    // test in English cannot flip the texts under a test in Spanish.
    #[cfg(test)]
    TEST_LANGUAGE.with(|cell| cell.set(Some(lang)));
    #[cfg(not(test))]
    CURRENT.store(if lang == Lang::En { 1 } else { 0 }, Ordering::Relaxed);
    snapcue_contracts::i18n::set_translator(|spanish| tr(spanish).to_owned());
}

#[cfg(test)]
thread_local! {
    static TEST_LANGUAGE: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

pub fn current() -> Lang {
    #[cfg(test)]
    if let Some(lang) = TEST_LANGUAGE.with(|cell| cell.get()) {
        return lang;
    }
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Lang::En
    } else {
        Lang::Es
    }
}

fn dictionary() -> &'static HashMap<&'static str, &'static str> {
    static DICTIONARY: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    DICTIONARY.get_or_init(|| shards::SHARDS.iter().flat_map(|shard| shard.iter().copied()).collect())
}

/// Translates a Spanish UI text into `lang` (the text itself when Spanish or when there is no entry).
pub fn translate(lang: Lang, spanish: &str) -> &str {
    if lang == Lang::Es {
        return spanish;
    }
    dictionary().get(spanish).copied().unwrap_or(spanish)
}

/// Translates a Spanish UI text into the current language.
pub fn tr(spanish: &str) -> &str {
    translate(current(), spanish)
}

pub use snapcue_contracts::i18n::{format, placeholders};

/// `Cow` version of [`tr`] for code that needs an owned string.
pub fn tr_owned(spanish: &str) -> Cow<'static, str> {
    Cow::Owned(tr(spanish).to_owned())
}

/// Translated plain text: `t!("Guardar")`. The argument must be a string literal.
#[macro_export]
macro_rules! t {
    ($text:literal) => {
        $crate::i18n::tr($text)
    };
}

/// Translated text with placeholders: `tf!("Línea {id} insertada", id = id)`. Returns a `String`.
#[macro_export]
macro_rules! tf {
    ($template:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::format($crate::i18n::tr($template), &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn spanish_is_returned_untouched_and_english_falls_back_to_spanish() {
        // Uses `translate` so the test does not change the language other tests run with.
        assert_eq!(translate(Lang::Es, "Texto sin traducción"), "Texto sin traducción");
        assert_eq!(translate(Lang::En, "Texto sin traducción"), "Texto sin traducción", "no entry: the Spanish text is shown");
    }

    #[test]
    fn placeholders_are_filled_by_name_with_optional_precision() {
        let out = format("Línea {id} de {total}: {factor:.2}×", &[("id", &3), ("total", &10), ("factor", &1.23456_f32)]);
        assert_eq!(out, "Línea 3 de 10: 1.23×");
        assert_eq!(format("{{literal}} {x}", &[("x", &"ok")]), "{literal} ok");
        assert_eq!(format("{missing}", &[]), "{missing}");
        assert_eq!(placeholders("A {a} y {b:.1} {{c}}"), ["a", "b"]);
    }

    #[test]
    fn language_resolution_follows_the_variable() {
        assert_eq!(Language::Es.resolve(), Lang::Es);
        assert_eq!(Language::En.resolve(), Lang::En);
    }

    /// Literals written as `t!("…")` or `tf!("…", …)` in a source file (single-line literals with escapes).
    fn macro_literals(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        for marker in ["t!(", "tf!("] {
            let mut rest = source;
            while let Some(position) = rest.find(marker) {
                // The marker must not be the tail of another identifier (e.g. `format!(`).
                let before = rest[..position].chars().last();
                let after_marker = &rest[position + marker.len()..];
                rest = after_marker;
                if before.is_some_and(|b| b.is_alphanumeric() || b == '_') {
                    continue;
                }
                // The literal may start on the next line (multi-line macro calls).
                let tail = after_marker.trim_start();
                let Some(tail) = tail.strip_prefix('"') else {
                    continue;
                };
                let mut literal = String::new();
                let mut chars = tail.chars().peekable();
                let mut escaped = false;
                while let Some(c) = chars.next() {
                    if escaped {
                        escaped = false;
                        match c {
                            'n' => literal.push('\n'),
                            't' => literal.push('\t'),
                            // A backslash at the end of a line: the line break and the next indentation are not text.
                            '\n' => {
                                while chars.peek().is_some_and(|next| next.is_whitespace()) {
                                    chars.next();
                                }
                            }
                            other => literal.push(other),
                        }
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    } else {
                        literal.push(c);
                    }
                }
                found.push(literal);
            }
        }
        found
    }

    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn the_dictionary_is_consistent_and_placeholders_match() {
        let mut seen: HashMap<&str, &str> = HashMap::new();
        for shard in shards::SHARDS {
            for (spanish, english) in shard.iter() {
                // The same text may appear in several shards (shared words like «Guardar»), but must read the same.
                if let Some(previous) = seen.insert(spanish, english) {
                    assert_eq!(previous, *english, "key {spanish:?} has two different translations");
                }
                assert_eq!(placeholders(spanish), placeholders(english), "placeholders differ: {spanish:?} / {english:?}");
                assert!(!english.trim().is_empty(), "empty translation: {spanish:?}");
            }
        }
    }

    #[test]
    fn every_literal_used_in_the_code_has_an_english_entry() {
        // Every crate: the lower ones translate their messages with the same macros (`snapcue_contracts::{t, tf}`).
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&crates).unwrap().flatten() {
            walk(&entry.path().join("src"), &mut files);
        }
        let dictionary = dictionary();
        let mut missing = Vec::new();
        for file in files {
            let own_i18n = file.components().any(|c| c.as_os_str() == "i18n") || file.ends_with("contracts/src/i18n.rs");
            if own_i18n {
                continue;
            }
            let source = std::fs::read_to_string(&file).unwrap();
            // Test modules are not user-visible text (a `#[cfg(test)]` on a single item does not end the scan).
            let source = source.replace("
", "
");
            let end = source.match_indices("#[cfg(test)]
").map(|(at, _)| at).find(|at| {
                source[at + "#[cfg(test)]
".len()..].trim_start().starts_with("mod ")
            });
            let source = &source[..end.unwrap_or(source.len())];
            for literal in macro_literals(source) {
                if !dictionary.contains_key(literal.as_str()) {
                    missing.push(format!("{}: {literal:?}", file.file_name().unwrap().to_string_lossy()));
                }
            }
        }
        assert!(missing.is_empty(), "{} literal(s) without an English entry:\n{}", missing.len(), missing.join("\n"));
    }
}
