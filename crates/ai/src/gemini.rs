use regex::Regex;
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixedTerms {
    pub chinese: String,
    pub translation: String,
}
pub fn clean_line(value: &str) -> String {
    let mut s = value.trim().to_string();
    while s.starts_with(['*', '_', '`', '-', ' ', '>', '#']) {
        s = s[1..].trim_start().to_string();
    }
    while s.ends_with(['*', '_', '`', ' ', '"', '\'']) {
        s = s[..s.len() - 1].trim_end().to_string();
    }
    s
}
pub fn normalize_ass_breaks(value: &str) -> String {
    let mut s = value.replace("\\\\N", "\\N");
    s = s.replace("/N", "\\N");
    s = s.replace("\\n", "\\N");
    let re2 = Regex::new(r"[ \t]*\\N[ \t]*").unwrap();
    s = re2.replace_all(&s, " \\N ").to_string();
    let re3 = Regex::new(r"[ \t]+").unwrap();
    re3.replace_all(&s, " ").trim().to_string()
}
pub fn parse_fixed_terms(raw: &str) -> FixedTerms {
    let mut chinese = String::new();
    let mut translation = String::new();
    let mut mode = 0;
    for line in raw.lines() {
        let t = line.trim();
        let low = t.to_lowercase();
        if low.contains("solo china") || low.contains("version solo") {
            mode = 1;
            continue;
        }
        if low.starts_with("traducci") {
            mode = 2;
            continue;
        }
        if low.starts_with("numero") {
            continue;
        }
        if t.is_empty() {
            continue;
        }
        if mode == 1 {
            if !chinese.is_empty() {
                chinese.push(' ');
            }
            chinese.push_str(&clean_line(t));
        } else if mode == 2 {
            if !translation.is_empty() {
                translation.push(' ');
            }
            translation.push_str(&clean_line(t));
        }
    }
    FixedTerms {
        chinese: normalize_ass_breaks(&chinese),
        translation: normalize_ass_breaks(&translation),
    }
}
pub fn is_empty_placeholder(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "ninguno" | "no hay" | "ninguna" | "n/a" | "none" | ""
    )
}
