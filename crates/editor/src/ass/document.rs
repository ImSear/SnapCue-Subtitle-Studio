use crate::ass::parser::RawAss;
use snapcue_contracts::{Document, Result, SubtitleLine, Time};
use std::collections::BTreeMap;
fn event_index(format: &[String], key: &str) -> Option<usize> {
    format.iter().position(|k| k.eq_ignore_ascii_case(key))
}
pub(super) fn parse_event(line: &str, fmt: &[String], id: u64) -> Result<SubtitleLine> {
    let comment = line.trim_start().starts_with("Comment:");
    let payload = line
        .split_once(':')
        .map(|(_, r)| r)
        .unwrap_or("")
        .trim_start();
    let parts: Vec<&str> = payload.splitn(fmt.len(), ',').collect();
    if fmt.is_empty() || parts.len() < fmt.len() {
        return Err(snapcue_contracts::error(snapcue_contracts::t!("Evento ASS incompleto")));
    }
    let get = |key: &str, fallback: usize| {
        event_index(fmt, key)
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
    Ok(SubtitleLine {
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
    })
}

pub fn build_document(raw: RawAss) -> Result<Document> {
    let mut doc = Document {
        sections: raw.sections,
        event_format: raw.event_format,
        ..Document::default()
    };
    for section in &doc.sections {
        if section.name.eq_ignore_ascii_case("Events") {
            for line in &section.lines {
                let t = line.trim_start();
                if t.starts_with("Dialogue:") || t.starts_with("Comment:") {
                    let id = doc.lines.len() as u64 + 1;
                    doc.lines.push(parse_event(t, &doc.event_format, id)?);
                }
            }
        }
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

#[cfg(test)]
mod bom_tests {
    use super::*;

    #[test]
    fn a_utf8_bom_does_not_hide_the_script_info_section() {
        let ass = "\u{feff}[Script Info]\r\nTitle: x\r\nPlayResX: 1920\r\nPlayResY: 1080\r\n\r\n[V4+ Styles]\r\nFormat: Name, Fontname, Fontsize\r\nStyle: Dialogues,Arial,64\r\n\r\n[Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\nDialogue: 0,0:00:01.00,0:00:02.00,Dialogues,,0,0,0,,{\\pos(10,20)}Hola\r\n";
        let doc = parse_ass(ass).unwrap();
        let info = doc
            .sections
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case("Script Info"))
            .expect("Script Info conservada");
        assert!(info.lines.iter().any(|l| l.starts_with("PlayResX: 1920")));
        assert!(info.lines.iter().any(|l| l.starts_with("PlayResY: 1080")));
        let written = crate::write_ass(&doc, false);
        assert!(written.starts_with("[Script Info]"));
        assert!(written.contains("PlayResY: 1080"));
        assert_eq!(doc.lines.len(), 1);
    }
}
