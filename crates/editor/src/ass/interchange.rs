//! Explicit interchange. The editor's existing plain SRT export is unchanged.
use super::{font_markup::Font, srt::to_srt_time};
use serde::Serialize;
use snapcue_contracts::Document;
use std::fmt::Write;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ExportNotice {
    pub row: usize,
    pub code: &'static str,
}

fn transition(out: &mut String, active: &mut Vec<char>, wanted: &[char]) {
    let common = active
        .iter()
        .zip(wanted)
        .take_while(|(l, r)| l == r)
        .count();
    for tag in active.drain(common..).rev() {
        let _ = write!(out, "</{tag}>");
    }
    for &tag in &wanted[common..] {
        let _ = write!(out, "<{tag}>");
        active.push(tag);
    }
}

/// Preserve nested emphasis even when one ASS attribute ends before a later
/// attribute. Unknown overrides always generate a loss notice.
fn markup(mut input: &str) -> (String, bool, bool) {
    let mut text = String::new();
    let mut active = Vec::new();
    let mut wanted = Vec::new();
    let mut loss = false;
    let mut drawing = false;
    let mut drew = false;
    let mut font = Font::default();
    let mut applied = Font::default();
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix('{') {
            if let Some((block, rest)) = rest.split_once('}') {
                input = rest;
                if !block.starts_with('\\') {
                    loss = true;
                }
                for tag in block.split('\\').skip(1).map(str::trim) {
                    match tag.as_bytes() {
                        [letter @ (b'i' | b'b' | b's' | b'u'), value @ (b'0' | b'1')] => {
                            let tag = char::from(*letter);
                            if *value == b'1' {
                                if !wanted.contains(&tag) {
                                    wanted.push(tag);
                                }
                            } else {
                                wanted.retain(|&t| t != tag);
                            }
                        }
                        _ if font.ass(tag) => {}
                        _ if tag.starts_with('r') => {
                            font = Font::default();
                            wanted.clear();
                            drawing = false;
                            loss = true;
                        }
                        _ if tag.starts_with('p') => {
                            if let Ok(n) = tag[1..].trim().parse::<u32>() {
                                drawing = n > 0;
                                drew |= drawing;
                            }
                            loss = true;
                        }
                        _ => loss = true,
                    }
                }
                continue;
            }
            loss = true;
        }
        if !drawing {
            if font != applied {
                transition(&mut text, &mut active, &[]);
                applied.end(&mut text);
                font.start(&mut text);
                applied = font.clone();
            }
            transition(&mut text, &mut active, &wanted);
        }
        if input.starts_with("\\N") || input.starts_with("\\n") || input.starts_with("\\h") {
            if !drawing {
                text.push(if input.starts_with("\\h") {
                    '\u{a0}'
                } else {
                    '\n'
                });
            }
            input = &input[2..];
        } else {
            let c = input.chars().next().unwrap();
            if !drawing {
                text.push(c);
            }
            if c == '<' {
                loss = true;
            }
            input = &input[c.len_utf8()..];
        }
    }
    transition(&mut text, &mut active, &[]);
    applied.end(&mut text);
    (text, loss, drew)
}

pub fn styled_srt(doc: &Document) -> (String, Vec<ExportNotice>) {
    let mut out = String::new();
    let mut notices = Vec::new();
    let mut cue = 0;
    for (i, line) in doc.lines.iter().enumerate() {
        let mut warn = |code| notices.push(ExportNotice { row: i + 1, code });
        if line.comment {
            warn("comment_omitted");
            continue;
        }
        let (text, loss, drew) = markup(&line.text);
        if drew {
            warn("drawing_omitted");
        }
        if loss {
            warn("ass_markup");
        }
        if text.trim().is_empty() {
            warn("empty_omitted");
            continue;
        }
        if text.trim() != text || text.split('\n').any(|l| l.trim().is_empty()) {
            warn("whitespace");
        }
        if line.style != "Default"
            || line.layer != 0
            || !line.actor.is_empty()
            || !line.effect.is_empty()
            || !line.extra.is_empty()
            || [&line.margin_l, &line.margin_r, &line.margin_v]
                .iter()
                .any(|m| m.trim_matches('0') != "")
        {
            warn("event_metadata");
        }
        if [line.start, line.end]
            .iter()
            .any(|t| t.0 < 0 || t.0 % 1000 != 0)
        {
            warn("millisecond_precision");
        }
        cue += 1;
        let _ = writeln!(
            out,
            "{cue}\n{} --> {}\n{text}\n",
            to_srt_time(line.start),
            to_srt_time(line.end)
        );
    }
    (out, notices)
}

pub fn ass_precision(doc: &Document) -> Vec<ExportNotice> {
    doc.lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            [line.start, line.end]
                .iter()
                .any(|t| t.0 < 0 || t.0 % 10_000 != 0)
        })
        .map(|(i, _)| ExportNotice {
            row: i + 1,
            code: "centisecond_precision",
        })
        .collect()
}
