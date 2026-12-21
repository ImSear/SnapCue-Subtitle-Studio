//! Safe subset of SubRip font attributes and ASS primary colour, size and face.
use std::fmt::Write;

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Font {
    rgb: Option<u32>,
    size: Option<u16>,
    face: Option<String>,
}

fn swap_red_blue(value: u32) -> u32 {
    ((value & 255) << 16) | (value & 0xff00) | ((value >> 16) & 255)
}

fn color(input: &str) -> Option<u32> {
    let s = input.strip_prefix('#').unwrap_or(input);
    if s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return u32::from_str_radix(s, 16).ok();
    }
    if input.starts_with('#') && s.len() == 3 && s.bytes().all(|c| c.is_ascii_hexdigit()) {
        let n = u32::from_str_radix(s, 16).ok()?;
        return Some((((n & 0xf00) << 8) | ((n & 0xf0) << 4) | (n & 0xf)) * 17);
    }
    Some(match input.to_ascii_lowercase().as_str() {
        "black" => 0,
        "white" => 0xffffff,
        "red" => 0xff0000,
        "blue" => 0x0000ff,
        "green" => 0x008000,
        "lime" => 0x00ff00,
        "yellow" => 0xffff00,
        "orange" => 0xffa500,
        "purple" => 0x800080,
        "magenta" | "fuchsia" => 0xff00ff,
        "aqua" | "cyan" => 0x00ffff,
        "gray" | "grey" => 0x808080,
        "silver" => 0xc0c0c0,
        "maroon" => 0x800000,
        "olive" => 0x808000,
        "teal" => 0x008080,
        "navy" => 0x000080,
        _ => return None,
    })
}

fn face(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || " .-_()".contains(c)))
    .then(|| value.to_owned())
}

fn size(value: &str) -> Option<u16> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|n| (1..=1000).contains(n))
}

impl Font {
    fn open(&self, mut attrs: &str) -> Option<Self> {
        if attrs.is_empty() || !attrs.starts_with(char::is_whitespace) {
            return None;
        }
        let mut next = self.clone();
        attrs = attrs.trim();
        if attrs.is_empty() {
            return None;
        }
        while !attrs.is_empty() {
            let (key, tail) = attrs.split_once('=')?;
            let tail = tail.trim_start();
            let (value, rest) = match tail.chars().next()? {
                quote @ ('"' | '\'') => tail[1..].split_once(quote)?,
                _ => tail.split_once(char::is_whitespace).unwrap_or((tail, "")),
            };
            match key.trim().to_ascii_lowercase().as_str() {
                "color" => next.rgb = Some(color(value.trim())?),
                "size" => next.size = Some(size(value.trim())?),
                "face" => next.face = Some(face(value.trim())?),
                _ => return None,
            }
            attrs = rest.trim_start();
        }
        Some(next)
    }

    fn delta(&self, prev: &Self, out: &mut String) {
        if self == prev {
            return;
        }
        out.push('{');
        if self.rgb != prev.rgb {
            out.push_str("\\c");
            if let Some(rgb) = self.rgb {
                let _ = write!(out, "&H{:06X}&", swap_red_blue(rgb));
            }
        }
        if self.size != prev.size {
            out.push_str("\\fs");
            if let Some(size) = self.size {
                let _ = write!(out, "{size}");
            }
        }
        if self.face != prev.face {
            out.push_str("\\fn");
            if let Some(name) = &self.face {
                out.push_str(name);
            }
        }
        out.push('}');
    }

    pub fn ass(&mut self, tag: &str) -> bool {
        if let Some(c) = tag.strip_prefix("1c").or_else(|| tag.strip_prefix('c')) {
            if c.is_empty() {
                self.rgb = None;
                return true;
            }
            let Some(hex) = c.strip_prefix("&H").or_else(|| c.strip_prefix("&h")) else {
                return false;
            };
            let hex = hex.strip_suffix('&').unwrap_or(hex);
            if hex.len() > 6 || hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return false;
            }
            self.rgb = u32::from_str_radix(hex, 16).ok().map(swap_red_blue);
            return true;
        }
        if let Some(s) = tag.strip_prefix("fs") {
            if s.is_empty() {
                self.size = None;
                return true;
            }
            if let Some(n) = size(s) {
                self.size = Some(n);
                return true;
            }
        }
        if let Some(s) = tag.strip_prefix("fn") {
            if s.is_empty() {
                self.face = None;
                return true;
            }
            if let Some(name) = face(s) {
                self.face = Some(name);
                return true;
            }
        }
        false
    }

    pub fn start(&self, out: &mut String) {
        if self == &Self::default() {
            return;
        }
        out.push_str("<font");
        if let Some(c) = self.rgb {
            let _ = write!(out, " color=\"#{c:06X}\"");
        }
        if let Some(s) = self.size {
            let _ = write!(out, " size=\"{s}\"");
        }
        if let Some(name) = &self.face {
            let _ = write!(out, " face=\"{name}\"");
        }
        out.push('>');
    }
    pub fn end(&self, out: &mut String) {
        if self != &Self::default() {
            out.push_str("</font>");
        }
    }
}

/// Font scope belongs to a whole cue, including hard line breaks.
#[derive(Default)]
pub(super) struct Scope {
    current: Font,
    previous: Vec<Option<Font>>,
}
impl Scope {
    pub fn consume(&mut self, input: &str, out: &mut String) -> Option<usize> {
        let rest = input.strip_prefix('<')?;
        if !(rest
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("font"))
            || rest
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("/font")))
        {
            return None;
        }
        let end = rest.find(['<', '>'])?;
        if rest.as_bytes()[end] != b'>' {
            return None;
        }
        let tag = &rest[..end];
        let next = if tag.trim_end().eq_ignore_ascii_case("/font") {
            self.previous.pop()??
        } else {
            let attrs = tag.strip_prefix("font").or_else(|| {
                tag.get(..4)?
                    .eq_ignore_ascii_case("font")
                    .then(|| &tag[4..])
            })?;
            let next = self.current.open(attrs);
            self.previous
                .push(next.as_ref().map(|_| self.current.clone()));
            next?
        };
        next.delta(&self.current, out);
        self.current = next;
        Some(end + 2)
    }
}
