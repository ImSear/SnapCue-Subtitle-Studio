//! ASS override tags (`{\pos(10,20)\t(0,500,\fscx120)}`) as structure: all visual tags of a line are read,
//! edited by type and written back **preserving byte for byte everything that is not touched** (each tag
//! keeps its original text until it is modified). Pure logic: used by the visual tools, the properties
//! panel, the resampler and
//! the animation engine.

use crate::core::style_model::{AssColor, StyleDef, fmt_f, format_ass_override, parse_ass_color};

/// Clip shape.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipShape {
    Rect(f32, f32, f32, f32),
    /// Vector drawing (`m 0 0 l 10 0 …`) as is.
    Vector(String),
}

/// Karaoke variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KKind {
    K,
    Kf,
    Ko,
    Kt,
}

/// An override tag.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    An(u8),
    /// Old alignment (`\a`).
    A(u8),
    Pos(f32, f32),
    Move { x1: f32, y1: f32, x2: f32, y2: f32, t: Option<(i32, i32)> },
    Org(f32, f32),
    Fad(i32, i32),
    Fade { a1: u8, a2: u8, a3: u8, t1: i32, t2: i32, t3: i32, t4: i32 },
    Frx(f32),
    Fry(f32),
    Frz(f32),
    Fax(f32),
    Fay(f32),
    Fscx(f32),
    Fscy(f32),
    /// Scale of both axes (`\fsc`).
    Fsc(f32),
    Fs(f32),
    Fsp(f32),
    Fn(String),
    B(i32),
    I(bool),
    U(bool),
    S(bool),
    Bord(f32),
    Xbord(f32),
    Ybord(f32),
    Shad(f32),
    Xshad(f32),
    Yshad(f32),
    Blur(f32),
    Be(f32),
    /// `\1c`…`\4c` (the slot is 1–4).
    Color(u8, AssColor),
    /// `\alpha` (slot 0 = all) or `\1a`…`\4a`.
    Alpha(u8, u8),
    Clip { inverse: bool, shape: ClipShape, scale: Option<i32> },
    K { kind: KKind, cs: i32 },
    Q(u8),
    /// `\r` or `\rStyle`.
    R(Option<String>),
    Fe(i32),
    /// Drawing mode (`\p0` turns it off).
    P(i32),
    /// `\t([t1,t2,][accel,]tags)`.
    T { t1: Option<i32>, t2: Option<i32>, accel: Option<f32>, tags: Vec<Item> },
    /// Text without a slash inside the braces (comment).
    Comment(String),
    /// Anything not understood, kept as is (with its slash).
    Unknown(String),
}

/// Tag type, for searching, replacing and removing regardless of value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagKind {
    An,
    A,
    Pos,
    Move,
    Org,
    Fad,
    Fade,
    Frx,
    Fry,
    Frz,
    Fax,
    Fay,
    Fscx,
    Fscy,
    Fsc,
    Fs,
    Fsp,
    Fn,
    B,
    I,
    U,
    S,
    Bord,
    Xbord,
    Ybord,
    Shad,
    Xshad,
    Yshad,
    Blur,
    Be,
    Color(u8),
    Alpha(u8),
    Clip,
    K,
    Q,
    R,
    Fe,
    P,
    T,
    Comment,
    Unknown,
}

impl Tag {
    pub fn kind(&self) -> TagKind {
        match self {
            Tag::An(_) => TagKind::An,
            Tag::A(_) => TagKind::A,
            Tag::Pos(..) => TagKind::Pos,
            Tag::Move { .. } => TagKind::Move,
            Tag::Org(..) => TagKind::Org,
            Tag::Fad(..) => TagKind::Fad,
            Tag::Fade { .. } => TagKind::Fade,
            Tag::Frx(_) => TagKind::Frx,
            Tag::Fry(_) => TagKind::Fry,
            Tag::Frz(_) => TagKind::Frz,
            Tag::Fax(_) => TagKind::Fax,
            Tag::Fay(_) => TagKind::Fay,
            Tag::Fscx(_) => TagKind::Fscx,
            Tag::Fscy(_) => TagKind::Fscy,
            Tag::Fsc(_) => TagKind::Fsc,
            Tag::Fs(_) => TagKind::Fs,
            Tag::Fsp(_) => TagKind::Fsp,
            Tag::Fn(_) => TagKind::Fn,
            Tag::B(_) => TagKind::B,
            Tag::I(_) => TagKind::I,
            Tag::U(_) => TagKind::U,
            Tag::S(_) => TagKind::S,
            Tag::Bord(_) => TagKind::Bord,
            Tag::Xbord(_) => TagKind::Xbord,
            Tag::Ybord(_) => TagKind::Ybord,
            Tag::Shad(_) => TagKind::Shad,
            Tag::Xshad(_) => TagKind::Xshad,
            Tag::Yshad(_) => TagKind::Yshad,
            Tag::Blur(_) => TagKind::Blur,
            Tag::Be(_) => TagKind::Be,
            Tag::Color(slot, _) => TagKind::Color(*slot),
            Tag::Alpha(slot, _) => TagKind::Alpha(*slot),
            Tag::Clip { .. } => TagKind::Clip,
            Tag::K { .. } => TagKind::K,
            Tag::Q(_) => TagKind::Q,
            Tag::R(_) => TagKind::R,
            Tag::Fe(_) => TagKind::Fe,
            Tag::P(_) => TagKind::P,
            Tag::T { .. } => TagKind::T,
            Tag::Comment(_) => TagKind::Comment,
            Tag::Unknown(_) => TagKind::Unknown,
        }
    }

    /// Canonical writing (with its slash; comments without it).
    pub fn render(&self) -> String {
        let n = fmt_num;
        let flag = |v: bool| if v { 1 } else { 0 };
        match self {
            Tag::An(v) => format!("\\an{v}"),
            Tag::A(v) => format!("\\a{v}"),
            Tag::Pos(x, y) => format!("\\pos({},{})", n(*x), n(*y)),
            Tag::Move { x1, y1, x2, y2, t } => match t {
                Some((a, b)) => format!("\\move({},{},{},{},{a},{b})", n(*x1), n(*y1), n(*x2), n(*y2)),
                None => format!("\\move({},{},{},{})", n(*x1), n(*y1), n(*x2), n(*y2)),
            },
            Tag::Org(x, y) => format!("\\org({},{})", n(*x), n(*y)),
            Tag::Fad(a, b) => format!("\\fad({a},{b})"),
            Tag::Fade { a1, a2, a3, t1, t2, t3, t4 } => format!("\\fade({a1},{a2},{a3},{t1},{t2},{t3},{t4})"),
            Tag::Frx(v) => format!("\\frx{}", n(*v)),
            Tag::Fry(v) => format!("\\fry{}", n(*v)),
            Tag::Frz(v) => format!("\\frz{}", n(*v)),
            Tag::Fax(v) => format!("\\fax{}", n(*v)),
            Tag::Fay(v) => format!("\\fay{}", n(*v)),
            Tag::Fscx(v) => format!("\\fscx{}", n(*v)),
            Tag::Fscy(v) => format!("\\fscy{}", n(*v)),
            Tag::Fsc(v) => format!("\\fsc{}", n(*v)),
            Tag::Fs(v) => format!("\\fs{}", n(*v)),
            Tag::Fsp(v) => format!("\\fsp{}", n(*v)),
            Tag::Fn(name) => format!("\\fn{name}"),
            Tag::B(v) => format!("\\b{v}"),
            Tag::I(v) => format!("\\i{}", flag(*v)),
            Tag::U(v) => format!("\\u{}", flag(*v)),
            Tag::S(v) => format!("\\s{}", flag(*v)),
            Tag::Bord(v) => format!("\\bord{}", n(*v)),
            Tag::Xbord(v) => format!("\\xbord{}", n(*v)),
            Tag::Ybord(v) => format!("\\ybord{}", n(*v)),
            Tag::Shad(v) => format!("\\shad{}", n(*v)),
            Tag::Xshad(v) => format!("\\xshad{}", n(*v)),
            Tag::Yshad(v) => format!("\\yshad{}", n(*v)),
            Tag::Blur(v) => format!("\\blur{}", n(*v)),
            Tag::Be(v) => format!("\\be{}", n(*v)),
            Tag::Color(slot, c) => format!("\\{slot}c{}", format_ass_override(*c)),
            Tag::Alpha(0, a) => format!("\\alpha&H{a:02X}&"),
            Tag::Alpha(slot, a) => format!("\\{slot}a&H{a:02X}&"),
            Tag::Clip { inverse, shape, scale } => {
                let name = if *inverse { "iclip" } else { "clip" };
                match shape {
                    ClipShape::Rect(a, b, c, d) => format!("\\{name}({},{},{},{})", n(*a), n(*b), n(*c), n(*d)),
                    ClipShape::Vector(path) => match scale {
                        Some(s) => format!("\\{name}({s},{path})"),
                        None => format!("\\{name}({path})"),
                    },
                }
            }
            Tag::K { kind, cs } => {
                let name = match kind {
                    KKind::K => "k",
                    KKind::Kf => "kf",
                    KKind::Ko => "ko",
                    KKind::Kt => "kt",
                };
                format!("\\{name}{cs}")
            }
            Tag::Q(v) => format!("\\q{v}"),
            Tag::R(None) => "\\r".to_owned(),
            Tag::R(Some(style)) => format!("\\r{style}"),
            Tag::Fe(v) => format!("\\fe{v}"),
            Tag::P(v) => format!("\\p{v}"),
            Tag::T { t1, t2, accel, tags } => {
                let mut args = String::new();
                if let (Some(a), Some(b)) = (t1, t2) {
                    args.push_str(&format!("{a},{b},"));
                }
                if let Some(acc) = accel {
                    args.push_str(&format!("{},", n(*acc)));
                }
                let inner: String = tags.iter().map(Item::text).collect();
                format!("\\t({args}{inner})")
            }
            Tag::Comment(text) => text.clone(),
            Tag::Unknown(raw) => raw.clone(),
        }
    }
}

/// Number with no extra trailing zeros and at most 3 decimals.
pub fn fmt_num(value: f32) -> String {
    fmt_f(value)
}

/// A tag with its original text: while untouched, it is written the same way it came in.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub tag: Tag,
    raw: Option<String>,
}

impl Item {
    /// New tag (it will be written in canonical form).
    pub fn new(tag: Tag) -> Self {
        Self { tag, raw: None }
    }

    /// Tag text as it will be written.
    pub fn text(&self) -> String {
        self.raw.clone().unwrap_or_else(|| self.tag.render())
    }

    /// Modifies the tag and forgets the original text.
    pub fn edit(&mut self, f: impl FnOnce(&mut Tag)) {
        f(&mut self.tag);
        self.raw = None;
    }
}

/// Piece of a line: visible text or a `{…}` block.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Text(String),
    Tags(Vec<Item>),
}

/// Decomposed dialogue line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Line {
    pub pieces: Vec<Piece>,
}

const NAMES: &[&str] = &[
    "xbord", "ybord", "xshad", "yshad", "fscx", "fscy", "alpha", "iclip", "blur", "bord", "shad", "move", "clip", "fade", "fsp",
    "frx", "fry", "frz", "fax", "fay", "fad", "pos", "org", "1c", "2c", "3c", "4c", "1a", "2a", "3a", "4a", "kf", "ko", "kt", "an",
    "be", "fn", "fr", "fs", "fe", "fsc", "c", "a", "b", "i", "u", "s", "k", "K", "q", "r", "t", "p",
];

fn longest_name(s: &str) -> Option<&'static str> {
    NAMES.iter().copied().filter(|n| s.starts_with(n)).max_by_key(|n| n.len())
}

/// Splits `text` into tags at the top-level slashes (slashes inside parentheses do not count).
fn split_top_level(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for ch in text.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            '\\' if depth == 0 => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn num(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn int(s: &str) -> Option<i32> {
    s.trim().parse::<i32>().ok().or_else(|| num(s).map(|v| v.round() as i32))
}

/// Arguments in parentheses of `\pos(…)`, etc. (`None` if the parentheses are missing).
fn paren_args(arg: &str) -> Option<&str> {
    let arg = arg.trim_end();
    arg.strip_prefix('(')?.strip_suffix(')')
}

fn parse_tag(tag_text: &str) -> Tag {
    let raw = format!("\\{tag_text}");
    let Some(name) = longest_name(tag_text) else {
        return Tag::Unknown(raw);
    };
    let arg = &tag_text[name.len()..];
    let unknown = || Tag::Unknown(raw.clone());
    let f = |a: &str| num(a);
    match name {
        "an" => int(arg).map(|v| Tag::An(v.clamp(0, 255) as u8)).unwrap_or_else(unknown),
        "a" => int(arg).map(|v| Tag::A(v.clamp(0, 255) as u8)).unwrap_or_else(unknown),
        "pos" | "org" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let v: Vec<Option<f32>> = inner.split(',').map(f).collect();
            match v.as_slice() {
                [Some(x), Some(y)] if name == "pos" => Tag::Pos(*x, *y),
                [Some(x), Some(y)] => Tag::Org(*x, *y),
                _ => unknown(),
            }
        }
        "move" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let v: Vec<&str> = inner.split(',').collect();
            let nums: Vec<Option<f32>> = v.iter().map(|a| f(a)).collect();
            match nums.as_slice() {
                [Some(x1), Some(y1), Some(x2), Some(y2)] => Tag::Move { x1: *x1, y1: *y1, x2: *x2, y2: *y2, t: None },
                [Some(x1), Some(y1), Some(x2), Some(y2), Some(t1), Some(t2)] => Tag::Move {
                    x1: *x1,
                    y1: *y1,
                    x2: *x2,
                    y2: *y2,
                    t: Some((t1.round() as i32, t2.round() as i32)),
                },
                _ => unknown(),
            }
        }
        "fad" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let v: Vec<Option<i32>> = inner.split(',').map(int).collect();
            match v.as_slice() {
                [Some(a), Some(b)] => Tag::Fad(*a, *b),
                _ => unknown(),
            }
        }
        "fade" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let v: Vec<Option<i32>> = inner.split(',').map(int).collect();
            match v.as_slice() {
                [Some(a1), Some(a2), Some(a3), Some(t1), Some(t2), Some(t3), Some(t4)] => Tag::Fade {
                    a1: (*a1).clamp(0, 255) as u8,
                    a2: (*a2).clamp(0, 255) as u8,
                    a3: (*a3).clamp(0, 255) as u8,
                    t1: *t1,
                    t2: *t2,
                    t3: *t3,
                    t4: *t4,
                },
                _ => unknown(),
            }
        }
        "frx" | "fry" | "frz" | "fr" | "fax" | "fay" | "fscx" | "fscy" | "fsc" | "fs" | "fsp" | "bord" | "xbord" | "ybord"
        | "shad" | "xshad" | "yshad" | "blur" | "be" => {
            let Some(v) = f(arg) else { return unknown() };
            match name {
                "frx" => Tag::Frx(v),
                "fry" => Tag::Fry(v),
                "frz" | "fr" => Tag::Frz(v),
                "fax" => Tag::Fax(v),
                "fay" => Tag::Fay(v),
                "fscx" => Tag::Fscx(v),
                "fscy" => Tag::Fscy(v),
                "fsc" => Tag::Fsc(v),
                "fs" => Tag::Fs(v),
                "fsp" => Tag::Fsp(v),
                "bord" => Tag::Bord(v),
                "xbord" => Tag::Xbord(v),
                "ybord" => Tag::Ybord(v),
                "shad" => Tag::Shad(v),
                "xshad" => Tag::Xshad(v),
                "yshad" => Tag::Yshad(v),
                "blur" => Tag::Blur(v),
                _ => Tag::Be(v),
            }
        }
        "fn" => Tag::Fn(arg.to_owned()),
        "b" => int(arg).map(Tag::B).unwrap_or_else(unknown),
        "i" | "u" | "s" => match int(arg) {
            Some(v) => match name {
                "i" => Tag::I(v != 0),
                "u" => Tag::U(v != 0),
                _ => Tag::S(v != 0),
            },
            None => unknown(),
        },
        "1c" | "2c" | "3c" | "4c" | "c" => {
            let slot = if name == "c" { 1 } else { name.as_bytes()[0] - b'0' };
            match parse_ass_color(arg) {
                Some(c) => Tag::Color(slot, AssColor { a: 0, ..c }),
                None => unknown(),
            }
        }
        "alpha" | "1a" | "2a" | "3a" | "4a" => {
            let slot = if name == "alpha" { 0 } else { name.as_bytes()[0] - b'0' };
            match parse_ass_color(arg) {
                // The value `&HAA&` is read as the low byte.
                Some(c) => Tag::Alpha(slot, c.r),
                None => unknown(),
            }
        }
        "clip" | "iclip" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let parts: Vec<&str> = inner.split(',').collect();
            let rect: Vec<Option<f32>> = parts.iter().map(|a| f(a)).collect();
            let inverse = name == "iclip";
            if let [Some(a), Some(b), Some(c), Some(d)] = rect.as_slice() {
                return Tag::Clip { inverse, shape: ClipShape::Rect(*a, *b, *c, *d), scale: None };
            }
            // Vector: `[scale,] m … l …`
            let trimmed = inner.trim();
            if let Some((first, rest)) = trimmed.split_once(',') {
                if let Ok(scale) = first.trim().parse::<i32>() {
                    return Tag::Clip { inverse, shape: ClipShape::Vector(rest.trim().to_owned()), scale: Some(scale) };
                }
            }
            Tag::Clip { inverse, shape: ClipShape::Vector(trimmed.to_owned()), scale: None }
        }
        "k" | "K" | "kf" | "ko" | "kt" => {
            let kind = match name {
                "k" => KKind::K,
                "ko" => KKind::Ko,
                "kt" => KKind::Kt,
                _ => KKind::Kf,
            };
            match int(arg) {
                Some(cs) => Tag::K { kind, cs },
                None => unknown(),
            }
        }
        "q" => int(arg).map(|v| Tag::Q(v.clamp(0, 255) as u8)).unwrap_or_else(unknown),
        "r" => Tag::R((!arg.is_empty()).then(|| arg.to_owned())),
        "fe" => int(arg).map(Tag::Fe).unwrap_or_else(unknown),
        "p" => int(arg).map(Tag::P).unwrap_or_else(unknown),
        "t" => {
            let Some(inner) = paren_args(arg) else { return unknown() };
            let (numeric, tags_text) = match inner.find('\\') {
                Some(at) => (&inner[..at], &inner[at..]),
                None => (inner, ""),
            };
            let nums: Vec<Option<f32>> = numeric.split(',').map(str::trim).filter(|s| !s.is_empty()).map(f).collect();
            if nums.iter().any(Option::is_none) {
                return unknown();
            }
            let nums: Vec<f32> = nums.into_iter().flatten().collect();
            let (t1, t2, accel) = match nums.as_slice() {
                [] => (None, None, None),
                [accel] => (None, None, Some(*accel)),
                [t1, t2] => (Some(t1.round() as i32), Some(t2.round() as i32), None),
                [t1, t2, accel] => (Some(t1.round() as i32), Some(t2.round() as i32), Some(*accel)),
                _ => return unknown(),
            };
            Tag::T { t1, t2, accel, tags: parse_items(tags_text) }
        }
        _ => unknown(),
    }
}

/// Tags of a block (without braces). The text before the first slash is a comment.
fn parse_items(content: &str) -> Vec<Item> {
    let mut out = Vec::new();
    for chunk in split_top_level(content) {
        match chunk.strip_prefix('\\') {
            Some(tag_text) => out.push(Item { tag: parse_tag(tag_text), raw: Some(chunk.clone()) }),
            None => out.push(Item { tag: Tag::Comment(chunk.clone()), raw: Some(chunk) }),
        }
    }
    out
}

/// Decomposes the dialogue text.
pub fn parse(text: &str) -> Line {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('{') {
            None => {
                pieces.push(Piece::Text(rest.to_owned()));
                break;
            }
            Some(open) => {
                if open > 0 {
                    pieces.push(Piece::Text(rest[..open].to_owned()));
                }
                let after = &rest[open + 1..];
                match after.find('}') {
                    Some(close) => {
                        pieces.push(Piece::Tags(parse_items(&after[..close])));
                        rest = &after[close + 1..];
                    }
                    None => {
                        // Unclosed brace: the rest is text.
                        pieces.push(Piece::Text(rest[open..].to_owned()));
                        break;
                    }
                }
            }
        }
    }
    Line { pieces }
}

/// Rewrites the line.
pub fn render(line: &Line) -> String {
    line.render()
}

/// Unit in which the text is split for karaoke and per-character effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyllableUnit {
    Char,
    Word,
    /// Separated by `|` in the text.
    Manual,
}

fn is_drawing(items: &[Item], current: i32) -> i32 {
    let mut mode = current;
    for item in items {
        if let Tag::P(v) = item.tag {
            mode = v;
        }
    }
    mode
}

impl Line {
    pub fn render(&self) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(t) => out.push_str(t),
                Piece::Tags(items) => {
                    out.push('{');
                    for item in items {
                        out.push_str(&item.text());
                    }
                    out.push('}');
                }
            }
        }
        out
    }

    /// Initial block (if the line starts with `{…}`).
    pub fn leading(&self) -> Option<&Vec<Item>> {
        match self.pieces.first() {
            Some(Piece::Tags(items)) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn leading_mut(&mut self) -> &mut Vec<Item> {
        if !matches!(self.pieces.first(), Some(Piece::Tags(_))) {
            self.pieces.insert(0, Piece::Tags(Vec::new()));
        }
        match self.pieces.first_mut() {
            Some(Piece::Tags(items)) => items,
            _ => unreachable!("se acaba de insertar"),
        }
    }

    /// Value of a tag in the initial block, outside `\t` (if repeated, the last one wins).
    pub fn get(&self, kind: TagKind) -> Option<&Tag> {
        self.leading()?.iter().rev().map(|i| &i.tag).find(|t| t.kind() == kind)
    }

    /// Puts `tag` in the initial block, replacing those of the same type (and those that are
    /// mutually exclusive: `\pos` ↔ `\move`, `\fad` ↔ `\fade`).
    pub fn set(&mut self, tag: Tag) {
        let kind = tag.kind();
        let conflicts: &[TagKind] = match kind {
            TagKind::Pos => &[TagKind::Move],
            TagKind::Move => &[TagKind::Pos],
            TagKind::Fad => &[TagKind::Fade],
            TagKind::Fade => &[TagKind::Fad],
            TagKind::An => &[TagKind::A],
            TagKind::A => &[TagKind::An],
            _ => &[],
        };
        let items = self.leading_mut();
        items.retain(|i| i.tag.kind() != kind && !conflicts.contains(&i.tag.kind()));
        items.push(Item::new(tag));
    }

    /// Removes the tags of that type from the initial block (and the block if it becomes empty).
    pub fn remove(&mut self, kind: TagKind) {
        if let Some(Piece::Tags(items)) = self.pieces.first_mut() {
            items.retain(|i| i.tag.kind() != kind);
            if items.is_empty() {
                self.pieces.remove(0);
            }
        }
    }

    /// Visible text with real line breaks (`\N`, `\n` → `\n`, `\h` → space); no drawings.
    pub fn plain_text(&self) -> String {
        self.plain_ass().replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ")
    }

    /// Visible text keeping `\N` as is; no vector drawings (`\p1`).
    pub fn plain_ass(&self) -> String {
        let mut drawing = 0;
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Tags(items) => drawing = is_drawing(items, drawing),
                Piece::Text(t) if drawing <= 0 => out.push_str(t),
                Piece::Text(_) => {}
            }
        }
        out
    }

    /// Splits the visible text into syllables/characters/words (without the `\N` breaks, which are
    /// added to the previous syllable). Spaces stick to the syllable that precedes them.
    pub fn syllables(&self, unit: SyllableUnit) -> Vec<String> {
        split_syllables(&self.plain_ass(), unit)
    }

    /// Applies `f` to all tags (including those inside `\t`); the modified ones
    /// are rewritten in canonical form.
    pub fn map_tags(&mut self, f: &mut impl FnMut(&mut Tag)) {
        fn walk(items: &mut [Item], f: &mut impl FnMut(&mut Tag)) {
            for item in items {
                let before = item.tag.clone();
                f(&mut item.tag);
                if let Tag::T { tags, .. } = &mut item.tag {
                    walk(tags, f);
                }
                if item.tag != before {
                    item.raw = None;
                }
            }
        }
        for piece in &mut self.pieces {
            if let Piece::Tags(items) = piece {
                walk(items, f);
            }
        }
    }
}

/// Splits `text` (with literal `\N`) according to `unit`.
pub fn split_syllables(text: &str, unit: SyllableUnit) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match unit {
        SyllableUnit::Manual => {
            for part in text.split('|') {
                if !part.is_empty() {
                    out.push(part.to_owned());
                }
            }
        }
        SyllableUnit::Char => {
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                // `\N`, `\n` and `\h` stick to the previous unit.
                if chars[i] == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], 'N' | 'n' | 'h') {
                    let esc: String = chars[i..i + 2].iter().collect();
                    match out.last_mut() {
                        Some(last) => last.push_str(&esc),
                        None => out.push(esc),
                    }
                    i += 2;
                    continue;
                }
                if chars[i].is_whitespace() {
                    match out.last_mut() {
                        Some(last) => last.push(chars[i]),
                        None => out.push(chars[i].to_string()),
                    }
                } else {
                    out.push(chars[i].to_string());
                }
                i += 1;
            }
        }
        SyllableUnit::Word => {
            let mut current = String::new();
            let mut in_space = false;
            for ch in text.chars() {
                let space = ch == ' ';
                if in_space && !space {
                    out.push(std::mem::take(&mut current));
                }
                in_space = space;
                current.push(ch);
            }
            if !current.is_empty() {
                out.push(current);
            }
        }
    }
    out
}

/// Effective values of a line: the tag if there is one, otherwise the style.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub alignment: u8,
    pub font_size: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub spacing: f32,
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub bord: f32,
    pub shad: f32,
    pub blur: f32,
    pub primary: AssColor,
    pub secondary: AssColor,
    pub outline_color: AssColor,
    pub back: AssColor,
    pub pos: Option<(f32, f32)>,
}

/// Computes the effective values of `line` over `style`.
pub fn effective(line: &Line, style: &StyleDef) -> Effective {
    let get = |kind| line.get(kind);
    let num = |kind: TagKind, default: f32| match get(kind) {
        Some(Tag::Fs(v) | Tag::Fscx(v) | Tag::Fscy(v) | Tag::Fsp(v) | Tag::Frx(v) | Tag::Fry(v) | Tag::Frz(v) | Tag::Bord(v)
        | Tag::Shad(v) | Tag::Blur(v)) => *v,
        _ => default,
    };
    let color = |slot: u8, default: AssColor| match get(TagKind::Color(slot)) {
        Some(Tag::Color(_, c)) => *c,
        _ => default,
    };
    let alignment = match (get(TagKind::An), get(TagKind::A)) {
        (Some(Tag::An(v)), _) => *v,
        (None, Some(Tag::A(v))) => legacy_alignment(*v),
        _ => style.alignment,
    };
    let fsc = match get(TagKind::Fsc) {
        Some(Tag::Fsc(v)) => Some(*v),
        _ => None,
    };
    Effective {
        alignment: if (1..=9).contains(&alignment) { alignment } else { style.alignment },
        font_size: num(TagKind::Fs, style.fontsize),
        scale_x: fsc.unwrap_or_else(|| num(TagKind::Fscx, style.scale_x)),
        scale_y: fsc.unwrap_or_else(|| num(TagKind::Fscy, style.scale_y)),
        spacing: num(TagKind::Fsp, style.spacing),
        rot_x: num(TagKind::Frx, 0.0),
        rot_y: num(TagKind::Fry, 0.0),
        rot_z: num(TagKind::Frz, style.angle),
        bord: num(TagKind::Bord, style.outline),
        shad: num(TagKind::Shad, style.shadow),
        blur: num(TagKind::Blur, 0.0),
        primary: color(1, style.primary),
        secondary: color(2, style.secondary),
        outline_color: color(3, style.outline_color),
        back: color(4, style.back),
        pos: match get(TagKind::Pos) {
            Some(Tag::Pos(x, y)) => Some((*x, *y)),
            _ => None,
        },
    }
}

/// Converts the old alignment (`\a`) to the numpad one (`\an`).
pub fn legacy_alignment(a: u8) -> u8 {
    match a {
        1..=3 => a,
        5..=7 => a - 5 + 7,
        9..=11 => a - 9 + 4,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(text: &str) -> Tag {
        parse(text).leading().expect("bloque")[0].tag.clone()
    }

    #[test]
    fn every_simple_tag_parses_and_round_trips_byte_for_byte() {
        let samples = [
            r"{\an8}", r"{\a6}", r"{\pos(960,540)}", r"{\pos(10.5,-3)}", r"{\org(100,200)}", r"{\move(0,0,100,50)}",
            r"{\move(0,0,100,50,200,800)}", r"{\fad(300,400)}", r"{\fade(255,0,255,0,500,1500,2000)}", r"{\frx15}", r"{\fry-20}",
            r"{\frz90.5}", r"{\fr45}", r"{\fax0.2}", r"{\fay-0.1}", r"{\fscx120}", r"{\fscy80}", r"{\fs64}", r"{\fsp2}",
            r"{\fnArial Black}", r"{\b1}", r"{\b700}", r"{\i1}", r"{\u0}", r"{\s1}", r"{\bord3}", r"{\xbord2}", r"{\ybord2}",
            r"{\shad1.5}", r"{\xshad1}", r"{\yshad-1}", r"{\blur0.8}", r"{\be1}", r"{\1c&HFFFFFF&}", r"{\c&H0000FF&}", r"{\3c&H101010&}",
            r"{\alpha&H80&}", r"{\1a&HFF&}", r"{\clip(0,0,1920,540)}", r"{\iclip(10,10,20,20)}", r"{\clip(m 0 0 l 100 0 100 100)}",
            r"{\clip(2,m 0 0 l 100 0)}", r"{\k25}", r"{\kf30}", r"{\ko12}", r"{\K10}", r"{\q2}", r"{\r}", r"{\rSign}", r"{\fe128}", r"{\p1}",
            r"{\t(\fscx120)}", r"{\t(0,500,\fscx120\fscy120)}", r"{\t(0,500,2,\frz90)}", r"{\t(1.5,\blur5)}", r"{\an8\pos(100,50)\fad(200,200)}",
            r"{\t(0,100,\t(\fs50))}", r"{comentario}", r"{\desconocida12}",
        ];
        for sample in samples {
            let text = format!("{sample}Hola");
            assert_eq!(parse(&text).render(), text, "no es idempotente: {sample}");
        }
    }

    #[test]
    fn values_are_read_correctly() {
        assert_eq!(first(r"{\an8}"), Tag::An(8));
        assert_eq!(first(r"{\pos(960,540)}"), Tag::Pos(960.0, 540.0));
        assert_eq!(first(r"{\move(0,0,100,50)}"), Tag::Move { x1: 0.0, y1: 0.0, x2: 100.0, y2: 50.0, t: None });
        assert_eq!(first(r"{\move(0,0,100,50,200,800)}"), Tag::Move { x1: 0.0, y1: 0.0, x2: 100.0, y2: 50.0, t: Some((200, 800)) });
        assert_eq!(first(r"{\fr45}"), Tag::Frz(45.0), "\\fr es \\frz");
        assert_eq!(first(r"{\c&H0000FF&}"), Tag::Color(1, AssColor::rgb(255, 0, 0)));
        assert_eq!(first(r"{\3c&H010203&}"), Tag::Color(3, AssColor::rgb(3, 2, 1)));
        assert_eq!(first(r"{\alpha&H80&}"), Tag::Alpha(0, 0x80));
        assert_eq!(first(r"{\2a&HFF&}"), Tag::Alpha(2, 0xFF));
        assert_eq!(first(r"{\fnArial Black}"), Tag::Fn("Arial Black".into()));
        assert_eq!(first(r"{\K10}"), Tag::K { kind: KKind::Kf, cs: 10 });
        assert_eq!(first(r"{\i1}"), Tag::I(true));
        assert_eq!(first(r"{\rSign}"), Tag::R(Some("Sign".into())));
        assert_eq!(first(r"{\fade(255,0,255,0,500,1500,2000)}"), Tag::Fade { a1: 255, a2: 0, a3: 255, t1: 0, t2: 500, t3: 1500, t4: 2000 });
        assert_eq!(first(r"{\clip(1,2,3,4)}"), Tag::Clip { inverse: false, shape: ClipShape::Rect(1.0, 2.0, 3.0, 4.0), scale: None });
        assert_eq!(first(r"{\iclip(m 0 0 l 5 5)}"), Tag::Clip { inverse: true, shape: ClipShape::Vector("m 0 0 l 5 5".into()), scale: None });
        assert_eq!(first(r"{\clip(2,m 0 0 l 5 5)}"), Tag::Clip { inverse: false, shape: ClipShape::Vector("m 0 0 l 5 5".into()), scale: Some(2) });
    }

    #[test]
    fn names_are_matched_by_longest_prefix() {
        // \fscx is not \fs, \fad is not \fade, \be is not \b, \iclip is not \i, \alpha is not \a…
        assert_eq!(first(r"{\fscx120}"), Tag::Fscx(120.0));
        assert_eq!(first(r"{\fs120}"), Tag::Fs(120.0));
        assert_eq!(first(r"{\fad(1,2)}"), Tag::Fad(1, 2));
        assert_eq!(first(r"{\be3}"), Tag::Be(3.0));
        assert_eq!(first(r"{\bord3}"), Tag::Bord(3.0));
        assert_eq!(first(r"{\blur3}"), Tag::Blur(3.0));
        assert_eq!(first(r"{\b1}"), Tag::B(1));
        assert_eq!(first(r"{\an5}"), Tag::An(5));
        assert_eq!(first(r"{\kf5}"), Tag::K { kind: KKind::Kf, cs: 5 });
        assert_eq!(first(r"{\shad2}"), Tag::Shad(2.0));
        assert_eq!(first(r"{\s1}"), Tag::S(true));
    }

    #[test]
    fn transforms_nest_and_keep_their_arguments() {
        let line = parse(r"{\t(0,500,\fscx120\fscy120)\t(1,\blur5)\t(0,100,0.5,\frz90)}x");
        let items = line.leading().unwrap();
        assert_eq!(items.len(), 3);
        match &items[0].tag {
            Tag::T { t1, t2, accel, tags } => {
                assert_eq!((*t1, *t2, *accel), (Some(0), Some(500), None));
                assert_eq!(tags.iter().map(|i| i.tag.clone()).collect::<Vec<_>>(), [Tag::Fscx(120.0), Tag::Fscy(120.0)]);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&items[1].tag, Tag::T { t1: None, t2: None, accel: Some(a), .. } if *a == 1.0));
        assert!(matches!(&items[2].tag, Tag::T { t1: Some(0), t2: Some(100), accel: Some(a), .. } if *a == 0.5));
    }

    #[test]
    fn unknown_and_malformed_tags_are_kept_verbatim() {
        for text in [r"{\foo12}x", r"{\pos(1,2}x", r"{\fs}x", r"{\clip(1,2)}x", r"{\fad(a,b)}x", r"{\t(oops)}x"] {
            assert_eq!(parse(text).render(), text);
        }
        assert!(matches!(first(r"{\foo12}"), Tag::Unknown(_)));
        assert!(matches!(first(r"{\fs}"), Tag::Unknown(_)));
        assert_eq!(first("{nota}"), Tag::Comment("nota".into()));
        // Unclosed brace: everything is text.
        let open = parse("a {\\b1 sin cerrar");
        assert_eq!(open.render(), "a {\\b1 sin cerrar");
        assert!(open.leading().is_none());
    }

    #[test]
    fn editing_one_tag_leaves_the_others_byte_for_byte() {
        let mut line = parse(r"{\an8\1c&H00ff00&\fs50.0\pos(100,50)}Texto{\i1}más");
        line.set(Tag::Pos(200.0, 60.5));
        assert_eq!(line.render(), r"{\an8\1c&H00ff00&\fs50.0\pos(200,60.5)}Texto{\i1}más");
        line.set(Tag::Fs(64.0));
        assert_eq!(line.render(), r"{\an8\1c&H00ff00&\pos(200,60.5)\fs64}Texto{\i1}más");
        line.remove(TagKind::An);
        assert_eq!(line.render(), r"{\1c&H00ff00&\pos(200,60.5)\fs64}Texto{\i1}más");
    }

    #[test]
    fn set_adds_a_leading_block_when_there_is_none_and_remove_drops_an_empty_one() {
        let mut line = parse("Hola");
        line.set(Tag::An(8));
        assert_eq!(line.render(), r"{\an8}Hola");
        line.remove(TagKind::An);
        assert_eq!(line.render(), "Hola");
        // Only the initial block is touched: a tag from another block does not count.
        let mut later = parse(r"Hola{\an8}");
        assert_eq!(later.get(TagKind::An), None);
        later.set(Tag::An(7));
        assert_eq!(later.render(), r"{\an7}Hola{\an8}");
    }

    #[test]
    fn position_and_move_exclude_each_other_and_so_do_fad_and_fade() {
        let mut line = parse(r"{\pos(1,2)}x");
        line.set(Tag::Move { x1: 0.0, y1: 0.0, x2: 10.0, y2: 10.0, t: None });
        assert_eq!(line.render(), r"{\move(0,0,10,10)}x");
        line.set(Tag::Pos(5.0, 5.0));
        assert_eq!(line.render(), r"{\pos(5,5)}x");
        let mut fade = parse(r"{\fad(100,100)}x");
        fade.set(Tag::Fade { a1: 255, a2: 0, a3: 255, t1: 0, t2: 100, t3: 900, t4: 1000 });
        assert_eq!(fade.render(), r"{\fade(255,0,255,0,100,900,1000)}x");
        let mut an = parse(r"{\a2}x");
        an.set(Tag::An(8));
        assert_eq!(an.render(), r"{\an8}x");
    }

    #[test]
    fn colors_and_alpha_slots_are_independent() {
        let mut line = parse(r"{\1c&HFFFFFF&\3c&H000000&}x");
        line.set(Tag::Color(1, AssColor::rgb(255, 0, 0)));
        assert_eq!(line.render(), r"{\3c&H000000&\1c&H0000FF&}x");
        line.set(Tag::Alpha(0, 0x80));
        line.set(Tag::Alpha(1, 0x40));
        assert_eq!(line.get(TagKind::Alpha(0)), Some(&Tag::Alpha(0, 0x80)));
        assert_eq!(line.get(TagKind::Alpha(1)), Some(&Tag::Alpha(1, 0x40)));
        assert_eq!(line.get(TagKind::Color(3)), Some(&Tag::Color(3, AssColor::BLACK)));
    }

    #[test]
    fn the_last_repeated_tag_wins() {
        let line = parse(r"{\fs20\fs30}x");
        assert_eq!(line.get(TagKind::Fs), Some(&Tag::Fs(30.0)));
        // And what is inside \t does not count as a base value.
        let timed = parse(r"{\t(0,100,\fs99)}x");
        assert_eq!(timed.get(TagKind::Fs), None);
    }

    #[test]
    fn plain_text_skips_tags_and_drawings_and_maps_breaks() {
        assert_eq!(parse(r"{\an8}Hola\Nmundo{\i1}!").plain_text(), "Hola\nmundo!");
        assert_eq!(parse(r"{\an8}Hola\Nmundo").plain_ass(), r"Hola\Nmundo");
        assert_eq!(parse(r"a\hb").plain_text(), "a b");
        assert_eq!(parse(r"{\p1}m 0 0 l 10 10{\p0}visible").plain_text(), "visible");
        assert_eq!(parse("").plain_text(), "");
        assert_eq!(parse(r"{\b1}{\i1}").plain_text(), "");
    }

    #[test]
    fn syllables_split_by_char_word_or_manual_marks() {
        let line = parse(r"{\an8}Hola mundo\Nfeliz");
        assert_eq!(line.syllables(SyllableUnit::Word), ["Hola ", r"mundo\Nfeliz"]);
        let chars = split_syllables("Ho la", SyllableUnit::Char);
        assert_eq!(chars, ["H", "o ", "l", "a"], "el espacio se pega a la anterior");
        assert_eq!(split_syllables("a\\Nb", SyllableUnit::Char), ["a\\N", "b"]);
        assert_eq!(split_syllables("ka|ra|o|ke", SyllableUnit::Manual), ["ka", "ra", "o", "ke"]);
        // CJK: one character per unit.
        assert_eq!(split_syllables("黑暗收网", SyllableUnit::Char), ["黑", "暗", "收", "网"]);
        assert!(split_syllables("", SyllableUnit::Char).is_empty());
    }

    #[test]
    fn map_tags_scales_values_inside_and_outside_transforms() {
        let mut line = parse(r"{\pos(100,50)\fs40\t(0,100,\fs80)\fnArial}x");
        line.map_tags(&mut |tag| match tag {
            Tag::Pos(x, y) => {
                *x *= 2.0;
                *y *= 2.0;
            }
            Tag::Fs(v) => *v *= 2.0,
            _ => {}
        });
        assert_eq!(line.render(), r"{\pos(200,100)\fs80\t(0,100,\fs160)\fnArial}x");
    }

    #[test]
    fn effective_values_fall_back_to_the_style() {
        let style = StyleDef::default_style();
        let plain = effective(&parse("Hola"), &style);
        assert_eq!((plain.alignment, plain.font_size, plain.scale_x, plain.bord), (2, 48.0, 100.0, 2.0));
        assert_eq!(plain.primary, AssColor::WHITE);
        assert_eq!(plain.pos, None);
        let tagged = effective(&parse(r"{\an7\fs30\fscx90\1c&H0000FF&\pos(1,2)\frz10}x"), &style);
        assert_eq!((tagged.alignment, tagged.font_size, tagged.scale_x, tagged.rot_z), (7, 30.0, 90.0, 10.0));
        assert_eq!(tagged.primary, AssColor::rgb(255, 0, 0));
        assert_eq!(tagged.pos, Some((1.0, 2.0)));
        // \fsc sets both axes, and the old alignment is converted.
        let both = effective(&parse(r"{\fsc50\a6}x"), &style);
        assert_eq!((both.scale_x, both.scale_y, both.alignment), (50.0, 50.0, 8));
        assert_eq!((legacy_alignment(1), legacy_alignment(3), legacy_alignment(5), legacy_alignment(9), legacy_alignment(11)), (1, 3, 7, 4, 6));
    }

    #[test]
    fn numbers_are_formatted_compactly() {
        assert_eq!(fmt_num(100.0), "100");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_num(-3.25), "-3.25");
        assert_eq!(fmt_num(1.0 / 3.0), "0.333");
        assert_eq!(fmt_num(0.0), "0");
        assert_eq!(fmt_num(-0.0001), "0");
    }

    #[test]
    fn real_world_lines_survive_a_round_trip() {
        let lines = [
            r"{\an8\fad(400,400)\blur40}♪al destino frío que me exige rendir ♪",
            r"{\pos(378,486)}正面",
            r"{\an5\pos(960,540)\fscx80\fscy80\t(0,300,\fscx100\fscy100)\1c&H00FF00&\3c&H202020&\bord4\blur1}Cartel de ejemplo",
            r"{\k20}ka{\k30}ra{\k25}o{\k40}ke",
            r"{\clip(m 100 100 l 200 100 200 200 100 200)}Recortado",
            r"{\org(960,540)\frz-15\fay0.1}Girado",
            "Sin etiquetas\\Ncon salto",
            "{\\i1}Cursiva{\\i0} y normal",
        ];
        for text in lines {
            assert_eq!(parse(text).render(), text);
            let line = parse(text);
            assert!(!line.plain_text().contains('{'), "{text}");
        }
    }
}
