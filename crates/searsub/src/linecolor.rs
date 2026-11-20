//! Per-line colors through ASS override tags at the start of the text:
//! `\1c` (text), `\2c` (karaoke), `\3c` (outline) and `\4c` (shadow), in the format
//! `&HBBGGRR&`. Only the first `{...}` block that opens the line is touched; the rest of
//! tags (including the `\t(...)` animations) are kept as they are.

use crate::{t};
/// Which color of the line is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSlot {
    Primary,
    Secondary,
    Outline,
    Shadow,
}

impl ColorSlot {
    pub const ALL: [ColorSlot; 4] = [
        ColorSlot::Primary,
        ColorSlot::Outline,
        ColorSlot::Shadow,
        ColorSlot::Secondary,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ColorSlot::Primary => t!("Texto"),
            ColorSlot::Secondary => "Karaoke",
            ColorSlot::Outline => t!("Borde"),
            ColorSlot::Shadow => t!("Sombra"),
        }
    }

    /// Main ASS tag (`1c`, `2c`, `3c`, `4c`).
    fn tag(self) -> &'static str {
        match self {
            ColorSlot::Primary => "1c",
            ColorSlot::Secondary => "2c",
            ColorSlot::Outline => "3c",
            ColorSlot::Shadow => "4c",
        }
    }

    /// Does the tag `name` (without the backslash) set this color? (`c` is an alias of `1c`.)
    fn matches(self, name: &str) -> bool {
        name == self.tag() || (self == ColorSlot::Primary && name == "c")
    }
}

/// Splits `text` into the first override block (content without braces) and the rest.
fn split_first_block(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('{')?;
    let end = rest.find('}')?;
    Some((&rest[..end], &rest[end + 1..]))
}

/// Splits the content of a block into tags (each one starts with `\`),
/// without breaking the ones with parentheses, such as `\t(0,100,\1c&H0000FF&)`.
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
        if ch == '\\' && depth == 0 {
            current.push('\\');
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tags.push(current);
    }
    tags
}

/// Name and value of a `\1c&HBBGGRR&` tag (without the backslash).
fn tag_name_and_value(tag: &str) -> (&str, &str) {
    let body = tag.trim_start_matches('\\');
    let split = body.find(|c: char| c == '&' || c == '(').unwrap_or(body.len());
    (&body[..split], &body[split..])
}

fn parse_bgr(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().trim_start_matches('&').trim_start_matches(['H', 'h']).trim_end_matches('&');
    let hex = if hex.len() > 6 { &hex[hex.len() - 6..] } else { hex };
    let v = u32::from_str_radix(hex, 16).ok()?;
    // &HBBGGRR → [r, g, b]
    Some([v as u8, (v >> 8) as u8, (v >> 16) as u8])
}

/// Line color for `slot`, if the first block sets it.
pub fn read(text: &str, slot: ColorSlot) -> Option<[u8; 3]> {
    let (block, _) = split_first_block(text)?;
    let mut found = None;
    for tag in split_tags(block) {
        let (name, value) = tag_name_and_value(&tag);
        if slot.matches(name) && !value.starts_with('(') {
            found = parse_bgr(value).or(found);
        }
    }
    found
}

/// Rebuilds the text with the first block `tags` (or without it if it ends up empty).
fn rebuild(tags: &[String], rest: &str) -> String {
    if tags.is_empty() {
        rest.to_owned()
    } else {
        format!("{{{}}}{rest}", tags.concat())
    }
}

/// Sets the color `rgb` of `slot` in the first block (creates it if needed).
pub fn set(text: &str, slot: ColorSlot, rgb: [u8; 3]) -> String {
    let new_tag = format!("\\{}&H{:02X}{:02X}{:02X}&", slot.tag(), rgb[2], rgb[1], rgb[0]);
    match split_first_block(text) {
        Some((block, rest)) => {
            let mut tags: Vec<String> = split_tags(block)
                .into_iter()
                .filter(|tag| !slot.matches(tag_name_and_value(tag).0))
                .collect();
            tags.push(new_tag);
            rebuild(&tags, rest)
        }
        None => format!("{{{new_tag}}}{text}"),
    }
}

/// Removes the own color of `slot` (back to the style's color).
pub fn clear(text: &str, slot: ColorSlot) -> String {
    match split_first_block(text) {
        Some((block, rest)) => {
            let tags: Vec<String> = split_tags(block)
                .into_iter()
                .filter(|tag| !slot.matches(tag_name_and_value(tag).0))
                .collect();
            rebuild(&tags, rest)
        }
        None => text.to_owned(),
    }
}

/// Removes the four own colors of the line.
pub fn clear_all(text: &str) -> String {
    ColorSlot::ALL
        .into_iter()
        .fold(text.to_owned(), |acc, slot| clear(&acc, slot))
}

/// Result of colouring part of a line: the new text and where the coloured part is now (char indices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeEdit {
    pub text: String,
    pub select: (usize, usize),
}

/// For every char of `chars`, whether it belongs to an override block (`{...}`, braces included). An unclosed `{`
/// is literal text, like libass draws it.
fn block_mask(chars: &[char]) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '{' {
            if let Some(close) = chars[index..].iter().position(|c| *c == '}') {
                for flag in &mut mask[index..=index + close] {
                    *flag = true;
                }
                index += close + 1;
                continue;
            }
        }
        index += 1;
    }
    mask
}

/// The colour of `slot` in effect just before char `at`: the last own colour set by any tag before it (`None` = the
/// style's colour, also after a bare `\1c` reset).
fn colour_in_effect(chars: &[char], mask: &[bool], slot: ColorSlot, at: usize) -> Option<[u8; 3]> {
    let mut found = None;
    let mut index = 0;
    while index < at.min(chars.len()) {
        if mask[index] && chars[index] == '{' {
            let close = (index..chars.len()).find(|i| chars[*i] == '}').unwrap_or(chars.len() - 1);
            let block: String = chars[index + 1..close].iter().collect();
            for tag in split_tags(&block) {
                let (name, value) = tag_name_and_value(&tag);
                if slot.matches(name) && !value.starts_with('(') {
                    found = parse_bgr(value);
                }
            }
            index = close + 1;
        } else {
            index += 1;
        }
    }
    found
}

/// Removes every tag of `slot` from the override blocks inside `chars` (dropping blocks left empty).
fn without_slot_tags(chars: &[char], slot: ColorSlot) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '{' {
            if let Some(close) = chars[index..].iter().position(|c| *c == '}') {
                let block: String = chars[index + 1..index + close].iter().collect();
                let kept: Vec<String> = split_tags(&block)
                    .into_iter()
                    .filter(|tag| !slot.matches(tag_name_and_value(tag).0))
                    .collect();
                if !kept.is_empty() {
                    out.push('{');
                    out.push_str(&kept.concat());
                    out.push('}');
                }
                index += close + 1;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Colours only the part `[start, end)` (char indices of the raw text, tags included) with `rgb` for `slot`, and gives
/// the rest back the colour it had: `{\1c&H…&}part{\1c&H<before>&}` where `<before>` is the colour in effect at the end
/// of the part (an own colour set earlier in the line) or, when there is none, a bare `\1c` that goes back to the
/// style's colour. A selection that starts or ends inside a `{...}` block is trimmed to the visible text. When the part
/// is the whole visible text the line's own colour is set instead. `None` if nothing visible is selected.
pub fn set_range(text: &str, slot: ColorSlot, rgb: [u8; 3], start: usize, end: usize) -> Option<RangeEdit> {
    let chars: Vec<char> = text.chars().collect();
    let mask = block_mask(&chars);
    let (mut a, mut b) = (start.min(end).min(chars.len()), start.max(end).min(chars.len()));
    // Trim to the visible text: a start inside a block moves past it, an end inside a block moves before it.
    while a < b && mask[a] {
        a += 1;
    }
    while b > a && mask[b - 1] {
        b -= 1;
    }
    if a >= b {
        return None;
    }
    let first_visible = mask.iter().position(|inside| !inside).unwrap_or(chars.len());
    let last_visible = mask.iter().rposition(|inside| !inside).map_or(0, |i| i + 1);
    if a <= first_visible && b >= last_visible {
        // The whole text: the line's own colour, as before.
        let out = set(text, slot, rgb);
        let delta = out.chars().count() as isize - chars.len() as isize;
        let shift = |index: usize| (index as isize + delta).max(0) as usize;
        return Some(RangeEdit { text: out, select: (shift(a), shift(b)) });
    }
    let open = format!("{{\\{}&H{:02X}{:02X}{:02X}&}}", slot.tag(), rgb[2], rgb[1], rgb[0]);
    let inner = without_slot_tags(&chars[a..b], slot);
    let before = colour_in_effect(&chars, &mask, slot, b);
    let has_text_after = mask[b..].iter().any(|inside| !inside);
    let restore = if !has_text_after {
        String::new()
    } else {
        match before {
            Some(c) => format!("{{\\{}&H{:02X}{:02X}{:02X}&}}", slot.tag(), c[2], c[1], c[0]),
            None => format!("{{\\{}}}", slot.tag()),
        }
    };
    let head: String = chars[..a].iter().collect();
    let tail: String = chars[b..].iter().collect();
    let select_start = head.chars().count() + open.chars().count();
    let select_end = select_start + inner.chars().count();
    Some(RangeEdit { text: format!("{head}{open}{inner}{restore}{tail}"), select: (select_start, select_end) })
}

