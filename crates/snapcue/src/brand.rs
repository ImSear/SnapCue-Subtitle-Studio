//! SnapCue identity: Subtitle Studio. Mark, logo and animations.
//!
//! The mark is drawn with egui's painter on a 100 × 100 grid (the same
//! geometry as `scripts/brand/make_brand.py`, which generates the SVG/PNG/ICO files):
//! four viewfinder corners («Snap»), an AI sparkle with a playhead and two bars of
//! subtitle («Cue»). Everything is vector, so it scales without loss and animates without images.
//!
//! - [`Pose`]: animation state (`build` 0→1 on appear, `time` for the "breathing").
//! - [`paint_mark`], [`paint_wordmark`], [`logo`]: reusable pieces.
//! - [`loader`]: the mark as a loading indicator.
//! - [`splash`]: full-screen intro (skipped with a click or a key press).

use crate::{t};
use eframe::egui::{
    self, Align2, Color32, FontId, Order, Painter, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2,
    vec2,
};

/// Short application name.
pub const NAME: &str = "SnapCue";
/// Brand subtitle.
pub const PRODUCT: &str = "Subtitle Studio";
/// Full name (window title, installer).
pub const FULL_NAME: &str = "SnapCue: Subtitle Studio";
/// Duration of the intro in seconds.
pub const SPLASH_SECS: f64 = 1.1;

/// Green «Cue».
pub const MINT: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x97);
/// Blue «Snap».
pub const BLUE: Color32 = Color32::from_rgb(0x4e, 0xa1, 0xf5);
/// Ink black of the mark's background.
pub const INK: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x13);
/// Dark bluish tone of the tile.
pub const TILE: Color32 = Color32::from_rgb(0x0f, 0x16, 0x1e);
/// White of the bars and the text on a dark background.
pub const MIST: Color32 = Color32::from_rgb(0xe7, 0xeb, 0xf2);
/// Grey of the secondary labels on a dark background.
pub const WEAK: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xb2);

/// Animation state of the mark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    /// Progress of the entrance (0 = nothing, 1 = complete).
    pub build: f32,
    /// Seconds for the continuous motion (the sparkle's breathing).
    pub time: f32,
    /// `true` while working (loading): the sparkle rotates and the corners pulse.
    pub busy: bool,
}

impl Pose {
    /// Full, still mark, without continuous animation.
    pub const STILL: Pose = Pose {
        build: 1.0,
        time: 0.0,
        busy: false,
    };

    /// Full mark with the sparkle's gentle breathing.
    pub fn idle(time: f64) -> Self {
        Pose {
            build: 1.0,
            time: time as f32,
            busy: false,
        }
    }

    /// Full mark in the working state.
    pub fn working(time: f64) -> Self {
        Pose {
            build: 1.0,
            time: time as f32,
            busy: true,
        }
    }
}

/// Clamps to 0‥1.
pub fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Progress of a stage running from `start` to `end` within a 0‥1 animation.
pub fn stage(t: f32, start: f32, end: f32) -> f32 {
    if end <= start {
        return if t >= end { 1.0 } else { 0.0 };
    }
    clamp01((t - start) / (end - start))
}

/// Cubic ease-out (fast at the start, smooth at the end).
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = clamp01(t);
    1.0 - (1.0 - t).powi(3)
}

/// Ease-out with a small bounce (overshoots 1.0 and comes back), giving a "lively" feel.
pub fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
}

/// Linear blend of two colors.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = clamp01(t);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Color with its opacity multiplied by `alpha` (0‥1).
pub fn fade(color: Color32, alpha: f32) -> Color32 {
    let a = (color.a() as f32 * clamp01(alpha)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// Vertices of the four-pointed sparkle, rotated by `rotation` radians.
fn sparkle_points(center: Pos2, outer: f32, inner: f32, rotation: f32) -> Vec<Pos2> {
    (0..8)
        .map(|i| {
            let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::FRAC_PI_4 + rotation;
            let radius = if i % 2 == 0 { outer } else { inner };
            center + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect()
}

/// Draws the mark in `rect` (a square). With `tile` it includes the rounded tile.
pub fn paint_mark(painter: &Painter, rect: Rect, pose: Pose, tile: bool) {
    let side = rect.width().min(rect.height());
    let u = side / 100.0;
    let origin = rect.center() - vec2(side, side) / 2.0;
    let at = |x: f32, y: f32| origin + vec2(x, y) * u;
    let build = clamp01(pose.build);
    let breath = 0.5 + 0.5 * (pose.time * 2.2).sin();
    let working = if pose.busy { 1.0 } else { 0.0 };
    // At small sizes the strokes are thickened so they stay legible.
    let bold = if side < 40.0 { 1.45 } else if side < 64.0 { 1.25 } else { 1.0 };

    if tile {
        let appear = ease_out_cubic(stage(build, 0.0, 0.30));
        let body = Rect::from_min_max(at(4.0, 4.0), at(96.0, 96.0));
        painter.rect_filled(body, 24.0 * u, fade(TILE, appear));
        painter.rect_stroke(
            body,
            24.0 * u,
            Stroke::new((1.6 * u).max(1.0), fade(lerp_color(MINT, BLUE, 0.4), 0.55 * appear)),
            egui::StrokeKind::Inside,
        );
    }

    // Soft glow behind the sparkle (translucent concentric circles).
    let glow = ease_out_cubic(stage(build, 0.45, 1.0)) * (0.55 + 0.45 * breath);
    for step in 0..7 {
        let radius = (24.0 - step as f32 * 3.2) * u;
        painter.circle_filled(at(50.0, 38.0), radius, fade(MINT, 0.035 * glow));
    }

    // Viewfinder corners («Snap»): they move in from outside and, while working, pulse inward.
    let corner_in = ease_out_cubic(stage(build, 0.08, 0.55));
    let pulse = working * (0.5 + 0.5 * (pose.time * 5.0).sin()) * 3.0;
    let width = 6.0 * u * bold;
    let arm = 15.0;
    let (low, high) = (24.0, 76.0);
    for (cx, cy, dx, dy, mix) in [
        (low, low, 1.0, 1.0, 0.0),
        (high, low, -1.0, 1.0, 0.5),
        (low, high, 1.0, -1.0, 0.5),
        (high, high, -1.0, -1.0, 1.0),
    ] {
        let out = (1.0 - corner_in) * 14.0 - pulse;
        let (cx, cy) = (cx - dx * out, cy - dy * out);
        let color = fade(lerp_color(MINT, BLUE, mix), corner_in);
        let points = vec![at(cx + dx * arm, cy), at(cx, cy), at(cx, cy + dy * arm)];
        painter.add(Shape::line(points.clone(), Stroke::new(width, color)));
        for point in points {
            painter.circle_filled(point, width / 2.0, color);
        }
    }

    // Playhead and subtitle bars («Cue»).
    let stem = ease_out_cubic(stage(build, 0.40, 0.70));
    if stem > 0.0 {
        let top = 58.0 - 14.0 * stem;
        let w = 3.6 * u * bold;
        painter.line_segment([at(50.0, top), at(50.0, 58.0)], Stroke::new(w, fade(MIST, stem)));
        painter.circle_filled(at(50.0, top), w / 2.0, fade(MIST, stem));
    }
    let bar_h = 5.2 * u * bold.min(1.2);
    let bar1 = ease_out_cubic(stage(build, 0.45, 0.80));
    if bar1 > 0.0 {
        let half = 19.0 * bar1;
        let bar = Rect::from_min_max(at(50.0 - half, 59.5), at(50.0 + half, 59.5) + vec2(0.0, bar_h));
        painter.rect_filled(bar, bar_h / 2.0, fade(MIST, bar1));
    }
    let bar2 = ease_out_cubic(stage(build, 0.55, 0.90));
    if bar2 > 0.0 {
        // While working, the second bar "types": it grows and shrinks.
        let typing = if pose.busy {
            0.55 + 0.45 * (pose.time * 4.0).sin()
        } else {
            1.0
        };
        let half = 10.0 * bar2 * typing;
        let bar = Rect::from_min_max(at(50.0 - half, 69.0), at(50.0 + half, 69.0) + vec2(0.0, bar_h));
        painter.rect_filled(bar, bar_h / 2.0, fade(MINT, bar2));
    }

    // AI sparkle: it enters with a bounce, breathes and, while working, rotates.
    let spark = ease_out_back(stage(build, 0.60, 1.0));
    if spark > 0.0 {
        let scale = spark * (1.0 + 0.07 * breath + 0.10 * working * breath);
        let rotation = if pose.busy {
            pose.time * 2.4
        } else {
            (1.0 - spark.min(1.0)) * -1.2
        };
        let points = sparkle_points(at(50.0, 35.5), 11.5 * u * scale, 3.2 * u * scale, rotation);
        // The star is concave: it is filled as a fan of triangles from the center.
        let color = fade(Color32::from_rgb(0xd8, 0xff, 0xec), clamp01(spark));
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(at(50.0, 35.5), color);
        for point in &points {
            mesh.colored_vertex(*point, color);
        }
        for i in 0..points.len() as u32 {
            mesh.add_triangle(0, i + 1, (i + 1) % points.len() as u32 + 1);
        }
        painter.add(Shape::mesh(mesh));
    }
}

/// Logo typeface: the brand font if it is installed, otherwise the proportional one.
fn brand_font(ctx: &egui::Context, size: f32) -> FontId {
    let family = crate::fonts::brand_family();
    if ctx.fonts(|fonts| fonts.families().contains(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

/// Draws «SnapCue» with a gradient «Cue», letter by letter (`reveal` 0‥1 shows them progressively).
/// `left_center` is the vertical midpoint of the text on the left; returns the width.
pub fn paint_wordmark(painter: &Painter, left_center: Pos2, size: f32, snap: Color32, reveal: f32) -> f32 {
    let font = brand_font(painter.ctx(), size);
    let word = [("S", 0), ("n", 0), ("a", 0), ("p", 0), ("C", 1), ("u", 2), ("e", 3)];
    let mut x = left_center.x;
    for (index, (glyph, gradient)) in word.iter().enumerate() {
        let color = if *gradient == 0 {
            snap
        } else {
            lerp_color(MINT, BLUE, (*gradient as f32 - 1.0) / 2.0)
        };
        let appear = ease_out_cubic(stage(reveal, index as f32 * 0.09, index as f32 * 0.09 + 0.45));
        let galley = painter.layout_no_wrap((*glyph).to_owned(), font.clone(), fade(color, appear));
        let y = left_center.y - galley.size().y / 2.0 + (1.0 - appear) * size * 0.25;
        let width = galley.size().x;
        painter.galley(pos2(x, y), galley, color);
        x += width;
    }
    x - left_center.x
}

/// Width taken by «SnapCue» at that size (to center it or reserve space).
pub fn wordmark_width(ctx: &egui::Context, size: f32) -> f32 {
    let font = brand_font(ctx, size);
    ctx.fonts_mut(|fonts| {
        "SnapCue"
            .chars()
            .map(|c| fonts.layout_no_wrap(c.to_string(), font.clone(), Color32::WHITE).size().x)
            .sum()
    })
}

/// Inline logo (mark + «SnapCue»), vertically aligned with the neighbouring text.
pub fn logo(ui: &mut egui::Ui, height: f32, pose: Pose, snap: Color32) -> egui::Response {
    let text_size = height * 0.78;
    let width = height + height * 0.22 + wordmark_width(ui.ctx(), text_size);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let mark = Rect::from_min_size(rect.min, Vec2::splat(height));
        paint_mark(&painter, mark, pose, true);
        paint_wordmark(
            &painter,
            pos2(mark.right() + height * 0.22, rect.center().y),
            text_size,
            snap,
            1.0,
        );
    }
    response
}

/// Small mark for the menu bar: the sparkle pulses only when the pointer hovers over it.
pub fn menu_mark(ui: &mut egui::Ui, snap: Color32) -> egui::Response {
    let time = ui.input(|i| i.time);
    let size = 20.0;
    let text_size = 15.5;
    let width = size + 6.0 + wordmark_width(ui.ctx(), text_size);
    let (rect, response) = ui.allocate_exact_size(vec2(width, size), Sense::click());
    let hovered = response.hovered();
    let pose = if hovered { Pose::idle(time * 2.5) } else { Pose::STILL };
    let painter = ui.painter_at(rect);
    paint_mark(&painter, Rect::from_min_size(rect.min, Vec2::splat(size)), pose, true);
    paint_wordmark(&painter, pos2(rect.min.x + size + 6.0, rect.center().y), text_size, snap, 1.0);
    if hovered {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    response.on_hover_text(format!("{FULL_NAME} — {}", t!("Acerca de")))
}

/// Loading indicator: the mark in working state (replaces the spinning circle).
pub fn loader(ui: &mut egui::Ui, size: f32) {
    let time = ui.input(|i| i.time);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_mark(&ui.painter_at(rect), rect, Pose::working(time), true);
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

/// Text with tracking (letter spacing) centered on `center`.
fn spaced_text(painter: &Painter, center: Pos2, text: &str, size: f32, color: Color32, spacing: f32) {
    let font = FontId::proportional(size);
    let galleys: Vec<_> = text
        .chars()
        .map(|c| painter.layout_no_wrap(c.to_string(), font.clone(), color))
        .collect();
    let total: f32 = galleys.iter().map(|g| g.size().x).sum::<f32>() + spacing * (galleys.len() as f32 - 1.0);
    let mut x = center.x - total / 2.0;
    for galley in galleys {
        let y = center.y - galley.size().y / 2.0;
        let width = galley.size().x;
        painter.galley(pos2(x, y), galley, color);
        x += width + spacing;
    }
}

/// Paints one frame of the intro on `screen` and returns the global opacity.
/// Kept apart from [`splash`] so that it can be checked without a window.
pub fn paint_splash(painter: &Painter, screen: Rect, t: f64) -> f32 {
    let t = t as f32;
    let fade_out = 1.0 - ease_out_cubic(stage(t, SPLASH_SECS as f32 - 0.4, SPLASH_SECS as f32));
    painter.rect_filled(screen, 0.0, fade(INK, fade_out));

    // Faint "frame" grid and scan beam (the "AI" touch).
    let grid = 28.0;
    let mut x = screen.left() + (screen.width() % grid) / 2.0;
    while x < screen.right() {
        painter.line_segment(
            [pos2(x, screen.top()), pos2(x, screen.bottom())],
            Stroke::new(1.0_f32, fade(MIST, 0.035 * fade_out)),
        );
        x += grid;
    }
    let scan = ease_out_cubic(stage(t, 0.0, 0.6));
    let scan_y = screen.top() + screen.height() * scan;
    for band in 0..14 {
        let alpha = (1.0 - band as f32 / 14.0) * 0.07 * (1.0 - scan) * fade_out;
        painter.rect_filled(
            Rect::from_min_max(
                pos2(screen.left(), scan_y - band as f32 * 3.0 - 3.0),
                pos2(screen.right(), scan_y - band as f32 * 3.0),
            ),
            0.0,
            fade(MINT, alpha),
        );
    }
    if scan < 1.0 {
        painter.line_segment(
            [pos2(screen.left(), scan_y), pos2(screen.right(), scan_y)],
            Stroke::new(1.5_f32, fade(MINT, 0.6 * (1.0 - scan) * fade_out)),
        );
    }

    let center = screen.center();
    let mark_size = (screen.height() * 0.26).clamp(96.0, 168.0);
    let mark_rect = Rect::from_center_size(
        pos2(center.x, center.y - mark_size * 0.28),
        Vec2::splat(mark_size),
    );
    let pose = Pose {
        build: stage(t, 0.03, 0.62),
        time: t,
        busy: false,
    };
    // The whole set fades out (and shrinks a little) at the end.
    let mut group = painter.clone();
    group.set_opacity(fade_out);
    let shrink = 0.92 + 0.08 * fade_out;
    paint_mark(&group, Rect::from_center_size(mark_rect.center(), mark_rect.size() * shrink), pose, true);

    let word_size = mark_size * 0.30;
    let word_width = wordmark_width_painter(painter, word_size);
    paint_wordmark(
        painter,
        pos2(center.x - word_width / 2.0, mark_rect.bottom() + word_size * 0.95),
        word_size,
        fade(MIST, fade_out),
        stage(t, 0.3, 0.85),
    );
    let tagline = ease_out_cubic(stage(t, 0.55, 0.85));
    spaced_text(
        painter,
        pos2(center.x, mark_rect.bottom() + word_size * 1.95),
        &PRODUCT.to_uppercase(),
        (mark_size * 0.085).max(11.0),
        fade(WEAK, tagline * fade_out),
        mark_size * 0.03,
    );
    painter.text(
        pos2(screen.center().x, screen.bottom() - 22.0),
        Align2::CENTER_CENTER,
        t!("Cargando…"),
        FontId::proportional(11.5),
        fade(WEAK, 0.4 * tagline * fade_out),
    );
    fade_out
}

/// Width of «SnapCue» measured with the painter (without access to the context).
fn wordmark_width_painter(painter: &Painter, size: f32) -> f32 {
    wordmark_width(painter.ctx(), size)
}

/// Full-screen intro. `elapsed` is the number of seconds since it started.
/// Returns `false` when it ends (by time, or because the user skipped it).
pub fn splash(ctx: &egui::Context, elapsed: f64) -> bool {
    let skipped = ctx.input(|input| {
        input.pointer.any_pressed()
            || input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
    });
    // The first instant is not skipped: the key or click that opened the app must not skip it.
    if elapsed >= SPLASH_SECS || (skipped && elapsed > 0.1) {
        return false;
    }
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("snapcue-splash"))
        .order(Order::Tooltip)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            // It does not capture the mouse or keyboard: the application is already usable underneath
            // and the intro is just a brief curtain that fades out on its own.
            ui.set_clip_rect(screen);
            paint_splash(ui.painter(), screen, elapsed);
        });
    ctx.request_repaint();
    true
}

/// Window and taskbar icon (256 px PNG generated by `make_brand.py`).
pub fn app_icon() -> egui::IconData {
    const PNG: &[u8] = include_bytes!("../assets/icon-256.png");
    match image::load_from_memory(PNG) {
        Ok(decoded) => {
            let rgba = decoded.to_rgba8();
            egui::IconData {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            }
        }
        Err(_) => egui::IconData::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_ui(f: impl FnMut(&egui::Context)) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
            ..Default::default()
        };
        let mut f = f;
        let _ = ctx.run(input, |ctx| f(ctx));
    }

    #[test]
    fn easing_functions_start_at_zero_and_end_at_one() {
        for ease in [ease_out_cubic as fn(f32) -> f32, ease_out_back] {
            assert!(ease(0.0).abs() < 1e-6);
            assert!((ease(1.0) - 1.0).abs() < 1e-6);
        }
        assert!(ease_out_back(0.7) > 1.0, "el rebote pasa de 1 antes de asentarse");
        assert_eq!(stage(0.5, 0.0, 1.0), 0.5);
        assert_eq!(stage(2.0, 0.0, 1.0), 1.0);
        assert_eq!(stage(-1.0, 0.0, 1.0), 0.0);
    }

    #[test]
    fn colors_mix_and_fade() {
        assert_eq!(lerp_color(MINT, BLUE, 0.0), MINT);
        assert_eq!(lerp_color(MINT, BLUE, 1.0), BLUE);
        assert_eq!(fade(MINT, 0.0).a(), 0);
        assert_eq!(fade(MINT, 1.0), MINT);
    }

    #[test]
    fn the_app_icon_is_the_brand_tile() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // The corners of the icon are transparent and the center is opaque.
        assert_eq!(icon.rgba[3], 0, "esquina transparente");
        let center = ((128 * 256 + 128) * 4 + 3) as usize;
        assert_eq!(icon.rgba[center], 255, "centro opaco");
    }

    #[test]
    fn the_mark_paints_at_every_stage_and_size() {
        run_ui(|ctx| {
            let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, egui::Id::new("t")));
            for side in [16.0, 32.0, 64.0, 160.0] {
                for build in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let pose = Pose { build, time: 1.3, busy: build > 0.5 };
                    paint_mark(&painter, Rect::from_min_size(Pos2::ZERO, Vec2::splat(side)), pose, true);
                }
            }
        });
    }

    #[test]
    fn the_splash_runs_then_ends_by_itself_or_when_skipped() {
        run_ui(|ctx| {
            assert!(splash(ctx, 0.0), "al empezar se muestra");
            assert!(splash(ctx, SPLASH_SECS * 0.5), "a mitad sigue");
            assert!(!splash(ctx, SPLASH_SECS), "al terminar se retira");
        });
        // A key press skips it (after the first instant).
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut still_open = true;
        let _ = ctx.run(input, |ctx| still_open = splash(ctx, 1.0));
        assert!(!still_open, "una tecla omite la presentación");
    }

    #[test]
    fn the_wordmark_has_width_and_the_logo_fits_its_height() {
        run_ui(|ctx| {
            assert!(wordmark_width(ctx, 20.0) > 40.0);
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = logo(ui, 40.0, Pose::STILL, MIST);
                assert!((response.rect.height() - 40.0).abs() < 0.01);
                assert!(response.rect.width() > 120.0);
            });
        });
    }
}
