//! Messages of the lower crates in the interface language.
//!
//! The application registers its translator once ([`set_translator`]); until then, and in the unit tests of the lower
//! crates, every text is returned as written (Spanish, the source language of the interface strings). Same convention
//! as the interface: write the Spanish text and wrap it with [`t!`](crate::t) or [`tf!`](crate::tf).

use std::{fmt::Display, sync::OnceLock};

type Translator = fn(&str) -> String;

static TRANSLATOR: OnceLock<Translator> = OnceLock::new();

/// Registers the function that translates a Spanish text into the current interface language (first call wins).
pub fn set_translator(translator: Translator) {
    let _ = TRANSLATOR.set(translator);
}

/// Translates a Spanish text into the current interface language.
pub fn tr(spanish: &str) -> String {
    match TRANSLATOR.get() {
        Some(translator) => translator(spanish),
        None => spanish.to_owned(),
    }
}

/// Fills the `{name}` placeholders of `template` with the given values. `{name:.N}` rounds a number to N decimals when the
/// value is a float; `{{` and `}}` are literal braces. Unknown names are left untouched.
pub fn format(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut spec = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '}' {
                        closed = true;
                        break;
                    }
                    spec.push(next);
                }
                if !closed {
                    out.push('{');
                    out.push_str(&spec);
                    continue;
                }
                let (name, format_spec) = spec.split_once(':').map_or((spec.as_str(), ""), |(n, f)| (n, f));
                match args.iter().find(|(key, _)| *key == name) {
                    Some((_, value)) => {
                        if let Some(precision) = format_spec.strip_prefix('.').and_then(|p| p.parse::<usize>().ok()) {
                            match value.to_string().parse::<f64>() {
                                Ok(number) => out.push_str(&format!("{number:.precision$}")),
                                Err(_) => out.push_str(&value.to_string()),
                            }
                        } else {
                            out.push_str(&value.to_string());
                        }
                    }
                    None => {
                        out.push('{');
                        out.push_str(&spec);
                        out.push('}');
                    }
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Names of the `{placeholders}` of a template (without format specs), in order.
pub fn placeholders(template: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            if chars.peek() == Some(&'{') {
                chars.next();
                continue;
            }
            let spec: String = chars.by_ref().take_while(|next| *next != '}').collect();
            names.push(spec.split(':').next().unwrap_or("").to_owned());
        }
    }
    names
}

/// Translated plain text: `t!("Guardar")`. The argument must be a string literal. Returns a `String`.
#[macro_export]
macro_rules! t {
    ($text:literal) => {
        $crate::i18n::tr($text)
    };
}

/// Translated text with placeholders (see the tests below). Returns a `String`.
#[macro_export]
macro_rules! tf {
    ($template:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::format(&$crate::i18n::tr($template), &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_translator_the_text_is_returned_as_written() {
        assert_eq!(tr("Hola"), "Hola");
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
    fn the_macros_format_after_translating() {
        assert_eq!(crate::tf!("{n} líneas", n = 4), "4 líneas");
        assert_eq!(crate::t!("Guardar"), "Guardar");
    }
}
