//! Numeric ASS override tags and position at the start of the line: `\pos(x,y)`,
//! `\an`, `\fs`, `\fscx`, `\fscy`, `\fsp`, `\frz`, `\bord`, `\shad` and `\blur`. As in
//! `linecolor`, only the first `{...}` block that opens the text is touched; other tags
//! (including the `\t(...)` animations) are kept as they are.

/// Editable numeric tag of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    /// Alignment (1–9, numeric keypad layout).
    An,
    /// Font size.
    Fs,
    /// Width of the letters (% horizontal scale).
    Fscx,
    /// Height of the letters (% vertical scale).
    Fscy,
    /// Letter spacing.
    Fsp,
    /// Rotation around the Z axis (degrees).
    Frz,
    /// Border thickness.
    Bord,
    /// Shadow distance.
    Shad,
    /// Border blur.
    Blur,
}

impl Tag {
    pub const ALL: [Tag; 9] = [
        Tag::An,
        Tag::Fs,
        Tag::Fscx,
        Tag::Fscy,
        Tag::Fsp,
        Tag::Frz,
        Tag::Bord,
        Tag::Shad,
        Tag::Blur,
    ];

    /// ASS name of the tag (without the backslash).
    pub fn name(self) -> &'static str {
        match self {
            Tag::An => "an",
            Tag::Fs => "fs",
            Tag::Fscx => "fscx",
            Tag::Fscy => "fscy",
            Tag::Fsp => "fsp",
            Tag::Frz => "frz",
            Tag::Bord => "bord",
            Tag::Shad => "shad",
            Tag::Blur => "blur",
        }
    }

    fn matches(self, name: &str) -> bool {
        name == self.name() || (self == Tag::Frz && name == "fr")
    }
}

/// Recognized names, from longest to shortest (so that `fscx` wins over `fs`).
const KNOWN: [&str; 14] = [
    "fscx", "fscy", "xbord", "ybord", "bord", "shad", "blur", "move", "frz", "fsp", "pos", "an", "fr", "fs",
];

/// Splits `\name<value>` into (name, value) if the name is one of the recognized ones.
fn parse(tag: &str) -> Option<(&'static str, &str)> {
    let body = tag.trim_start_matches('\\');
    for name in KNOWN {
        if let Some(rest) = body.strip_prefix(name) {
            let ok = rest.is_empty()
                || rest.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.' || c == '(' || c == ' ');
            if ok {
                return Some((name, rest));
            }
        }
    }
    None
}

fn split_first_block(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('{')?;
    let end = rest.find('}')?;
    Some((&rest[..end], &rest[end + 1..]))
}

/// Splits the block into tags without breaking the ones that have parentheses.
fn split_tags(block: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for ch in block.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '\\' if depth == 0 => {
                if !current.is_empty() {
                    tags.push(std::mem::take(&mut current));
                }
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tags.push(current);
    }
    tags
}

fn rebuild(tags: &[String], rest: &str) -> String {
    if tags.is_empty() {
        rest.to_owned()
    } else {
        format!("{{{}}}{rest}", tags.concat())
    }
}

/// Applies `change` to the tags of the first block (creates the block if it is missing and there is a new tag).
fn edit(text: &str, remove: impl Fn(&str) -> bool, add: Option<String>) -> String {
    match split_first_block(text) {
        Some((block, rest)) => {
            let mut tags: Vec<String> = split_tags(block)
                .into_iter()
                .filter(|tag| !parse(tag).is_some_and(|(name, _)| remove(name)))
                .collect();
            if let Some(tag) = add {
                tags.push(tag);
            }
            rebuild(&tags, rest)
        }
        None => match add {
            Some(tag) => format!("{{{tag}}}{text}"),
            None => text.to_owned(),
        },
    }
}

fn format_number(value: f32) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.2}").trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Numeric value of the tag in the first block.
pub fn read(text: &str, tag: Tag) -> Option<f32> {
    let (block, _) = split_first_block(text)?;
    let mut found = None;
    for t in split_tags(block) {
        if let Some((name, value)) = parse(&t) {
            if tag.matches(name) && !value.starts_with('(') {
                found = value.trim().parse::<f32>().ok().or(found);
            }
        }
    }
    found
}

/// Sets the value of the tag (replaces the previous one).
pub fn set(text: &str, tag: Tag, value: f32) -> String {
    edit(text, |name| tag.matches(name), Some(format!("\\{}{}", tag.name(), format_number(value))))
}

/// Removes the tag (back to the style's value).
pub fn clear(text: &str, tag: Tag) -> String {
    edit(text, |name| tag.matches(name), None)
}

/// `\pos(x,y)` position from the first block.
pub fn read_pos(text: &str) -> Option<(f32, f32)> {
    let (block, _) = split_first_block(text)?;
    for t in split_tags(block) {
        if let Some(("pos", args)) = parse(&t) {
            let inner = args.trim().trim_start_matches('(').trim_end_matches(')');
            let mut parts = inner.split(',');
            let x = parts.next()?.trim().parse::<f32>().ok()?;
            let y = parts.next()?.trim().parse::<f32>().ok()?;
            return Some((x, y));
        }
    }
    None
}

/// Sets `\pos(x,y)` (and removes a `\move`, which would override the position).
pub fn set_pos(text: &str, x: f32, y: f32) -> String {
    edit(
        text,
        |name| name == "pos" || name == "move",
        Some(format!("\\pos({},{})", format_number(x), format_number(y))),
    )
}

/// Removes `\pos` (back to the style's position).
pub fn clear_pos(text: &str) -> String {
    edit(text, |name| name == "pos", None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_read_numbers_without_confusing_similar_names() {
        let mut text = "Hola".to_owned();
        text = set(&text, Tag::Fs, 60.0);
        text = set(&text, Tag::Fscx, 120.0);
        text = set(&text, Tag::Fscy, 80.5);
        assert_eq!(read(&text, Tag::Fs), Some(60.0));
        assert_eq!(read(&text, Tag::Fscx), Some(120.0));
        assert_eq!(read(&text, Tag::Fscy), Some(80.5));
        assert_eq!(read(&text, Tag::Fsp), None);
        assert!(text.ends_with("}Hola"), "{text}");
        // Changing a value does not duplicate the tag or touch the others.
        let text = set(&text, Tag::Fs, 72.0);
        assert_eq!(read(&text, Tag::Fs), Some(72.0));
        assert_eq!(read(&text, Tag::Fscx), Some(120.0));
        assert_eq!(text.matches("\\fs72").count(), 1);
    }

    #[test]
    fn frz_accepts_the_short_alias_and_clear_removes_it() {
        let text = "{\\fr15\\b1}x";
        assert_eq!(read(text, Tag::Frz), Some(15.0));
        let out = set(text, Tag::Frz, -3.5);
        assert_eq!(out, "{\\b1\\frz-3.5}x");
        assert_eq!(clear(&out, Tag::Frz), "{\\b1}x");
        assert_eq!(clear("{\\frz1}x", Tag::Frz), "x");
    }

    #[test]
    fn pos_is_read_written_and_replaces_move() {
        let text = "{\\an8\\pos(100,50)}Hola";
        assert_eq!(read_pos(text), Some((100.0, 50.0)));
        assert_eq!(read(text, Tag::An), Some(8.0));
        let moved = set_pos(text, 12.5, 40.0);
        assert_eq!(read_pos(&moved), Some((12.5, 40.0)));
        assert_eq!(moved.matches("\\pos").count(), 1);
        assert!(moved.contains("\\an8"));
        let with_move = "{\\move(0,0,10,10)}x";
        let out = set_pos(with_move, 5.0, 6.0);
        assert!(!out.contains("\\move"), "{out}");
        assert_eq!(clear_pos(&out), "x");
    }

    #[test]
    fn animations_and_unknown_tags_survive() {
        let text = "{\\t(0,100,\\fs80)\\i1\\fs50}Hola";
        assert_eq!(read(text, Tag::Fs), Some(50.0));
        let out = set(text, Tag::Fs, 60.0);
        assert!(out.contains("\\t(0,100,\\fs80)"), "{out}");
        assert!(out.contains("\\i1"));
        assert_eq!(read(&out, Tag::Fs), Some(60.0));
    }

    #[test]
    fn only_the_leading_block_is_touched() {
        let text = "Hola {\\fs10}mundo";
        let out = set(text, Tag::Fs, 30.0);
        assert_eq!(out, "{\\fs30}Hola {\\fs10}mundo");
        assert_eq!(read(text, Tag::Fs), None);
    }
}
