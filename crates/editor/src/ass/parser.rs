use snapcue_contracts::AssSection;
pub struct RawAss {
    pub sections: Vec<AssSection>,
    pub event_format: Vec<String>,
    pub ssa: bool,
}
pub fn split_sections(text: &str) -> RawAss {
    let mut sections: Vec<AssSection> = Vec::new();
    let mut cur: Option<AssSection> = None;
    let mut ssa = true;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').to_string();
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if let Some(c) = cur.take() {
                if c.name.eq_ignore_ascii_case("V4+ Styles") {
                    ssa = false;
                }
                sections.push(c);
            }
            let name = t[1..t.len() - 1].trim().to_string();
            cur = Some(AssSection {
                name,
                lines: Vec::new(),
            });
        } else if let Some(ref mut c) = cur {
            c.lines.push(line);
        }
    }
    if let Some(c) = cur {
        if c.name.eq_ignore_ascii_case("V4+ Styles") {
            ssa = false;
        }
        sections.push(c);
    }
    let mut event_format = Vec::new();
    for s in &sections {
        if s.name.eq_ignore_ascii_case("Events") {
            for l in &s.lines {
                if let Some(rest) = l.strip_prefix("Format:") {
                    event_format = rest
                        .split(',')
                        .map(|x| x.trim().to_string())
                        .collect();
                    break;
                }
            }
        }
    }
    if event_format.is_empty() {
        event_format = "Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"
            .split(',')
            .map(|x| x.trim().to_string())
            .collect();
    }
    RawAss {
        sections,
        event_format,
        ssa,
    }
}
