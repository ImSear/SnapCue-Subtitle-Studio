use snapcue_contracts::{Document, Result, SubtitleLine, Time, error, t, tf};
use std::collections::BTreeMap;
pub(super) fn srt_time(value: &str) -> Result<Time> {
    let invalid = || error(t!("SRT tiempo invalido"));
    // Position fields (X1:... Y1:...) may follow the end timestamp.
    let clock = value.split_whitespace().next().ok_or_else(invalid)?;
    let (hms, fraction) = clock.split_once([',', '.']).unwrap_or((clock, ""));
    let mut parts = hms.split(':');
    let mut number = || {
        parts
            .next()
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or_else(invalid)
    };
    let (h, m, s) = (number()?, number()?, number()?);
    if h < 0 || parts.next().is_some()
        || !(0..60).contains(&m)
        || !(0..60).contains(&s)
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    // Extra decimals must not accidentally add whole seconds.
    let mut digits = fraction
        .bytes()
        .map(|c| i64::from(c - b'0'))
        .chain(std::iter::repeat(0));
    let us = digits.by_ref().take(6).fold(0, |v, n| v * 10 + n);
    h.checked_mul(3_600_000_000)
        .and_then(|base| base.checked_add((m * 60 + s) * 1_000_000 + us))
        .map(Time)
        .ok_or_else(invalid)
}
pub(super) fn to_srt_time(t: Time) -> String {
    let ms = t.0.max(0) / 1000;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
/// Normalize external newlines into a single ASS dialogue record.
pub(super) fn ass_breaks(input: &str) -> String {
    if input.contains('\r') {
        input.replace("\r\n", "\n").replace(['\r', '\n'], "\\N")
    } else if input.contains('\n') {
        input.replace('\n', "\\N")
    } else {
        input.to_owned()
    }
}

pub fn srt_to_ass_text(input: &str) -> String {
    // One pass, including mixed-case inline emphasis. UTF-8 boundaries
    // are only sliced after matching the ASCII punctuation of a known tag.
    let mut fonts = super::font_markup::Scope::default();
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(offset) = rest.find(['<', '\n', '\r']) {
        result.push_str(&rest[..offset]);
        rest = &rest[offset..];
        if !rest.starts_with('<') {
            result.push_str("\\N");
            rest = &rest[if rest.starts_with("\r\n") { 2 } else { 1 }..];
            continue;
        }
        if let Some(count) = fonts.consume(rest, &mut result) {
            rest = &rest[count..];
            continue;
        }
        let end = rest.starts_with("</");
        let at = if end { 2 } else { 1 };
        let bytes = rest.as_bytes();
        if let Some(c @ (b'i' | b'b' | b'u' | b's')) = bytes.get(at).map(u8::to_ascii_lowercase)
            && bytes.get(at + 1) == Some(&b'>')
        {
            result.push_str("{\\");
            result.push(char::from(c));
            result.push_str(if end { "0}" } else { "1}" });
            rest = &rest[at + 2..];
        } else {
            result.push('<');
            rest = &rest[1..];
        }
    }
    result.push_str(rest);
    result
}
pub fn ass_to_srt_text(input: &str) -> (String, bool) {
    let mut lossy = false;
    let mut plain = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '{' => {
                in_tag = true;
                lossy = true;
            }
            '}' => {
                in_tag = false;
            }
            _ => {
                if !in_tag {
                    plain.push(ch);
                }
            }
        }
    }
    let plain = plain.replace("\\N", "\n").replace("\\n", "\n");
    (plain, lossy)
}
/// Parse numbered or unnumbered SubRip cues. Text lines are kept together
/// using ASS line breaks so that saving and reopening ASS preserves all lines.
pub fn parse_srt(text: &str) -> Result<Document> {
    let mut doc = Document::default();
    // Borrow the input and consume CRLF as one delimiter. No file-sized copy.
    let mut remaining = text.trim_start_matches('\u{feff}');
    let mut line = || {
        if remaining.is_empty() {
            return None;
        }
        let Some(end) = remaining.find(['\r', '\n']) else {
            return Some(std::mem::take(&mut remaining));
        };
        let head = &remaining[..end];
        let tail = &remaining[end..];
        remaining = &tail[if tail.starts_with("\r\n") { 2 } else { 1 }..];
        Some(head)
    };
    while let Some(first) = line() {
        let header = first.trim();
        if header.is_empty() {
            continue;
        }
        let timing = if header.bytes().all(|b| b.is_ascii_digit()) {
            line().ok_or_else(|| error(t!("SRT sin -->")))?
        } else {
            first
        };
        let (from, to) = timing
            .split_once("-->")
            .ok_or_else(|| error(t!("SRT sin -->")))?;
        let start = srt_time(from)?;
        let end = srt_time(to)?;
        let mut text = String::new();
        while let Some(part) = line() {
            if part.trim().is_empty() {
                break;
            }
            if !text.is_empty() {
                text.push_str("\\N");
            }
            text.push_str(part)
        }
        if text.contains('<') {
            text = srt_to_ass_text(&text);
        }
        doc.lines.push(SubtitleLine {
            id: doc.lines.len() as u64 + 1,
            start,
            end,
            text,
            ..Default::default()
        });
    }
    Ok(doc)
}
pub fn write_srt(doc: &Document) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut warnings = Vec::new();
    for (i, line) in doc.lines.iter().enumerate() {
        let (plain, lossy) = ass_to_srt_text(&line.text);
        if lossy {
            warnings.push(tf!("linea {id} pierde tags ASS", id = line.id));
        }
        if line.style != "Default" {
            warnings.push(tf!(
                "linea {id} pierde estilo {style}",
                id = line.id,
                style = line.style
            ));
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            to_srt_time(line.start),
            to_srt_time(line.end),
            plain
        ));
    }
    (out, warnings)
}
pub fn empty_extra() -> BTreeMap<String, String> {
    BTreeMap::new()
}
