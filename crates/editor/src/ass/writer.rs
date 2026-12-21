use crate::ass::project_meta::PROJECT_SECTION;
use snapcue_contracts::{Document, SubtitleLine, Time};

/// Round only at the ASS boundary. Preserve an explicitly positive duration
/// when both instants would otherwise land on the same centisecond.
fn ass_times(line: &SubtitleLine) -> (Time, Time) {
    let nearest = |t: Time| Time(t.0.max(0).saturating_add(5_000) / 10_000 * 10_000);
    let mut start = nearest(line.start);
    let mut end = nearest(line.end);
    if line.start.0 >= 0 && line.end > line.start && start == end {
        if start.0 >= 10_000 && (start.0 - line.start.0 > line.end.0 - end.0 || end.0 > i64::MAX - 10_000) {
            start.0 -= 10_000;
        } else {
            end.0 = end.0.saturating_add(10_000);
        }
    }
    (start, end)
}
fn event_value(line: &SubtitleLine, key: &str) -> String {
    match key.trim().to_lowercase().as_str() {
        "layer" => line.layer.to_string(),
        "start" => ass_times(line).0.ass(),
        "end" => ass_times(line).1.ass(),
        "style" => line.style.clone(),
        "name" => line.actor.clone(),
        "marginl" => line.margin_l.clone(),
        "marginr" => line.margin_r.clone(),
        "marginv" => line.margin_v.clone(),
        "effect" => line.effect.clone(),
        "text" => super::srt::ass_breaks(&line.text),
        _ => line
            .extra
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key.trim()))
            .map(|(_, v)| v.clone())
            .unwrap_or_default(),
    }
}
fn event_line(line: &SubtitleLine, format: &[String]) -> String {
    let kind = if line.comment { "Comment" } else { "Dialogue" };
    let fields: Vec<String> = format
        .iter()
        .map(|k| event_value(line, k))
        .collect();
    format!("{kind}: {}", fields.join(","))
}
/// The bytes of an `.ass` file: UTF-8 with a byte order mark. Without it, programs that guess the encoding of a
/// subtitle file (hardware encoders that burn subtitles in, some players) take the accents for a legacy code page
/// and draw them as blanks; with it every reader knows it is UTF-8. Our own reader ignores the mark.
pub fn ass_file_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 3);
    bytes.extend_from_slice(b"\xEF\xBB\xBF");
    bytes.extend_from_slice(text.trim_start_matches('\u{feff}').as_bytes());
    bytes
}

pub fn write_ass(doc: &Document, for_export: bool) -> String {
    let mut out = String::new();
    let mut events_done = false;
    for s in &doc.sections {
        // Clean export: no sections from other programs, and no video or app state.
        if for_export
            && (s.name.eq_ignore_ascii_case("Aegisub Project Garbage")
                || s.name.eq_ignore_ascii_case("Aegisub Extradata")
                || s.name.eq_ignore_ascii_case(PROJECT_SECTION))
        {
            continue;
        }
        out.push_str(&format!("[{}]\n", s.name));
        let is_events = s.name.eq_ignore_ascii_case("Events");
        // Trailing blank lines no longer count: the separator below is the only one.
        // That way, saving and reopening does not add a blank line to each section on every pass.
        let mut body: Vec<&String> = s
            .lines
            .iter()
            .filter(|l| {
                let t = l.trim_start();
                !(is_events && (t.starts_with("Dialogue:") || t.starts_with("Comment:")))
            })
            .collect();
        while body.last().is_some_and(|l| l.trim().is_empty()) {
            body.pop();
        }
        for l in body {
            out.push_str(l);
            out.push('\n');
        }
        if is_events && !events_done {
            for line in &doc.lines {
                out.push_str(&event_line(line, &doc.event_format));
                out.push('\n');
            }
            events_done = true;
        }
        out.push('\n');
    }
    if !events_done {
        out.push_str("[Events]\n");
        out.push_str(&format!("Format: {}\n", doc.event_format.join(", ")));
        for line in &doc.lines {
            out.push_str(&event_line(line, &doc.event_format));
            out.push('\n');
        }
        out.push('\n');
    }
    out
}
