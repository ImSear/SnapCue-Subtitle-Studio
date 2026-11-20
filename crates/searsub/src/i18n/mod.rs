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
                let name = std::env::var("SNAPCUE_LANG").ok().or_else(searsub_platform::locale::ui_language).unwrap_or_default();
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
    #[cfg(not(test))]
    CURRENT.store(if lang == Lang::En { 1 } else { 0 }, Ordering::Relaxed);
    searsub_contracts::i18n::set_translator(|spanish| tr(spanish).to_owned());
}

pub fn current() -> Lang {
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

pub use searsub_contracts::i18n::{format, placeholders};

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

