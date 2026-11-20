//! Splits the text of a dialogue line when cutting it.
//!
//! The cursor arrives as a character index into the text **without** the leading `{…}`
//! blocks. The rest of the text (including the tags in the middle) does count.
//! It never splits inside `{…}`. The second line repeats the override tags
//! that were still active at the cut.

use crate::asstags::{Piece, Tag, TagKind, parse};

/// Margin with which a proportional cut lands on a character.
fn char_index(len: usize, fraction: f64) -> usize {
    if len == 0 {
        return 0;
    }
    let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.5 };
    ((fraction * len as f64).round() as usize).min(len)
}

/// Bytes of the prefix made only of consecutive `{…}` blocks.
fn leading_override_bytes(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b'{' {
        match text[i..].find('}') {
            Some(rel) => i += rel + 1,
            None => break,
        }
    }
    i
}

fn conflicts_of(kind: TagKind) -> &'static [TagKind] {
    match kind {
        TagKind::Pos => &[TagKind::Move],
        TagKind::Move => &[TagKind::Pos],
        TagKind::Fad => &[TagKind::Fade],
        TagKind::Fade => &[TagKind::Fad],
        TagKind::An => &[TagKind::A],
        TagKind::A => &[TagKind::An],
        _ => &[],
    }
}

/// Tags still in effect at the end of `text` (the last of each type;
/// `\r` clears the previous ones). The karaoke `\k` is not carried over: it was already consumed.
fn active_overrides(text: &str) -> Vec<String> {
    let line = parse(text);
    let mut tags: Vec<(TagKind, String)> = Vec::new();
    for piece in &line.pieces {
        let Piece::Tags(items) = piece else { continue };
        for item in items {
            if matches!(item.tag, Tag::R(_)) {
                tags.clear();
                tags.push((TagKind::R, item.text()));
                continue;
            }
            if matches!(item.tag, Tag::K { .. } | Tag::Comment(_)) {
                continue;
            }
            let kind = item.tag.kind();
            // `\t` and unknown tags stack: they do not overwrite each other.
            if matches!(kind, TagKind::T | TagKind::Unknown) {
                tags.push((kind, item.text()));
                continue;
            }
            let conflicts = conflicts_of(kind);
            tags.retain(|(k, _)| *k != kind && !conflicts.contains(k));
            tags.push((kind, item.text()));
        }
    }
    tags.into_iter().map(|(_, raw)| raw).collect()
}

fn render_carried(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", tags.join(""))
    }
}

/// If `at` falls inside `{…}`, moves it to the nearest edge (the `{` or just
/// after the `}`).
fn snap_out_of_braces(chars: &[char], at: usize) -> usize {
    let at = at.min(chars.len());
    let mut depth = 0i32;
    let mut open_at = 0usize;
    for (i, ch) in chars.iter().enumerate().take(at) {
        match ch {
            '{' => {
                if depth == 0 {
                    open_at = i;
                }
                depth += 1;
            }
            '}' => depth = (depth - 1).max(0),
            _ => {}
        }
    }
    if depth == 0 {
        return at;
    }
    let mut end = chars.len();
    let mut pending = depth;
    for (i, ch) in chars.iter().enumerate().skip(at) {
        match ch {
            '{' => pending += 1,
            '}' => {
                pending -= 1;
                if pending == 0 {
                    end = i + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    let dist_open = at - open_at;
    let dist_close = end - at;
    if dist_close < dist_open { end } else { open_at }
}

/// First `\N` or `\n` outside braces. Returns the two halves, already trimmed,
/// without the break.
fn split_on_hard_break(body: &str) -> Option<(String, String)> {
    let chars: Vec<char> = body.chars().collect();
    let mut depth = 0i32;
    let mut i = 0;
    while i + 1 < chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => depth = (depth - 1).max(0),
            '\\' if depth == 0 && matches!(chars[i + 1], 'N' | 'n') => {
                let left: String = chars[..i].iter().collect();
                let right: String = chars[i + 2..].iter().collect();
                return Some((left.trim().to_owned(), right.trim().to_owned()));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits `text` into two dialogue lines.
///
/// - `cursor`: character index into the text without the leading tags.
///   `None` uses the `\N`/`\n` break if there is one, and otherwise the time fraction
///   (`0.0` at the start, `1.0` at the end).
/// - The second line starts with the tags that were still active.
pub fn split_ass_text(text: &str, cursor: Option<usize>, fraction: f64) -> (String, String) {
    let lead = leading_override_bytes(text);
    let leading = &text[..lead];
    let body = &text[lead..];

    if cursor.is_none() {
        if let Some((left, right)) = split_on_hard_break(body) {
            let first = format!("{leading}{left}");
            let carried = render_carried(&active_overrides(&first));
            return (first, format!("{carried}{right}"));
        }
    }

    let chars: Vec<char> = body.chars().collect();
    let wanted = match cursor {
        Some(n) => n.min(chars.len()),
        None => char_index(chars.len(), fraction),
    };
    let at = snap_out_of_braces(&chars, wanted);
    let left: String = chars[..at].iter().collect();
    let right: String = chars[at..].iter().collect();
    let first = format!("{leading}{left}");
    let carried = render_carried(&active_overrides(&first));
    (first, format!("{carried}{right}"))
}

