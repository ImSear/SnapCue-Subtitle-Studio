use snapcue_contracts::{AssSection, Result, SubtitleLine, error, t, tf};
use std::cmp::Ordering;

pub const STYLE_FORMAT: &str = "Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding";

pub fn style_names(sections: &[AssSection]) -> Vec<String> {
    let mut out = Vec::new();
    for s in sections.iter().filter(|s| s.name.eq_ignore_ascii_case("V4+ Styles") || s.name.eq_ignore_ascii_case("V4 Styles")) {
        for l in &s.lines {
            if let Some(rest) = l.strip_prefix("Style:") {
                let name = rest.split(',').next().unwrap_or("").trim();
                if !name.is_empty() { out.push(name.to_string()); }
            }
        }
    }
    out
}

pub fn upsert_style(sections: &mut Vec<AssSection>, style_line: String) -> Result<()> {
    let name = style_line.split(',').next().map(str::trim).unwrap_or("");
    if name.is_empty() { return Err(error(t!("Estilo sin nombre"))); }
    let idx = sections.iter().position(|s| s.name.eq_ignore_ascii_case("V4+ Styles"));
    let si = match idx { Some(i) => i, None => { sections.push(AssSection { name: "V4+ Styles".into(), lines: vec![format!("Format: {STYLE_FORMAT}")] }); sections.len() - 1 } };
    let entry = format!("Style: {style_line}");
    if let Some(pos) = sections[si].lines.iter().position(|l| l.strip_prefix("Style:").map(|r| r.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case(name)).unwrap_or(false)) {
        sections[si].lines[pos] = entry;
    } else { sections[si].lines.push(entry); }
    Ok(())
}
/// The document's `Style:` lines without the prefix (`Name,Font,Size,...`), in order.
pub fn style_lines(sections: &[AssSection]) -> Vec<String> {
    let mut out = Vec::new();
    for s in sections
        .iter()
        .filter(|s| s.name.eq_ignore_ascii_case("V4+ Styles") || s.name.eq_ignore_ascii_case("V4 Styles"))
    {
        for l in &s.lines {
            if let Some(rest) = l.strip_prefix("Style:") {
                out.push(rest.trim().to_string());
            }
        }
    }
    out
}

/// Removes the style `name` from `[V4+ Styles]`; error if it does not exist.
pub fn remove_style(sections: &mut [AssSection], name: &str) -> Result<()> {
    for s in sections
        .iter_mut()
        .filter(|s| s.name.eq_ignore_ascii_case("V4+ Styles") || s.name.eq_ignore_ascii_case("V4 Styles"))
    {
        let before = s.lines.len();
        s.lines.retain(|l| {
            l.strip_prefix("Style:")
                .map(|r| !r.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case(name.trim()))
                .unwrap_or(true)
        });
        if s.lines.len() != before {
            return Ok(());
        }
    }
    Err(error(tf!("No existe el estilo «{name}»", name = name)))
}

#[cfg(test)]
mod style_tests {
    use super::*;

    fn sections() -> Vec<AssSection> {
        vec![AssSection {
            name: "V4+ Styles".into(),
            lines: vec![
                format!("Format: {STYLE_FORMAT}"),
                "Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1".into(),
                "Style: Cartel,Arial,40,&H0000D7FF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2,1,8,20,20,30,1".into(),
            ],
        }]
    }

    #[test]
    fn style_lines_lists_every_style_without_the_prefix() {
        let lines = style_lines(&sections());
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("Default,Arial,48"));
        assert!(lines[1].starts_with("Cartel,"));
    }

    #[test]
    fn remove_style_deletes_only_that_style() {
        let mut s = sections();
        remove_style(&mut s, "cartel").unwrap();
        assert_eq!(style_names(&s), vec!["Default".to_string()]);
        assert!(remove_style(&mut s, "Cartel").is_err());
    }
}

/// Column by which the document's lines can be sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSort {
    Start,
    End,
    Duration,
    Style,
    Actor,
    Text,
    Layer,
}

impl LineSort {
    pub fn label(self) -> &'static str {
        match self {
            LineSort::Start => "inicio",
            LineSort::End => "fin",
            LineSort::Duration => "duración",
            LineSort::Style => "estilo",
            LineSort::Actor => "actor",
            LineSort::Text => "texto",
            LineSort::Layer => "capa",
        }
    }
}

/// Compares two lines by the column `key` (tie-break: start, end, identifier).
pub fn compare_lines(a: &SubtitleLine, b: &SubtitleLine, key: LineSort, descending: bool) -> Ordering {
    let primary = match key {
        LineSort::Start => a.start.0.cmp(&b.start.0),
        LineSort::End => a.end.0.cmp(&b.end.0),
        LineSort::Duration => (a.end.0 - a.start.0).cmp(&(b.end.0 - b.start.0)),
        LineSort::Style => a.style.to_lowercase().cmp(&b.style.to_lowercase()),
        LineSort::Actor => a.actor.to_lowercase().cmp(&b.actor.to_lowercase()),
        LineSort::Text => a.text.to_lowercase().cmp(&b.text.to_lowercase()),
        LineSort::Layer => a.layer.cmp(&b.layer),
    };
    let primary = if descending { primary.reverse() } else { primary };
    primary.then_with(|| (a.start.0, a.end.0, a.id).cmp(&(b.start.0, b.end.0, b.id)))
}
