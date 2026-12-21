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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EditorSession;
    use snapcue_contracts::{Document, SubtitleLine, Time};

    #[test]
    fn el_cursor_parte_sin_contar_las_etiquetas_iniciales_y_las_repite() {
        let (a, b) = split_ass_text("{\\i1}Hola mundo", Some(4), 0.9);
        assert_eq!(a, "{\\i1}Hola");
        assert_eq!(b, "{\\i1} mundo");
    }

    #[test]
    fn una_etiqueta_del_medio_no_se_parte_y_lo_activo_se_arrastra() {
        // "Hola {\i1}mundo": index 7 falls on the 'i' of {\i1}.
        let (a, b) = split_ass_text("Hola {\\i1}mundo", Some(7), 0.5);
        assert_eq!(a, "Hola ");
        assert_eq!(b, "{\\i1}mundo");

        let (a, b) = split_ass_text("{\\i1}Hola{\\b1}mundo", Some(4), 0.5);
        assert_eq!(a, "{\\i1}Hola");
        assert_eq!(b, "{\\i1}{\\b1}mundo");
    }

    #[test]
    fn sin_cursor_el_salto_ass_separa_y_si_no_hay_se_reparte_el_tiempo() {
        let (a, b) = split_ass_text("{\\i1}Hola mundo\\Nsegunda parte", None, 0.1);
        assert_eq!(a, "{\\i1}Hola mundo");
        assert_eq!(b, "{\\i1}segunda parte");

        let (a, b) = split_ass_text("ABCDEFGH", None, 0.25);
        assert_eq!(a, "AB");
        assert_eq!(b, "CDEFGH");
    }

    #[test]
    fn con_cursor_el_salto_no_manda_y_un_reset_no_deja_la_cursiva_puesta() {
        let (a, b) = split_ass_text("{\\i1}Hola\\Nmundo", Some(2), 0.9);
        assert_eq!(a, "{\\i1}Ho");
        assert_eq!(b, "{\\i1}la\\Nmundo");

        // After {\i0}, italics are no longer active.
        let (a, b) = split_ass_text("{\\i1}Hola{\\i0} mundo", Some(9), 0.5);
        assert_eq!(a, "{\\i1}Hola{\\i0}");
        assert_eq!(b, "{\\i0} mundo");
    }

    #[test]
    fn split_line_at_es_un_solo_paso_y_conserva_el_resto_de_la_linea() {
        let mut session = EditorSession::new(Document::default());
        let id = session.insert_line(
            SubtitleLine {
                start: Time::from_ms(1_000),
                end: Time::from_ms(3_000),
                style: "Dialogo".into(),
                actor: "Ana".into(),
                margin_l: "8".into(),
                margin_r: "9".into(),
                margin_v: "10".into(),
                effect: "fx".into(),
                layer: 4,
                text: "{\\i1}Hola mundo".into(),
                ..SubtitleLine::default()
            },
            None,
        );
        let before = session.document().lines.clone();
        let (first, second) = session
            .split_line_at(id, Time::from_ms(1_500), Some(4))
            .expect("corta");
        assert_eq!(first, id);
        assert_eq!(session.document().lines.len(), 2);
        let left = &session.document().lines[0];
        let right = &session.document().lines[1];
        assert_eq!(left.end, Time::from_ms(1_500));
        assert_eq!(right.start, Time::from_ms(1_500));
        assert_eq!(right.id, second);
        assert_eq!(left.text, "{\\i1}Hola");
        assert_eq!(right.text, "{\\i1} mundo");
        for line in [left, right] {
            assert_eq!(line.style, "Dialogo");
            assert_eq!(line.actor, "Ana");
            assert_eq!(line.margin_l, "8");
            assert_eq!(line.margin_r, "9");
            assert_eq!(line.margin_v, "10");
            assert_eq!(line.effect, "fx");
            assert_eq!(line.layer, 4);
        }
        assert!(session.undo());
        assert_eq!(session.document().lines, before);
        assert!(session.redo());
        assert_eq!(session.document().lines[0].text, "{\\i1}Hola");
        assert_eq!(session.document().lines[1].text, "{\\i1} mundo");
        assert_eq!(session.document().lines[1].id, second);
    }
}
