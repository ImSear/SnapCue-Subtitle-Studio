//! Resolution resampling: moves styles, margins and tags
//! of a script from one resolution (`PlayRes`) to another. Pure logic.
//!
//! The transformation is `x' = x·kx + ox`, `y' = y·ky + oy` for positions; sizes
//! (font, border, shadow, spacing) scale with `kf`; left/right margins with `kx`
//! (plus the offset) and vertical with `ky`. Depending on the mode:
//!
//! | Mode | `kx` | `ky` | `kf` | `ScaleX` | offset |
//! |---|---|---|---|---|---|
//! | `Stretch` | `sx` | `sy` | `sy` | `× sx/sy` | 0 |
//! | `KeepAspectAddBars` | `s = min(sx,sy)` | `s` | `s` | same | centered (bars) |
//! | `KeepAspectCrop` | `s = max(sx,sy)` | `s` | `s` | same | centered (crop, negative) |
//! | `Symmetrical` | `sx` | `sy` | `sy` | same | 0 |
//!
//! `Symmetrical` keeps the text proportions (as if scaling by height) and distributes
//! the horizontal position with the width: the usual case when going from 4:3 to 16:9 without distorting letters.

use super::style_model::{StyleDef, style_format, styles_of};
use crate::asstags::{ClipShape, Piece, Tag, fmt_num, parse};
use searsub_contracts::{AssSection, Document};

/// What to do with the aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AspectMode {
    Stretch,
    KeepAspectAddBars,
    KeepAspectCrop,
    Symmetrical,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResampleOptions {
    pub from: (u32, u32),
    pub to: (u32, u32),
    pub aspect: AspectMode,
    /// Also scale the border and shadow.
    pub scale_borders: bool,
    /// Rescale the tags in the dialogue text.
    pub rescale_tags: bool,
}

impl ResampleOptions {
    pub fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        Self { from, to, aspect: AspectMode::Stretch, scale_borders: true, rescale_tags: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResampleReport {
    pub styles_changed: usize,
    pub lines_changed: usize,
    pub tags_scaled: usize,
}

/// Coefficients of the transformation.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Xform {
    kx: f32,
    ky: f32,
    kf: f32,
    scale_x: f32,
    ox: f32,
    oy: f32,
    borders: bool,
}

impl Xform {
    fn new(o: &ResampleOptions) -> Self {
        let sx = o.to.0 as f32 / o.from.0.max(1) as f32;
        let sy = o.to.1 as f32 / o.from.1.max(1) as f32;
        let centered = |s: f32| {
            (
                (o.to.0 as f32 - o.from.0 as f32 * s) / 2.0,
                (o.to.1 as f32 - o.from.1 as f32 * s) / 2.0,
            )
        };
        match o.aspect {
            AspectMode::Stretch => Self { kx: sx, ky: sy, kf: sy, scale_x: sx / sy, ox: 0.0, oy: 0.0, borders: o.scale_borders },
            AspectMode::Symmetrical => Self { kx: sx, ky: sy, kf: sy, scale_x: 1.0, ox: 0.0, oy: 0.0, borders: o.scale_borders },
            AspectMode::KeepAspectAddBars => {
                let s = sx.min(sy);
                let (ox, oy) = centered(s);
                Self { kx: s, ky: s, kf: s, scale_x: 1.0, ox, oy, borders: o.scale_borders }
            }
            AspectMode::KeepAspectCrop => {
                let s = sx.max(sy);
                let (ox, oy) = centered(s);
                Self { kx: s, ky: s, kf: s, scale_x: 1.0, ox, oy, borders: o.scale_borders }
            }
        }
    }

    fn x(&self, v: f32) -> f32 {
        v * self.kx + self.ox
    }

    fn y(&self, v: f32) -> f32 {
        v * self.ky + self.oy
    }

    fn size(&self, v: f32) -> f32 {
        v * self.kf
    }

    fn border(&self, v: f32) -> f32 {
        if self.borders { v * self.kf } else { v }
    }
}

fn round1(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// Resamples a style.
pub fn resample_style(style: &StyleDef, opts: &ResampleOptions) -> StyleDef {
    let k = Xform::new(opts);
    let mut out = style.clone();
    out.fontsize = round1(k.size(style.fontsize));
    out.spacing = round1(k.size(style.spacing));
    out.outline = round1(k.border(style.outline));
    out.shadow = round1(k.border(style.shadow));
    out.scale_x = round1(style.scale_x * k.scale_x);
    out.margin_l = k.x(style.margin_l as f32).round() as i32;
    out.margin_r = (style.margin_r as f32 * k.kx + k.ox).round() as i32;
    out.margin_v = k.y(style.margin_v as f32).round() as i32;
    out
}

fn is_styles_section(s: &AssSection) -> bool {
    s.name.eq_ignore_ascii_case("V4+ Styles") || s.name.eq_ignore_ascii_case("V4 Styles")
}

/// Reads `PlayResX`/`PlayResY` from `[Script Info]`.
pub fn play_res(doc: &Document) -> Option<(u32, u32)> {
    let info = doc.sections.iter().find(|s| s.name.eq_ignore_ascii_case("Script Info"))?;
    let read = |key: &str| {
        info.lines.iter().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(key).then(|| v.trim().parse::<u32>().ok()).flatten()
        })
    };
    Some((read("PlayResX")?, read("PlayResY")?))
}

fn set_info_value(doc: &mut Document, key: &str, value: u32, create: bool) {
    if let Some(info) = doc.sections.iter_mut().find(|s| s.name.eq_ignore_ascii_case("Script Info")) {
        for line in &mut info.lines {
            if let Some((k, _)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case(key) {
                    *line = format!("{}: {value}", k.trim());
                    return;
                }
            }
        }
        if create {
            info.lines.push(format!("{key}: {value}"));
        }
    }
}

/// Scales the coordinates of an ASS drawing (`m 0 0 l 10 5 b …`): numbers come in x,y pairs.
fn scale_drawing(path: &str, fx: impl Fn(f32) -> f32, fy: impl Fn(f32) -> f32) -> String {
    let mut out = Vec::new();
    let mut axis = 0;
    for token in path.split_whitespace() {
        match token.parse::<f32>() {
            Ok(v) => {
                out.push(fmt_num(if axis % 2 == 0 { fx(v) } else { fy(v) }));
                axis += 1;
            }
            Err(_) => {
                out.push(token.to_owned());
                axis = 0; // a new command starts another pair
            }
        }
    }
    out.join(" ")
}

/// Resamples a dialogue text. Returns the new text and how many tags were scaled.
fn resample_text(text: &str, k: &Xform) -> (String, usize) {
    if !text.contains('{') {
        return (text.to_owned(), 0);
    }
    let mut line = parse(text);
    let mut scaled = 0usize;
    let mut drawing_scale: Option<i32> = None;
    // First pass: tags in blocks; second: drawings in the text segments.
    let mut pieces = std::mem::take(&mut line.pieces);
    for piece in &mut pieces {
        match piece {
            Piece::Tags(items) => {
                let mut tmp = crate::asstags::Line { pieces: vec![Piece::Tags(std::mem::take(items))] };
                tmp.map_tags(&mut |tag| {
                    let before = scaled;
                    match tag {
                        Tag::Pos(x, y) | Tag::Org(x, y) => {
                            *x = round1(k.x(*x));
                            *y = round1(k.y(*y));
                            scaled += 1;
                        }
                        Tag::Move { x1, y1, x2, y2, .. } => {
                            *x1 = round1(k.x(*x1));
                            *y1 = round1(k.y(*y1));
                            *x2 = round1(k.x(*x2));
                            *y2 = round1(k.y(*y2));
                            scaled += 1;
                        }
                        Tag::Fs(v) | Tag::Fsp(v) => {
                            *v = round1(k.size(*v));
                            scaled += 1;
                        }
                        Tag::Bord(v) | Tag::Xbord(v) | Tag::Ybord(v) | Tag::Shad(v) | Tag::Xshad(v) | Tag::Yshad(v) if k.borders => {
                            *v = round1(k.size(*v));
                            scaled += 1;
                        }
                        Tag::Fscx(v) if (k.scale_x - 1.0).abs() > 1e-6 => {
                            *v = round1(*v * k.scale_x);
                            scaled += 1;
                        }
                        Tag::Clip { shape, .. } => {
                            match shape {
                                ClipShape::Rect(a, b, c, d) => {
                                    *a = round1(k.x(*a));
                                    *b = round1(k.y(*b));
                                    *c = round1(k.x(*c));
                                    *d = round1(k.y(*d));
                                }
                                ClipShape::Vector(path) => *path = scale_drawing(path, |v| k.x(v), |v| k.y(v)),
                            }
                            scaled += 1;
                        }
                        _ => {}
                    }
                    let _ = before;
                });
                // Drawing mode of this block (for the text that follows).
                if let Some(Piece::Tags(done)) = tmp.pieces.pop() {
                    for item in &done {
                        if let Tag::P(v) = item.tag {
                            drawing_scale = if v > 0 { Some(v) } else { None };
                        }
                    }
                    *items = done;
                }
            }
            Piece::Text(t) => {
                if drawing_scale.is_some() {
                    // Drawing coordinates are relative to the position: scale only, no offset.
                    *t = scale_drawing(t, |v| v * k.kx, |v| v * k.ky);
                    scaled += 1;
                }
            }
        }
    }
    line.pieces = pieces;
    (line.render(), scaled)
}

/// Resamples the whole document: styles, line margins, tags and `PlayRes`.
pub fn resample_document(doc: &mut Document, opts: &ResampleOptions) -> ResampleReport {
    let mut report = ResampleReport::default();
    let k = Xform::new(opts);
    let format = style_format(doc);
    // Styles: each changed `Style:` line is rewritten.
    let styles = styles_of(doc);
    for section in doc.sections.iter_mut().filter(|s| is_styles_section(s)) {
        for line in &mut section.lines {
            let Some(rest) = line.strip_prefix("Style:") else { continue };
            let Ok(style) = StyleDef::parse(rest.trim(), &format) else { continue };
            let new = resample_style(&style, opts);
            if new != style {
                *line = format!("Style: {}", new.to_line(&format));
                report.styles_changed += 1;
            }
        }
    }
    let _ = styles;
    // Dialogue.
    for line in &mut doc.lines {
        let mut changed = false;
        let scale_margin = |value: &str, axis_x: bool| -> String {
            match value.trim().parse::<i32>() {
                Ok(v) if v != 0 => {
                    let scaled = if axis_x { v as f32 * k.kx + k.ox } else { v as f32 * k.ky + k.oy };
                    (scaled.round() as i32).to_string()
                }
                _ => value.to_owned(),
            }
        };
        let (ml, mr, mv) = (scale_margin(&line.margin_l, true), scale_margin(&line.margin_r, true), scale_margin(&line.margin_v, false));
        if ml != line.margin_l || mr != line.margin_r || mv != line.margin_v {
            line.margin_l = ml;
            line.margin_r = mr;
            line.margin_v = mv;
            changed = true;
        }
        if opts.rescale_tags {
            let (text, scaled) = resample_text(&line.text, &k);
            if text != line.text {
                line.text = text;
                changed = true;
            }
            report.tags_scaled += scaled;
        }
        if changed {
            report.lines_changed += 1;
        }
    }
    set_info_value(doc, "PlayResX", opts.to.0, true);
    set_info_value(doc, "PlayResY", opts.to.1, true);
    // LayoutRes is only updated if it existed.
    set_info_value(doc, "LayoutResX", opts.to.0, false);
    set_info_value(doc, "LayoutResY", opts.to.1, false);
    doc.revision += 1;
    report
}

/// A script that has no resolution of its own (a converted SRT) takes the video's: styles, margins and borders are
/// scaled with the video's height and the letters keep their proportions (a 1920×1080 script over a 1920×804 video
/// would otherwise be drawn 26 % flatter). Returns `false` if it already matches.
pub fn fit_plain_script(doc: &mut Document, video: (u32, u32)) -> bool {
    let from = play_res(doc).unwrap_or((384, 288));
    if video.0 == 0 || video.1 == 0 || from == video {
        return false;
    }
    let mut options = ResampleOptions::new(from, video);
    options.aspect = AspectMode::Symmetrical;
    resample_document(doc, &options);
    true
}

