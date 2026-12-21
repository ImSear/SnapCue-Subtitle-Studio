//! Opt-in recovery into a new document. Strict readers remain the default.
//! Keep undecodable source text as non-rendering comments for manual repair.
use super::{
    document::parse_event,
    parser::split_sections,
    srt::{srt_time, srt_to_ass_text},
};
use serde::Serialize;
use snapcue_contracts::{Document, SubtitleLine, Time};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ImportNotice {
    /// Physical 1-based source line, also for CRLF input.
    pub source_line: usize,
    /// 1-based output row.
    pub row: usize,
    pub code: &'static str,
}

#[derive(Debug, Default)]
pub struct Recovered {
    pub document: Document,
    pub notices: Vec<ImportNotice>,
}

impl Recovered {
    fn append(&mut self, mut line: SubtitleLine, source_line: usize, code: Option<&'static str>) {
        let row = self.document.lines.len() + 1;
        line.id = row as u64;
        self.document.lines.push(line);
        if let Some(code) = code {
            self.notices.push(ImportNotice {
                source_line,
                row,
                code,
            });
        }
    }

    fn quarantine(&mut self, source_line: usize, raw: String) {
        self.append(
            SubtitleLine {
                text: raw,
                comment: true,
                end: Time(0),
                actor: format!("L{source_line}"),
                ..Default::default()
            },
            source_line,
            Some("quarantined"),
        );
    }
}

fn normalized(text: &str) -> std::borrow::Cow<'_, str> {
    let text = text.trim_start_matches('\u{feff}');
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        text.into()
    }
}

fn numbered(s: &str) -> bool {
    !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit())
}

fn timing(line: &str) -> Option<(Time, Time)> {
    let (from, to) = line.split_once("-->")?;
    if from.split_whitespace().count() != 1 {
        return None;
    }
    Some((srt_time(from).ok()?, srt_time(to).ok()?))
}

/// A valid time range (optionally preceded by a number) starts a new cue even
/// without an empty separator. A literal arrow in a sentence is ordinary text.
pub fn recover_srt(input: &str) -> Recovered {
    let text = normalized(input);
    let lines: Vec<_> = text.lines().collect();
    let mut result = Recovered::default();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim().is_empty() {
            i += 1;
            continue;
        }
        let start = i;
        let joined = i > 0 && !lines[i - 1].trim().is_empty();
        if numbered(lines[i]) && lines.get(i + 1).is_some_and(|s| s.contains("-->")) {
            i += 1;
        }
        let times = timing(lines[i]);
        i += 1;
        let body = i;
        while let Some(&line) = lines.get(i) {
            if line.trim().is_empty()
                || timing(line).is_some()
                || (numbered(line) && lines.get(i + 1).is_some_and(|s| s.contains("-->")))
            {
                break;
            }
            i += 1;
        }
        if let Some((start_time, end)) = times {
            let mut text = String::new();
            for (n, part) in lines[body..i].iter().enumerate() {
                if n != 0 {
                    text.push_str("\\N");
                }
                text.push_str(part);
            }
            if text.contains('<') {
                text = srt_to_ass_text(&text);
            }
            result.append(
                SubtitleLine {
                    start: start_time,
                    end,
                    text,
                    ..Default::default()
                },
                start + 1,
                joined.then_some("missing_separator"),
            );
        } else {
            result.quarantine(start + 1, lines[start..i].join("\\N"));
        }
    }
    result
}

/// Preserve section contents, custom columns and comments. Only malformed
/// events are quarantined. Unknown section data stays in its original section.
pub fn recover_ass(input: &str) -> Recovered {
    let text = normalized(input);
    let raw = split_sections(&text);
    let mut result = Recovered::default();
    result.document.sections = raw.sections;
    result.document.event_format = raw.event_format;
    let mut in_events = false;
    for (n, line) in text.lines().enumerate() {
        let name = line.trim();
        if name.starts_with('[') && name.ends_with(']') {
            in_events = name.eq_ignore_ascii_case("[Events]");
        } else if in_events && (name.starts_with("Dialogue:") || name.starts_with("Comment:")) {
            match parse_event(line, &result.document.event_format, 0) {
                Ok(event) => result.append(event, n + 1, None),
                Err(_) => result.quarantine(n + 1, line.to_owned()),
            }
        }
    }
    result
}
