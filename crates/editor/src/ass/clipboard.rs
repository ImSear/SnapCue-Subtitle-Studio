//! Subtitle lines as plain text: the `Dialogue:` / `Comment:` event lines of an `.ass` file, in the standard field order.
//!
//! Used by copy, cut and paste so lines can travel through the system clipboard to and from any text editor.

use searsub_contracts::{SubtitleLine, Time};

/// Field order of the text form (the standard ASS v4+ event format).
pub const CLIPBOARD_FORMAT: [&str; 10] =
    ["Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text"];

/// One `Dialogue:` (or `Comment:`) line per subtitle line, separated by newlines.
pub fn lines_to_text(lines: &[SubtitleLine]) -> String {
    lines
        .iter()
        .map(|line| {
            let kind = if line.comment { "Comment" } else { "Dialogue" };
            // The text may hold a real line break only if it was typed so; ASS stores it as `\N`.
            let text = line.text.replace("\r\n", "\\N").replace('\n', "\\N");
            format!(
                "{kind}: {},{},{},{},{},{},{},{},{},{}",
                line.layer,
                line.start.ass(),
                line.end.ass(),
                line.style,
                line.actor,
                line.margin_l,
                line.margin_r,
                line.margin_v,
                line.effect,
                text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Reads every `Dialogue:` / `Comment:` line of `text`; anything else (and malformed lines) is ignored.
/// The lines get id `0`; the editor assigns the real ids when it inserts them.
pub fn text_to_lines(text: &str) -> Vec<SubtitleLine> {
    text.lines().filter_map(parse_event_line).collect()
}

fn parse_event_line(raw: &str) -> Option<SubtitleLine> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    let (kind, payload) = trimmed.split_once(':')?;
    let comment = match kind.trim() {
        "Dialogue" => false,
        "Comment" => true,
        _ => return None,
    };
    let parts: Vec<&str> = payload.trim_start().splitn(CLIPBOARD_FORMAT.len(), ',').collect();
    if parts.len() < CLIPBOARD_FORMAT.len() {
        return None;
    }
    let field = |index: usize| parts[index].trim().to_owned();
    Some(SubtitleLine {
        id: 0,
        layer: parts[0].trim().parse().unwrap_or(0),
        start: Time::parse(parts[1]).ok()?,
        end: Time::parse(parts[2]).ok()?,
        style: field(3),
        actor: field(4),
        margin_l: field(5),
        margin_r: field(6),
        margin_v: field(7),
        effect: field(8),
        text: parts[9].to_owned(),
        comment,
        extra: Default::default(),
    })
}

