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
use snapcue_contracts::{AssSection, Document};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::style_model::default_style_format;
    use snapcue_contracts::SubtitleLine;

    fn opts(from: (u32, u32), to: (u32, u32)) -> ResampleOptions {
        ResampleOptions::new(from, to)
    }

    fn style() -> StyleDef {
        StyleDef { fontsize: 40.0, spacing: 1.0, outline: 2.0, shadow: 1.0, margin_l: 20, margin_r: 30, margin_v: 20, ..StyleDef::default_style() }
    }

    fn doc_720(text: &str) -> Document {
        let mut doc = Document::default();
        doc.sections = vec![
            AssSection { name: "Script Info".into(), lines: vec!["ScriptType: v4.00+".into(), "PlayResX: 1280".into(), "PlayResY: 720".into()] },
            AssSection {
                name: "V4+ Styles".into(),
                lines: vec![
                    format!("Format: {}", default_style_format().join(", ")),
                    format!("Style: {}", style().to_line(&default_style_format())),
                ],
            },
        ];
        doc.lines = vec![SubtitleLine { id: 1, text: text.into(), margin_l: "10".into(), margin_r: "0".into(), margin_v: "40".into(), ..SubtitleLine::default() }];
        doc
    }

    #[test]
    fn a_plain_script_fits_a_video_of_another_shape_without_flattening_the_letters() {
        let mut doc = Document::default(); // what an SRT becomes: 1920×1080, Arial 48
        assert!(fit_plain_script(&mut doc, (1920, 804)));
        assert_eq!(play_res(&doc), Some((1920, 804)));
        let styles = styles_of(&doc);
        let default = styles.iter().find(|s| s.name == "Default").expect("Default style");
        assert_eq!(default.fontsize, 35.73, "scaled with the height: 48 × 804 / 1080");
        assert_eq!(default.scale_x, 100.0, "no horizontal stretch: letters keep their shape");
        assert_eq!(default.margin_l, 20, "the horizontal margins keep their size, the width did not change");
        assert!(!fit_plain_script(&mut doc, (1920, 804)), "already fitted");
        // A vertical video gets the same treatment.
        let mut vertical = Document::default();
        assert!(fit_plain_script(&mut vertical, (1080, 1920)));
        assert_eq!(play_res(&vertical), Some((1080, 1920)));
        assert_eq!(styles_of(&vertical)[0].scale_x, 100.0);
    }

    #[test]
    fn stretch_scales_sizes_with_height_and_margins_per_axis() {
        let out = resample_style(&style(), &opts((1280, 720), (1920, 1080)));
        assert_eq!(out.fontsize, 60.0);
        assert_eq!((out.spacing, out.outline, out.shadow), (1.5, 3.0, 1.5));
        assert_eq!((out.margin_l, out.margin_r, out.margin_v), (30, 45, 30));
        assert_eq!(out.scale_x, 100.0, "mismo aspecto: sin cambio de ScaleX");
    }

    #[test]
    fn stretch_changes_scale_x_when_the_aspect_changes() {
        // 4:3 (640×480) → 16:9 (1280×720): sx = 2, sy = 1.5 → ScaleX × 1.3333.
        let out = resample_style(&style(), &opts((640, 480), (1280, 720)));
        assert_eq!(out.fontsize, 60.0);
        assert_eq!(out.scale_x, 133.33);
        assert_eq!((out.margin_l, out.margin_r, out.margin_v), (40, 60, 30));
    }

    #[test]
    fn symmetrical_keeps_the_letter_proportions() {
        let mut o = opts((640, 480), (1280, 720));
        o.aspect = AspectMode::Symmetrical;
        let out = resample_style(&style(), &o);
        assert_eq!((out.fontsize, out.scale_x), (60.0, 100.0));
        assert_eq!(out.margin_l, 40, "la posición horizontal sí usa el ancho");
    }

    #[test]
    fn keep_aspect_add_bars_centers_the_content() {
        // 4:3 → 16:9 with bars: s = min(2, 1.5) = 1.5; the content is 960 wide: bars of 160 on each side.
        let mut o = opts((640, 480), (1280, 720));
        o.aspect = AspectMode::KeepAspectAddBars;
        let out = resample_style(&style(), &o);
        assert_eq!((out.fontsize, out.scale_x), (60.0, 100.0));
        assert_eq!((out.margin_l, out.margin_r, out.margin_v), (190, 205, 30));
        let (text, n) = resample_text(r"{\pos(320,240)}x", &Xform::new(&o));
        assert_eq!((text.as_str(), n), (r"{\pos(640,360)}x", 1), "el centro sigue en el centro");
    }

    #[test]
    fn keep_aspect_crop_scales_up_and_offsets_negatively() {
        // 16:9 → 4:3 cropping: s = max(0.5, 0.6667) = 0.6667; the content is 853 wide: the excess is cut off at the sides.
        let mut o = opts((1280, 720), (640, 480));
        o.aspect = AspectMode::KeepAspectCrop;
        let k = Xform::new(&o);
        assert!((k.kx - 480.0 / 720.0).abs() < 1e-6);
        assert!(k.ox < 0.0 && k.oy.abs() < 1e-3);
        let (text, _) = resample_text(r"{\pos(640,360)}x", &k);
        assert_eq!(text, r"{\pos(320,240)}x", "el centro sigue en el centro");
    }

    #[test]
    fn tags_scale_inside_and_outside_transforms() {
        let k = Xform::new(&opts((1280, 720), (1920, 1080)));
        let (text, n) = resample_text(r"{\an8\pos(100,200)\fs40\bord2\shad1\blur3\fsp1\t(0,500,\fs80\bord4)\move(0,0,10,20,100,200)\org(10,10)}Hola", &k);
        assert_eq!(text, r"{\an8\pos(150,300)\fs60\bord3\shad1.5\blur3\fsp1.5\t(0,500,\fs120\bord6)\move(0,0,15,30,100,200)\org(15,15)}Hola");
        assert_eq!(n, 9);
    }

    #[test]
    fn clips_rectangular_and_vectorial_scale() {
        let k = Xform::new(&opts((1280, 720), (1920, 1080)));
        let (rect, _) = resample_text(r"{\clip(0,0,640,360)}x", &k);
        assert_eq!(rect, r"{\clip(0,0,960,540)}x");
        let (vector, _) = resample_text(r"{\iclip(m 0 0 l 100 0 100 100 0 100)}x", &k);
        assert_eq!(vector, r"{\iclip(m 0 0 l 150 0 150 150 0 150)}x");
        let (with_scale, _) = resample_text(r"{\clip(2,m 10 20 l 30 40)}x", &k);
        assert_eq!(with_scale, r"{\clip(2,m 15 30 l 45 60)}x");
    }

    #[test]
    fn drawings_scale_without_offset() {
        let mut o = opts((640, 480), (1280, 720));
        o.aspect = AspectMode::KeepAspectAddBars;
        let (text, _) = resample_text(r"{\p1\pos(0,0)}m 0 0 l 100 0 100 50{\p0}", &Xform::new(&o));
        assert_eq!(text, r"{\p1\pos(160,0)}m 0 0 l 150 0 150 75{\p0}");
    }

    #[test]
    fn untouched_tags_and_plain_text_stay_byte_for_byte() {
        let k = Xform::new(&opts((1280, 720), (1920, 1080)));
        for text in ["Sin etiquetas", r"{\i1\b1\1c&H00ff00&}Color", r"{\fad(200,200)\blur2}x", r"{\k20}ka{\k30}ra"] {
            let (out, scaled) = resample_text(text, &k);
            assert_eq!(out, text);
            assert_eq!(scaled, 0);
        }
        // With \fs in a block, the rest of the block does not change format either.
        let (out, _) = resample_text(r"{\1c&H00ff00&\fs40}x", &k);
        assert_eq!(out, r"{\1c&H00ff00&\fs60}x");
    }

    #[test]
    fn borders_are_optional() {
        let mut o = opts((1280, 720), (1920, 1080));
        o.scale_borders = false;
        let out = resample_style(&style(), &o);
        assert_eq!((out.outline, out.shadow, out.fontsize), (2.0, 1.0, 60.0));
        let (text, _) = resample_text(r"{\bord2\fs40}x", &Xform::new(&o));
        assert_eq!(text, r"{\bord2\fs60}x");
    }

    #[test]
    fn the_document_is_resampled_as_a_whole() {
        let mut doc = doc_720(r"{\pos(640,360)\fs40}Hola");
        let report = resample_document(&mut doc, &opts((1280, 720), (1920, 1080)));
        assert_eq!(play_res(&doc), Some((1920, 1080)));
        assert_eq!(report.styles_changed, 1);
        assert_eq!(report.lines_changed, 1);
        assert_eq!(doc.lines[0].text, r"{\pos(960,540)\fs60}Hola");
        assert_eq!((doc.lines[0].margin_l.as_str(), doc.lines[0].margin_r.as_str(), doc.lines[0].margin_v.as_str()), ("15", "0", "60"), "un 0 (usar el del estilo) se queda en 0");
        let sizes: Vec<f32> = styles_of(&doc).iter().map(|s| s.fontsize).collect();
        assert_eq!(sizes, [60.0]);
        assert!(doc.revision > 0);
    }

    #[test]
    fn layout_res_is_updated_only_when_it_exists() {
        let mut doc = doc_720("x");
        resample_document(&mut doc, &opts((1280, 720), (1920, 1080)));
        let info = &doc.sections[0].lines;
        assert!(!info.iter().any(|l| l.starts_with("LayoutRes")));
        doc.sections[0].lines.push("LayoutResX: 1280".into());
        doc.sections[0].lines.push("LayoutResY: 720".into());
        resample_document(&mut doc, &opts((1920, 1080), (3840, 2160)));
        assert!(doc.sections[0].lines.contains(&"LayoutResX: 3840".to_owned()));
        assert!(doc.sections[0].lines.contains(&"PlayResY: 2160".to_owned()));
    }

    #[test]
    fn rescale_tags_can_be_disabled() {
        let mut doc = doc_720(r"{\pos(640,360)}Hola");
        let mut o = opts((1280, 720), (1920, 1080));
        o.rescale_tags = false;
        resample_document(&mut doc, &o);
        assert_eq!(doc.lines[0].text, r"{\pos(640,360)}Hola");
    }

    #[test]
    fn going_there_and_back_is_equivalent_within_a_pixel() {
        let mut doc = doc_720(r"{\an5\pos(333,222)\fs37\bord2\t(0,100,\fs50)}Hola");
        resample_document(&mut doc, &opts((1280, 720), (1920, 1080)));
        resample_document(&mut doc, &opts((1920, 1080), (1280, 720)));
        let s = &styles_of(&doc)[0];
        assert!((s.fontsize - 40.0).abs() <= 1.0 && (s.margin_l - 20).abs() <= 1 && (s.margin_v - 20).abs() <= 1);
        let line = parse(&doc.lines[0].text);
        match line.get(crate::asstags::TagKind::Pos) {
            Some(Tag::Pos(x, y)) => assert!((x - 333.0).abs() <= 1.0 && (y - 222.0).abs() <= 1.0, "{x},{y}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(play_res(&doc), Some((1280, 720)));
    }

    #[test]
    fn identity_changes_nothing() {
        let mut doc = doc_720(r"{\pos(640,360)\fs40}Hola");
        let before = doc.lines[0].text.clone();
        let report = resample_document(&mut doc, &opts((1280, 720), (1280, 720)));
        assert_eq!(doc.lines[0].text, before);
        assert_eq!((report.styles_changed, report.lines_changed), (0, 0));
    }
}
