//! Subtitle lines as plain text: the `Dialogue:` / `Comment:` event lines of an `.ass` file, in the standard field order.
//!
//! Used by copy, cut and paste so lines can travel through the system clipboard to and from any text editor.

use snapcue_contracts::{SubtitleLine, Time};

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

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Dialogue: 0,0:04:25.67,0:04:26.43,Dialogues,,0,0,0,,¿Qué?\n\
Dialogue: 0,0:04:33.93,0:04:34.47,Dialogues,,0,0,0,,¡Rápido!\r\n\
Dialogue: 0,0:04:34.63,0:04:35.57,Dialogues,,0,0,0,,¡Refúgiense dentro del tesoro supremo!\n\
Dialogue: 0,0:04:44.50,0:04:45.40,Dialogues,,0,0,0,,Ancestros Demonio,";

    #[test]
    fn the_example_lines_are_read_with_their_times_style_and_text() {
        let lines = text_to_lines(SAMPLE);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].start.ass(), "0:04:25.67");
        assert_eq!(lines[1].end.ass(), "0:04:34.47");
        assert_eq!(lines[2].style, "Dialogues");
        assert_eq!(lines[3].text, "Ancestros Demonio,", "commas inside the text are kept");
        assert!(lines.iter().all(|l| !l.comment));
    }

    #[test]
    fn writing_and_reading_back_gives_the_same_lines() {
        let lines = text_to_lines(SAMPLE);
        let again = text_to_lines(&lines_to_text(&lines));
        assert_eq!(lines, again);
        assert_eq!(lines_to_text(&lines).lines().next().unwrap(), SAMPLE.lines().next().unwrap());
    }

    #[test]
    fn comments_and_garbage() {
        let lines = text_to_lines("Comment: 1,0:00:01.00,0:00:02.00,Default,Bob,0,0,0,fx,{\\an8}Hi\nhello\nDialogue: 0,bad,0:00:02.00,Default,,0,0,0,,x\nDialogue: 0,0:00:01.00");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].comment);
        assert_eq!(lines[0].layer, 1);
        assert_eq!(lines[0].actor, "Bob");
        assert_eq!(lines[0].effect, "fx");
        assert_eq!(lines[0].text, "{\\an8}Hi");
    }
}
