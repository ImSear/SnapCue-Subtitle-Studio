use crate::ass::parser::RawAss;
use searsub_contracts::{Document, Result, SubtitleLine, Time};
use std::collections::BTreeMap;
fn event_index(format: &[String], key: &str) -> Option<usize> {
    format.iter().position(|k| k.eq_ignore_ascii_case(key))
}
pub fn build_document(raw: RawAss) -> Result<Document> {
    let mut doc = Document::default();
    doc.sections = raw.sections;
    doc.event_format = raw.event_format.clone();
    let mut events: Vec<String> = Vec::new();
    for s in &doc.sections {
        if s.name.eq_ignore_ascii_case("Events") {
            for l in &s.lines {
                let t = l.trim_start();
                if t.starts_with("Dialogue:") || t.starts_with("Comment:") {
                    events.push(l.clone());
                }
            }
        }
    }
    let fmt = doc.event_format.clone();
    let mut id = 1u64;
    for line in events {
        let comment = line.trim_start().starts_with("Comment:");
        let payload = line
            .split_once(':')
            .map(|(_, r)| r)
            .unwrap_or("")
            .trim_start();
        let parts: Vec<&str> = payload.splitn(fmt.len(), ',').collect();
        if parts.len() < fmt.len() {
            return Err(searsub_contracts::error("Evento ASS incompleto"));
        }
        let get = |key: &str, fallback: usize| {
            event_index(&fmt, key)
                .and_then(|i| parts.get(i))
                .or_else(|| parts.get(fallback))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };
        let text = parts
            .last()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let mut extra = BTreeMap::new();
        for (k, v) in fmt.iter().zip(parts.iter()) {
            let key = k.trim().to_lowercase();
            if !matches!(
                key.as_str(),
                "layer"
                    | "start"
                    | "end"
                    | "style"
                    | "name"
                    | "marginl"
                    | "marginr"
                    | "marginv"
                    | "effect"
                    | "text"
            ) {
                extra.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        doc.lines.push(SubtitleLine {
            id,
            layer: get("Layer", 0).parse().unwrap_or(0),
            start: Time::parse(&get("Start", 1))?,
            end: Time::parse(&get("End", 2))?,
            style: get("Style", 3),
            actor: get("Name", 4),
            margin_l: get("MarginL", 5),
            margin_r: get("MarginR", 6),
            margin_v: get("MarginV", 7),
            effect: get("Effect", 8),
            text,
            comment,
            extra,
        });
        id += 1;
    }
    Ok(doc)
}
pub fn parse_ass(text: &str) -> Result<Document> {
    // Some files have a UTF-8 BOM: without stripping it, `[Script Info]` was not recognized as a section,
    // and PlayResX/PlayResY were lost (huge, misplaced subtitles), as well as the header when saving.
    let text = text.trim_start_matches('\u{feff}');
    let raw = crate::ass::split_sections(text);
    build_document(raw)
}

