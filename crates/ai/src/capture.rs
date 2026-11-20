use searsub_contracts::Time;
use std::path::{Path, PathBuf};
pub fn sanitize_component(value: &str) -> String {
    let mut s = String::new();
    for ch in value.trim().chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || ch.is_control()
        {
            s.push('-');
        } else {
            s.push(ch);
        }
    }
    let s = s.trim().trim_matches(['.', ' ', '-', '_']).to_string();
    if s.is_empty() {
        return "sin_nombre".to_string();
    }
    if is_reserved(&s) {
        return format!("_{s}");
    }
    s.chars().take(40).collect()
}
fn is_reserved(value: &str) -> bool {
    let head = value.split('.').next().unwrap_or("").to_uppercase();
    matches!(
        head.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}
pub fn capture_filename(episode: &str, style: &str, start: Option<Time>) -> String {
    let ep = sanitize_component(episode);
    let st = sanitize_component(style);
    match start {
        Some(t) => {
            let ts = t.ass().replace(':', "-");
            format!("{ep}_{ts}_{st}.png")
        }
        None => format!("{ep}_sinlinea_{st}.png"),
    }
}
pub fn unique_path(dir: &Path, filename: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let mut candidate = dir.join(filename);
    if !exists(&candidate) {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "captura".to_string());
    for n in 2..100 {
        candidate = dir.join(format!("{stem}_{n}.png"));
        if !exists(&candidate) {
            return candidate;
        }
    }
    dir.join(format!("{stem}_dup.png"))
}
pub fn dialogue_ass_line(start: Time, end: Time, style: &str, text: &str) -> String {
    format!(
        "Dialogue: 0,{},{},{},,0,0,0,,{}",
        start.ass(),
        end.ass(),
        style,
        text
    )
}
