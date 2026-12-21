//! Visual tools over the video (visual typesetting): a vertical bar
//! with the tools and, depending on the one chosen, handles dragged over the frame:
//!
//! | Tool | Key | Tags it writes |
//! |---|---|---|
//! | Select | V | — (click picks the line under the pointer) |
//! | Position | P | `\pos` |
//! | Move | M | `\move` (start and end handles) |
//! | Rotate Z | Z | `\frz`, `\org` |
//! | Rotate X/Y | R | `\frx`, `\fry` |
//! | Scale | S | `\fscx`, `\fscy` (side = X, bottom = Y, corner = both) |
//! | Clip | C | `\clip` / `\iclip` (Alt = inverted) |
//! | Vector clip | Shift+C | `\clip(m … l …)` |
//! | Fade | F | `\fad` |
//!
//! All of them edit the selected lines **at the same time**, with a live preview while dragging
//! and a single undo step on release. Esc cancels the gesture.

use super::win_style_manager::to_def;
use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;
use snapcue_contracts::SubtitleLine;
use snapcue_editor::StyleDef;
use snapcue_editor::asstags::effective;
use snapcue_editor::asstags::{self, ClipShape, Tag, TagKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum VisualTool {
    Select,
    #[default]
    Position,
    Move,
    RotZ,
    RotXY,
    Scale,
    Clip,
    VClip,
    Fade,
}

impl VisualTool {
    pub const ALL: [VisualTool; 9] = [
        VisualTool::Select,
        VisualTool::Position,
        VisualTool::Move,
        VisualTool::RotZ,
        VisualTool::RotXY,
        VisualTool::Scale,
        VisualTool::Clip,
        VisualTool::VClip,
        VisualTool::Fade,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VisualTool::Select => t!("Seleccionar"),
            VisualTool::Position => t!("Posición"),
            VisualTool::Move => t!("Mover"),
            VisualTool::RotZ => t!("Rotar (Z)"),
            VisualTool::RotXY => t!("Rotar (X/Y)"),
            VisualTool::Scale => t!("Escala"),
            VisualTool::Clip => t!("Recorte"),
            VisualTool::VClip => t!("Recorte vectorial"),
            VisualTool::Fade => t!("Desvanecimiento"),
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            VisualTool::Select => icon::CURSOR,
            VisualTool::Position => icon::ARROWS_OUT_CARDINAL,
            VisualTool::Move => icon::ARROW_BEND_DOWN_RIGHT,
            VisualTool::RotZ => icon::ARROW_CLOCKWISE,
            VisualTool::RotXY => icon::ARROWS_CLOCKWISE,
            VisualTool::Scale => icon::ARROWS_OUT,
            VisualTool::Clip => icon::CROP,
            VisualTool::VClip => icon::POLYGON,
            VisualTool::Fade => icon::GRADIENT,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            VisualTool::Select => "V",
            VisualTool::Position => "P",
            VisualTool::Move => "M",
            VisualTool::RotZ => "Z",
            VisualTool::RotXY => "R",
            VisualTool::Scale => "S",
            VisualTool::Clip => "C",
            VisualTool::VClip => t!("Mayús+C"),
            VisualTool::Fade => "F",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            VisualTool::Select => t!(
                "Clic elige el subtítulo bajo el puntero (Ctrl añade); doble clic edita el texto"
            ),
            VisualTool::Position => t!("Arrastra el asa para mover (Mayús bloquea el eje)"),
            VisualTool::Move => {
                t!("● inicio y ◆ fin del movimiento: arrastra el fin para crear un \\move")
            }
            VisualTool::RotZ => {
                t!("Arrastra el asa alrededor del origen (Mayús: pasos de 15°); ◇ mueve el origen")
            }
            VisualTool::RotXY => {
                t!("Arrastra: horizontal = giro Y, vertical = giro X (Mayús bloquea el eje)")
            }
            VisualTool::Scale => t!("Lado = ancho, borde inferior = alto, esquina = ambos"),
            VisualTool::Clip => t!(
                "Arrastra en el vídeo para recortar (Alt = recorte inverso); las esquinas se ajustan"
            ),
            VisualTool::VClip => {
                t!("Clic añade puntos; doble clic o Intro cierra el recorte; Esc cancela")
            }
            VisualTool::Fade => {
                t!("Arrastra los extremos de la barra: entrada y salida del fundido")
            }
        }
    }
}

/// What is being dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Handle {
    Pos,
    MoveStart,
    MoveEnd,
    Org,
    RotZ,
    RotXY,
    ScaleX,
    ScaleY,
    ScaleBoth,
    Corner(u8),
    ClipNew,
    FadeIn,
    FadeOut,
}

/// Geometry of a line needed to edit it visually (script coordinates).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LineGeo {
    pub anchor: (f32, f32),
    pub org: (f32, f32),
    /// `(left, top, right, bottom)` approximate box of the text.
    pub rect: (f32, f32, f32, f32),
    pub frx: f32,
    pub fry: f32,
    pub frz: f32,
    pub sx: f32,
    pub sy: f32,
    pub mv: Option<(f32, f32, f32, f32)>,
    pub clip: Option<(f32, f32, f32, f32)>,
    pub fad: (i32, i32),
    pub dur_ms: i32,
}

/// Text with the numbers being adjusted when dragging `handle` (script coordinates).
fn readout(handle: Handle, geo: &LineGeo) -> String {
    match handle {
        Handle::Pos => format!("{:.0}, {:.0}", geo.anchor.0, geo.anchor.1),
        Handle::MoveStart | Handle::MoveEnd => match geo.mv {
            Some((x1, y1, x2, y2)) => tf!(
                "inicio {x1:.0}, {y1:.0}  →  fin {x2:.0}, {y2:.0}",
                x1 = x1,
                y1 = y1,
                x2 = x2,
                y2 = y2
            ),
            None => format!("{:.0}, {:.0}", geo.anchor.0, geo.anchor.1),
        },
        Handle::Org => tf!("origen {x:.0}, {y:.0}", x = geo.org.0, y = geo.org.1),
        Handle::RotZ => tf!("rotación Z {angle:.1}°", angle = geo.frz),
        Handle::RotXY => format!("X {:.1}°  ·  Y {:.1}°", geo.frx, geo.fry),
        Handle::ScaleX | Handle::ScaleY | Handle::ScaleBoth => {
            tf!("ancho {x:.0} %  ·  alto {y:.0} %", x = geo.sx, y = geo.sy)
        }
        Handle::Corner(_) | Handle::ClipNew => match geo.clip {
            Some((l, t, r, b)) => tf!(
                "recorte {l:.0}, {t:.0}  →  {r:.0}, {b:.0}",
                l = l,
                t = t,
                r = r,
                b = b
            ),
            None => t!("recorte").to_owned(),
        },
        Handle::FadeIn | Handle::FadeOut => tf!(
            "entrada {in_ms} ms · salida {out_ms} ms",
            in_ms = geo.fad.0,
            out_ms = geo.fad.1
        ),
    }
}

/// Result of a gesture, applicable to any line with its own geometry.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Gesture {
    Pos {
        dx: f32,
        dy: f32,
    },
    MoveStart {
        dx: f32,
        dy: f32,
    },
    MoveEnd {
        dx: f32,
        dy: f32,
    },
    Org {
        dx: f32,
        dy: f32,
    },
    RotZ {
        delta: f32,
        snap: bool,
    },
    RotXY {
        dfrx: f32,
        dfry: f32,
    },
    Scale {
        kx: f32,
        ky: f32,
    },
    Clip {
        rect: (f32, f32, f32, f32),
        inverse: bool,
    },
    VClip {
        path: String,
    },
    Fade {
        in_ms: i32,
        out_ms: i32,
    },
}

fn r1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

fn r2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// Applies a gesture to the text of a line with that line's geometry.
pub(super) fn apply_gesture(gesture: &Gesture, geo: &LineGeo, text: &str) -> String {
    let mut line = asstags::parse(text);
    let existing_t = match line.get(TagKind::Move) {
        Some(Tag::Move { t, .. }) => *t,
        _ => None,
    };
    let (ax, ay) = geo.anchor;
    match gesture {
        Gesture::Pos { dx, dy } => line.set(Tag::Pos((ax + dx).round(), (ay + dy).round())),
        Gesture::MoveStart { dx, dy } => {
            let (x1, y1, x2, y2) = geo.mv.unwrap_or((ax, ay, ax, ay));
            line.set(Tag::Move {
                x1: (x1 + dx).round(),
                y1: (y1 + dy).round(),
                x2: x2.round(),
                y2: y2.round(),
                t: existing_t,
            });
        }
        Gesture::MoveEnd { dx, dy } => {
            let (x1, y1, x2, y2) = geo.mv.unwrap_or((ax, ay, ax, ay));
            line.set(Tag::Move {
                x1: x1.round(),
                y1: y1.round(),
                x2: (x2 + dx).round(),
                y2: (y2 + dy).round(),
                t: existing_t,
            });
        }
        Gesture::Org { dx, dy } => {
            line.set(Tag::Org((geo.org.0 + dx).round(), (geo.org.1 + dy).round()))
        }
        Gesture::RotZ { delta, snap } => {
            let mut v = geo.frz + delta;
            if *snap {
                v = (v / 15.0).round() * 15.0;
            }
            line.set(Tag::Frz(r2(v)));
        }
        Gesture::RotXY { dfrx, dfry } => {
            if dfrx.abs() > f32::EPSILON {
                line.set(Tag::Frx(r1(geo.frx + dfrx)));
            }
            if dfry.abs() > f32::EPSILON {
                line.set(Tag::Fry(r1(geo.fry + dfry)));
            }
        }
        Gesture::Scale { kx, ky } => {
            if (kx - 1.0).abs() > 1e-4 {
                line.set(Tag::Fscx(r1((geo.sx * kx).clamp(1.0, 2000.0))));
            }
            if (ky - 1.0).abs() > 1e-4 {
                line.set(Tag::Fscy(r1((geo.sy * ky).clamp(1.0, 2000.0))));
            }
        }
        Gesture::Clip { rect, inverse } => {
            let (l, t, r, b) = *rect;
            line.set(Tag::Clip {
                inverse: *inverse,
                shape: ClipShape::Rect(l.round(), t.round(), r.round(), b.round()),
                scale: None,
            });
        }
        Gesture::VClip { path } => line.set(Tag::Clip {
            inverse: false,
            shape: ClipShape::Vector(path.clone()),
            scale: None,
        }),
        Gesture::Fade { in_ms, out_ms } => {
            let (mut a, mut b) = ((*in_ms).max(0), (*out_ms).max(0));
            if a + b > geo.dur_ms && a + b > 0 {
                let k = geo.dur_ms as f32 / (a + b) as f32;
                a = (a as f32 * k) as i32;
                b = (b as f32 * k) as i32;
            }
            line.set(Tag::Fad(a, b));
        }
    }
    line.render()
}

/// Angle (degrees, counterclockwise with the Y axis pointing down) of the vector `v`.
pub(super) fn angle_deg(v: egui::Vec2) -> f32 {
    (-v.y).atan2(v.x).to_degrees()
}

/// Angle difference normalized to `(-180, 180]`.
pub(super) fn angle_delta(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    d
}

/// Scale ratio when dragging a handle that was at `start` to `now`, relative to `anchor`
/// (all on screen). If the handle is almost on the anchor, the difference relative to the text size is used.
pub(super) fn scale_ratio(anchor: f32, start: f32, now: f32, extent: f32) -> f32 {
    let d0 = start - anchor;
    if d0.abs() >= (extent * 0.25).max(8.0) {
        ((now - anchor) / d0).clamp(0.05, 20.0)
    } else {
        (1.0 + (now - start) / extent.max(20.0)).clamp(0.05, 20.0)
    }
}

/// Points of a path `m x y l x y …` (straight lines only; `None` if it has curves or other commands).
pub(super) fn parse_vector_path(path: &str) -> Option<Vec<(f32, f32)>> {
    let mut points = Vec::new();
    let mut numbers: Vec<f32> = Vec::new();
    for token in path.split_whitespace() {
        match token {
            "m" | "l" | "n" => {}
            "b" | "s" | "p" | "c" => return None,
            _ => numbers.push(token.parse::<f32>().ok()?),
        }
    }
    if numbers.len() < 6 || numbers.len() % 2 != 0 {
        return None;
    }
    for pair in numbers.chunks(2) {
        points.push((pair[0], pair[1]));
    }
    Some(points)
}

/// Path `m x y l x y …` built from some points.
pub(super) fn vector_path(points: &[(f32, f32)]) -> String {
    let mut path = format!("m {} {}", fmt_pt(points[0].0), fmt_pt(points[0].1));
    path.push_str(" l");
    for p in &points[1..] {
        path.push_str(&format!(" {} {}", fmt_pt(p.0), fmt_pt(p.1)));
    }
    path
}

/// State of the visual tools.
#[derive(Default)]
pub(super) struct VisualState {
    pub tool: VisualTool,
    grab: Option<Grab>,
    /// Points of the vector clip in progress (script coordinates).
    vclip: Vec<(f32, f32)>,
    /// Line whose existing vector clip is loaded for editing.
    vclip_line: Option<u64>,
    last_sig: Option<String>,
    /// Last gesture of the handle being dragged: the handles and the numbers are drawn with its result.
    live: Option<Gesture>,
}

#[derive(Clone)]
struct Grab {
    handle: Handle,
    start: egui::Pos2,
    geo: LineGeo,
}

impl VisualState {
    /// `true` while a handle gesture is in progress.
    pub(super) fn is_grabbing(&self) -> bool {
        self.grab.is_some()
    }

    /// Escape cancels a drag or a vector-clip in progress, so the table must not also clear its selection.
    pub(super) fn consumes_escape(&self) -> bool {
        self.grab.is_some() || !self.vclip.is_empty()
    }

    /// `true` if `sig` is the signature of the last preview sent; otherwise it stores it.
    pub(super) fn matches_or_store(&mut self, sig: &str) -> bool {
        if self.last_sig.as_deref() == Some(sig) {
            return true;
        }
        self.last_sig = Some(sig.to_owned());
        false
    }

    pub(super) fn reset_preview_signature(&mut self) {
        self.last_sig = None;
    }
}

impl SnapCueApp {
    /// Geometry of a line for the tools.
    pub(super) fn geo_of(&self, line: &SubtitleLine) -> LineGeo {
        let res = self.script_resolution_f32();
        let parsed = asstags::parse(&line.text);
        let style: StyleDef = self
            .style_for(&line.style)
            .as_ref()
            .and_then(to_def)
            .unwrap_or_else(StyleDef::default_style);
        let eff = effective(&parsed, &style);
        let mv = match parsed.get(TagKind::Move) {
            Some(Tag::Move { x1, y1, x2, y2, .. }) => Some((*x1, *y1, *x2, *y2)),
            _ => None,
        };
        let anchor = match (mv, eff.pos) {
            (Some((x1, y1, _, _)), _) => (x1, y1),
            (None, Some(p)) => p,
            _ => self.anchor_of(line),
        };
        let org = match parsed.get(TagKind::Org) {
            Some(Tag::Org(x, y)) => (*x, *y),
            _ => anchor,
        };
        let clip = match parsed.get(TagKind::Clip) {
            Some(Tag::Clip {
                shape: ClipShape::Rect(a, b, c, d),
                ..
            }) => Some((*a, *b, *c, *d)),
            _ => None,
        };
        let fad = match parsed.get(TagKind::Fad) {
            Some(Tag::Fad(a, b)) => (*a, *b),
            _ => (0, 0),
        };
        LineGeo {
            anchor,
            org,
            rect: self.line_script_rect(line, res),
            frx: eff.rot_x,
            fry: eff.rot_y,
            frz: eff.rot_z,
            sx: eff.scale_x,
            sy: eff.scale_y,
            mv,
            clip,
            fad,
            dur_ms: (((line.end.0 - line.start.0) / 1000) as i32).max(1),
        }
    }

    /// Target lines visible now on the video.
    fn visible_targets(&self) -> Vec<SubtitleLine> {
        let position = self
            .core
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default();
        let ids = self.layout_targets_pub();
        self.core
            .document()
            .map(|d| {
                ids.iter()
                    .filter_map(|id| d.lines.iter().find(|l| l.id == *id))
                    .filter(|l| l.start.0 <= position.0 && position.0 < l.end.0)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Writes the gesture to all target lines (a single undo step).
    pub(super) fn commit_gesture(&mut self, gesture: &Gesture) {
        self.core.clear_preview();
        self.visual.last_sig = None;
        self.visual.live = None;
        let gesture = gesture.clone();
        self.edit_targets(move |app, line| apply_gesture(&gesture, &app.geo_of(line), &line.text));
    }

    pub(super) fn preview_gesture(&mut self, gesture: &Gesture) {
        let signature = format!("{gesture:?}");
        if self.visual.last_sig.as_deref() == Some(signature.as_str()) {
            return;
        }
        self.visual.last_sig = Some(signature);
        let drafts: Vec<SubtitleLine> = self
            .visible_targets()
            .into_iter()
            .map(|mut line| {
                line.text = apply_gesture(gesture, &self.geo_of(&line), &line.text);
                line
            })
            .collect();
        self.core.preview_lines(&drafts);
    }

    fn cancel_gesture(&mut self) {
        self.visual.grab = None;
        self.visual.live = None;
        self.core.clear_preview();
        self.visual.last_sig = None;
    }

    /// Draws the bar and the handles of the active tool.
    pub(super) fn visual_tools(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        frame: egui::Rect,
        view: &egui::Response,
    ) {
        // Choosing an area for OCR owns the mouse over the picture: the handles do not move a subtitle meanwhile.
        if !self.layout_tool_active() || self.core.video.is_none() || self.video_region_armed() {
            if self.visual.grab.take().is_some() {
                self.core.clear_preview();
            }
            return;
        }
        let tokens = theme::current(ui.ctx());
        // Tool keys: only with the pointer over the video and without typing in a field.
        if view.hovered() && !ui.ctx().wants_keyboard_input() {
            let pressed = |key: egui::Key| {
                ui.input(|i| i.key_pressed(key) && !i.modifiers.command && !i.modifiers.alt)
            };
            let shift = ui.input(|i| i.modifiers.shift);
            for (key, tool) in [
                (egui::Key::V, VisualTool::Select),
                (egui::Key::P, VisualTool::Position),
                (egui::Key::M, VisualTool::Move),
                (egui::Key::Z, VisualTool::RotZ),
                (egui::Key::R, VisualTool::RotXY),
                (egui::Key::S, VisualTool::Scale),
                (egui::Key::F, VisualTool::Fade),
            ] {
                if pressed(key) {
                    self.visual.tool = tool;
                }
            }
            if pressed(egui::Key::C) {
                self.visual.tool = if shift {
                    VisualTool::VClip
                } else {
                    VisualTool::Clip
                };
            }
        }
        let tool = self.visual.tool;
        // Esc cancels the gesture in progress.
        if ui.input(|i| i.key_pressed(egui::Key::Escape))
            && (self.visual.grab.is_some() || !self.visual.vclip.is_empty())
        {
            self.cancel_gesture();
            self.visual.vclip.clear();
        }
        match tool {
            VisualTool::Position => self.layout_handles(ui, area, frame),
            VisualTool::Select => self.select_tool(ui, frame, view),
            VisualTool::VClip => self.vclip_tool(ui, frame, view),
            _ => self.handle_tool(ui, area, frame, tool, &tokens),
        }
    }

    /// Tools in the top bar of the video (next to the zoom, in the same row). With `compact`
    /// (narrow panel) only the active tool is shown, plus a dropdown with the others.
    pub(super) fn visual_toolbar_inline(
        &mut self,
        ui: &mut egui::Ui,
        bar: egui::Rect,
        compact: bool,
    ) {
        let rect = egui::Rect::from_min_size(bar.min, egui::vec2(bar.width(), 38.0))
            .shrink2(egui::vec2(6.0, 3.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 2.0;
        let mut chosen: Option<VisualTool> = None;
        if compact {
            let current = self.visual.tool;
            child
                .menu_button(format!("{}  {}", current.glyph(), current.label()), |ui| {
                    for tool in VisualTool::ALL {
                        let label = format!("{}  {}  ({})", tool.glyph(), tool.label(), tool.key());
                        if ui
                            .selectable_label(tool == current, label)
                            .on_hover_text(tool.hint())
                            .clicked()
                        {
                            chosen = Some(tool);
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(t!("Herramienta visual activa"));
        } else {
            for tool in VisualTool::ALL {
                let active = self.visual.tool == tool;
                let tip = format!("{} ({}) — {}", tool.label(), tool.key(), tool.hint());
                if widgets::icon_toggle(&mut child, tool.glyph(), &tip, None, active).clicked() {
                    chosen = Some(tool);
                }
            }
        }
        if let Some(tool) = chosen {
            self.visual.tool = tool;
            self.visual.vclip.clear();
            self.cancel_gesture();
        }
        child.add_space(4.0);
        if widgets::icon_button(
            &mut child,
            icon::SLIDERS_HORIZONTAL,
            t!("Propiedades numéricas (pestaña Posición)"),
            None,
            true,
        )
        .clicked()
        {
            self.focus_tab(DockTab::Layout);
        }
    }

    fn select_tool(&mut self, ui: &mut egui::Ui, frame: egui::Rect, view: &egui::Response) {
        // Marks of the visible lines.
        let tokens = theme::current(ui.ctx());
        let (resx, resy) = self.script_resolution_f32();
        let painter = ui.painter_at(frame);
        let to_screen = |x: f32, y: f32| {
            egui::pos2(
                frame.left() + x / resx * frame.width(),
                frame.top() + y / resy * frame.height(),
            )
        };
        let position = self
            .core
            .video
            .as_ref()
            .map(|v| v.position())
            .unwrap_or_default();
        let lines: Vec<SubtitleLine> = self
            .core
            .document()
            .map(|d| {
                d.lines
                    .iter()
                    .filter(|l| !l.comment && l.start.0 <= position.0 && position.0 < l.end.0)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for line in &lines {
            let (l, t, r, b) = self.line_script_rect(line, (resx, resy));
            let rect = egui::Rect::from_min_max(to_screen(l, t), to_screen(r, b));
            let selected = self.core.selection.selected.contains(&line.id)
                || self.core.selection.active == Some(line.id);
            painter.rect_stroke(
                rect,
                2.0,
                egui::Stroke::new(
                    if selected { 1.5_f32 } else { 1.0_f32 },
                    if selected {
                        tokens.accent
                    } else {
                        egui::Color32::from_white_alpha(70)
                    },
                ),
                egui::StrokeKind::Outside,
            );
        }
        if view.clicked() {
            if let Some(pointer) = view.interact_pointer_pos() {
                let point = (
                    (pointer.x - frame.left()) / frame.width().max(1.0) * resx,
                    (pointer.y - frame.top()) / frame.height().max(1.0) * resy,
                );
                let refs: Vec<&SubtitleLine> = lines.iter().collect();
                if let Some(id) = self.line_under_point(&refs, point, (resx, resy)) {
                    let additive = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
                    self.core.selection.select(id, additive);
                }
            }
        }
    }

    fn vclip_tool(&mut self, ui: &mut egui::Ui, frame: egui::Rect, view: &egui::Response) {
        let tokens = theme::current(ui.ctx());
        let (resx, resy) = self.script_resolution_f32();
        let painter = ui.painter_at(frame);
        let to_screen = |p: (f32, f32)| {
            egui::pos2(
                frame.left() + p.0 / resx * frame.width(),
                frame.top() + p.1 / resy * frame.height(),
            )
        };
        let to_script = |p: egui::Pos2| {
            (
                r1((p.x - frame.left()) / frame.width().max(1.0) * resx),
                r1((p.y - frame.top()) / frame.height().max(1.0) * resy),
            )
        };

        // If the active line already has a straight-line vector clip, it is loaded for editing.
        let active = self.core.selection.active;
        if self.visual.vclip.is_empty() && self.visual.vclip_line != active {
            self.visual.vclip_line = active;
            let existing = active
                .and_then(|id| {
                    self.core
                        .document()
                        .and_then(|d| d.lines.iter().find(|l| l.id == id))
                })
                .and_then(|l| match asstags::parse(&l.text).get(TagKind::Clip) {
                    Some(Tag::Clip {
                        shape: ClipShape::Vector(path),
                        ..
                    }) => parse_vector_path(path),
                    _ => None,
                });
            if let Some(points) = existing {
                self.visual.vclip = points;
            }
        }
        let editing_existing = self.visual.vclip_line == active
            && active
                .and_then(|id| {
                    self.core
                        .document()
                        .and_then(|d| d.lines.iter().find(|l| l.id == id))
                })
                .is_some_and(|l| {
                    matches!(
                        asstags::parse(&l.text).get(TagKind::Clip),
                        Some(Tag::Clip {
                            shape: ClipShape::Vector(_),
                            ..
                        })
                    )
                });

        let mut finish = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut changed = false;
        // Handles of the points (drag moves; Alt+click removes).
        let mut remove: Option<usize> = None;
        let mut over_handle = false;
        let points = self.visual.vclip.clone();
        let mut moved = points.clone();
        for (i, point) in points.iter().enumerate() {
            let at = to_screen(*point);
            let response = ui
                .interact(
                    egui::Rect::from_center_size(at, egui::vec2(18.0, 18.0)),
                    egui::Id::new(("vclip-point", i)),
                    egui::Sense::click_and_drag(),
                )
                .on_hover_cursor(egui::CursorIcon::Move)
                .on_hover_text(t!("Arrastra para mover el punto · Alt+clic lo quita"));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    tf!("Punto {index} del recorte", index = i + 1),
                )
            });
            over_handle |= response.hovered() || response.dragged();
            if response.clicked() && ui.input(|inp| inp.modifiers.alt) && points.len() > 3 {
                remove = Some(i);
            }
            if response.dragged() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    moved[i] = to_script(pointer);
                }
            }
            if response.drag_stopped() {
                changed = true;
            }
        }
        if let Some(i) = remove {
            moved.remove(i);
            changed = true;
        }
        let drawn = moved.clone();
        // Click on an empty area: adds a point.
        if !over_handle && remove.is_none() {
            if view.double_clicked() {
                finish = true;
            } else if view.clicked() {
                if let Some(p) = view.interact_pointer_pos() {
                    moved.push(to_script(p));
                    changed = true;
                }
            }
        }
        if moved != points {
            self.visual.vclip = moved.clone();
        }
        for pair in drawn.windows(2) {
            painter.line_segment(
                [to_screen(pair[0]), to_screen(pair[1])],
                egui::Stroke::new(1.5_f32, tokens.accent),
            );
        }
        if drawn.len() >= 3 {
            painter.line_segment(
                [to_screen(drawn[drawn.len() - 1]), to_screen(drawn[0])],
                egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.6)),
            );
        } else if let (Some(last), Some(pointer)) =
            (drawn.last(), ui.input(|i| i.pointer.hover_pos()))
        {
            painter.line_segment(
                [to_screen(*last), pointer],
                egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.6)),
            );
        }
        for p in &drawn {
            painter.circle_filled(to_screen(*p), 4.5, tokens.accent);
            painter.circle_stroke(
                to_screen(*p),
                6.5,
                egui::Stroke::new(1.5_f32, egui::Color32::WHITE),
            );
        }
        let points = self.visual.vclip.clone();
        if points.len() >= 3 {
            // An existing clip is updated after each change; a new one is closed with Enter or double click.
            if (editing_existing && changed) || finish {
                let path = vector_path(&points);
                if finish {
                    self.visual.vclip.clear();
                    self.visual.vclip_line = None;
                }
                self.commit_gesture(&Gesture::VClip { path });
            } else if changed || self.visual.last_sig.is_none() {
                self.preview_gesture(&Gesture::VClip {
                    path: vector_path(&points),
                });
            }
        }
    }

    /// Tools with draggable handles (move, rotations, scale, rectangular clip, fade).
    fn handle_tool(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Rect,
        frame: egui::Rect,
        tool: VisualTool,
        tokens: &theme::Tokens,
    ) {
        let (resx, resy) = self.script_resolution_f32();
        let scale = egui::vec2(frame.width() / resx, frame.height() / resy);
        let to_screen =
            |p: (f32, f32)| egui::pos2(frame.left() + p.0 * scale.x, frame.top() + p.1 * scale.y);
        let targets = self.visible_targets();
        let painter = ui.painter_at(area);
        let Some(active_line) = self
            .core
            .selection
            .active
            .and_then(|id| targets.iter().find(|l| l.id == id))
            .or(targets.first())
            .cloned()
        else {
            let galley = painter.layout_no_wrap(
                t!("Ninguna línea seleccionada se muestra aquí: ve a su inicio").to_owned(),
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
            let rect = egui::Align2::CENTER_TOP.anchor_size(
                egui::pos2(area.center().x, area.top() + 46.0),
                galley.size() + egui::vec2(16.0, 8.0),
            );
            painter.rect_filled(rect, 6.0, egui::Color32::from_black_alpha(170));
            painter.galley(
                rect.min + egui::vec2(8.0, 4.0),
                galley,
                egui::Color32::WHITE,
            );
            return;
        };
        // While dragging, the handles and numbers follow the pointer: the gesture's result is drawn.
        let geo = match (&self.visual.grab, &self.visual.live) {
            (Some(grab), Some(gesture)) => {
                let mut preview = active_line.clone();
                preview.text = apply_gesture(gesture, &grab.geo, &active_line.text);
                self.geo_of(&preview)
            }
            _ => self.geo_of(&active_line),
        };
        // Marks of the other lines.
        for line in targets.iter().filter(|l| l.id != active_line.id) {
            let g = self.geo_of(line);
            painter.circle_filled(to_screen(g.anchor), 4.0, tokens.info);
            painter.circle_stroke(
                to_screen(g.anchor),
                6.0,
                egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
            );
        }
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let shift = ui.input(|i| i.modifiers.shift);
        let alt = ui.input(|i| i.modifiers.alt);

        // List of handles (position on screen and appearance).
        struct H {
            handle: Handle,
            at: egui::Pos2,
            kind: u8, // 0 circle, 1 diamond, 2 square, 3 small ring
            cursor: egui::CursorIcon,
            label: &'static str,
        }
        let mut handles: Vec<H> = Vec::new();
        let anchor_s = to_screen(geo.anchor);
        let org_s = to_screen(geo.org);
        let rect_s = egui::Rect::from_min_max(
            to_screen((geo.rect.0, geo.rect.1)),
            to_screen((geo.rect.2, geo.rect.3)),
        );
        match tool {
            VisualTool::Move => {
                let (s, e) = match geo.mv {
                    Some((x1, y1, x2, y2)) => (to_screen((x1, y1)), to_screen((x2, y2))),
                    None => (anchor_s, anchor_s + egui::vec2(18.0, 0.0)),
                };
                handles.push(H {
                    handle: Handle::MoveStart,
                    at: s,
                    kind: 0,
                    cursor: egui::CursorIcon::Move,
                    label: t!("Asa de inicio del movimiento"),
                });
                handles.push(H {
                    handle: Handle::MoveEnd,
                    at: e,
                    kind: 1,
                    cursor: egui::CursorIcon::Move,
                    label: t!("Asa de fin del movimiento"),
                });
                painter.line_segment([s, e], egui::Stroke::new(1.5_f32, tokens.accent));
            }
            VisualTool::RotZ => {
                let radius = 80.0;
                let theta = geo.frz.to_radians();
                painter.circle_stroke(
                    org_s,
                    radius,
                    egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.7)),
                );
                let at = org_s + egui::vec2(theta.cos(), -theta.sin()) * radius;
                painter.line_segment(
                    [org_s, at],
                    egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.7)),
                );
                handles.push(H {
                    handle: Handle::RotZ,
                    at,
                    kind: 0,
                    cursor: egui::CursorIcon::Grab,
                    label: t!("Asa de rotación Z"),
                });
                handles.push(H {
                    handle: Handle::Org,
                    at: org_s,
                    kind: 3,
                    cursor: egui::CursorIcon::Move,
                    label: t!("Origen de la rotación"),
                });
            }
            VisualTool::RotXY => {
                let at = anchor_s + egui::vec2(110.0, 0.0);
                painter.line_segment(
                    [anchor_s, at],
                    egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.7)),
                );
                painter.circle_filled(anchor_s, 3.0, tokens.accent);
                handles.push(H {
                    handle: Handle::RotXY,
                    at,
                    kind: 2,
                    cursor: egui::CursorIcon::Grab,
                    label: t!("Asa de rotación X/Y"),
                });
            }
            VisualTool::Scale => {
                painter.rect_stroke(
                    rect_s,
                    0.0,
                    egui::Stroke::new(1.0_f32, tokens.accent.gamma_multiply(0.8)),
                    egui::StrokeKind::Outside,
                );
                handles.push(H {
                    handle: Handle::ScaleX,
                    at: egui::pos2(rect_s.right(), rect_s.center().y),
                    kind: 2,
                    cursor: egui::CursorIcon::ResizeHorizontal,
                    label: t!("Asa de ancho"),
                });
                handles.push(H {
                    handle: Handle::ScaleY,
                    at: egui::pos2(rect_s.center().x, rect_s.bottom()),
                    kind: 2,
                    cursor: egui::CursorIcon::ResizeVertical,
                    label: t!("Asa de alto"),
                });
                handles.push(H {
                    handle: Handle::ScaleBoth,
                    at: rect_s.right_bottom(),
                    kind: 0,
                    cursor: egui::CursorIcon::ResizeNwSe,
                    label: t!("Asa de ancho y alto"),
                });
            }
            VisualTool::Clip => {
                if let Some((l, t, r, b)) = geo.clip {
                    let clip_s = egui::Rect::from_min_max(
                        to_screen((l.min(r), t.min(b))),
                        to_screen((l.max(r), t.max(b))),
                    );
                    painter.rect_stroke(
                        clip_s,
                        0.0,
                        egui::Stroke::new(1.5_f32, tokens.warning),
                        egui::StrokeKind::Outside,
                    );
                    for (i, p) in [
                        clip_s.left_top(),
                        clip_s.right_top(),
                        clip_s.right_bottom(),
                        clip_s.left_bottom(),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        handles.push(H {
                            handle: Handle::Corner(i as u8),
                            at: p,
                            kind: 2,
                            cursor: egui::CursorIcon::ResizeNwSe,
                            label: t!("Esquina del recorte"),
                        });
                    }
                }
            }
            VisualTool::Fade => {
                let bar = fade_bar(frame);
                let w = bar.width();
                let dur = geo.dur_ms.max(1) as f32;
                painter.rect_filled(bar, 3.0, egui::Color32::from_black_alpha(170));
                let in_x = bar.left() + geo.fad.0 as f32 / dur * w;
                let out_x = bar.right() - geo.fad.1 as f32 / dur * w;
                painter.rect_filled(
                    egui::Rect::from_min_max(bar.left_top(), egui::pos2(in_x, bar.bottom())),
                    3.0,
                    tokens.accent.gamma_multiply(0.45),
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(egui::pos2(out_x, bar.top()), bar.right_bottom()),
                    3.0,
                    tokens.accent.gamma_multiply(0.45),
                );
                handles.push(H {
                    handle: Handle::FadeIn,
                    at: egui::pos2(in_x, bar.center().y),
                    kind: 2,
                    cursor: egui::CursorIcon::ResizeHorizontal,
                    label: t!("Asa de entrada del fundido"),
                });
                handles.push(H {
                    handle: Handle::FadeOut,
                    at: egui::pos2(out_x, bar.center().y),
                    kind: 2,
                    cursor: egui::CursorIcon::ResizeHorizontal,
                    label: t!("Asa de salida del fundido"),
                });
                let text = tf!(
                    "Entrada {in_ms} ms  ·  Salida {out_ms} ms",
                    in_ms = geo.fad.0,
                    out_ms = geo.fad.1
                );
                let galley = painter.layout_no_wrap(
                    text,
                    egui::FontId::monospace(13.0),
                    egui::Color32::WHITE,
                );
                let pill = egui::Align2::CENTER_CENTER.anchor_size(
                    egui::pos2(bar.center().x, bar.top() - 18.0),
                    galley.size() + egui::vec2(16.0, 8.0),
                );
                painter.rect_filled(pill, 6.0, egui::Color32::from_black_alpha(200));
                painter.galley(
                    pill.min + egui::vec2(8.0, 4.0),
                    galley,
                    egui::Color32::WHITE,
                );
            }
            _ => {}
        }

        // Clip creation zone (below the handles, so that these take precedence).
        let mut create_response = None;
        if tool == VisualTool::Clip {
            create_response = Some(ui.interact(
                frame,
                egui::Id::new("visual-clip-create"),
                egui::Sense::drag(),
            ));
        }

        // Interaction of each handle.
        let mut started: Option<(Handle, egui::Pos2)> = None;
        let mut released = false;
        for h in &handles {
            let hit = egui::Rect::from_center_size(h.at, egui::vec2(26.0, 26.0));
            let active = self
                .visual
                .grab
                .as_ref()
                .is_some_and(|g| g.handle == h.handle);
            let response = ui
                .interact(
                    hit,
                    egui::Id::new(("visual-handle", format!("{:?}", h.handle))),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(h.cursor)
                .on_hover_text(h.label);
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, h.label));
            let color = if active || response.hovered() {
                tokens.accent
            } else {
                egui::Color32::WHITE
            };
            let fill = if h.kind == 3 {
                egui::Color32::TRANSPARENT
            } else {
                tokens.accent
            };
            match h.kind {
                1 => {
                    let r = 8.0;
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            h.at + egui::vec2(0.0, -r),
                            h.at + egui::vec2(r, 0.0),
                            h.at + egui::vec2(0.0, r),
                            h.at + egui::vec2(-r, 0.0),
                        ],
                        fill,
                        egui::Stroke::new(2.0_f32, egui::Color32::WHITE),
                    ));
                }
                2 => {
                    let r = egui::Rect::from_center_size(h.at, egui::vec2(11.0, 11.0));
                    painter.rect_filled(r, 2.0, fill);
                    painter.rect_stroke(
                        r,
                        2.0,
                        egui::Stroke::new(2.0_f32, color),
                        egui::StrokeKind::Outside,
                    );
                }
                3 => {
                    painter.circle_stroke(h.at, 6.0, egui::Stroke::new(2.0_f32, color));
                    painter.circle_filled(h.at, 1.5, color);
                }
                _ => {
                    painter.circle_filled(h.at, 7.0, fill);
                    painter.circle_stroke(h.at, 9.0, egui::Stroke::new(2.0_f32, color));
                }
            }
            if response.drag_started() {
                started = Some((h.handle, pointer.unwrap_or(h.at)));
            }
            if response.drag_stopped() && active {
                released = true;
            }
        }
        if let Some(response) = &create_response {
            if response.drag_started() && started.is_none() {
                started = Some((Handle::ClipNew, pointer.unwrap_or(frame.center())));
            }
            if response.drag_stopped()
                && self
                    .visual
                    .grab
                    .as_ref()
                    .is_some_and(|g| g.handle == Handle::ClipNew)
            {
                released = true;
            }
        }
        if let Some((handle, start)) = started {
            self.visual.grab = Some(Grab {
                handle,
                start,
                geo: geo.clone(),
            });
        }
        if let (Some(grab), Some(at)) = (self.visual.grab.as_ref(), pointer) {
            if !matches!(grab.handle, Handle::FadeIn | Handle::FadeOut) {
                let text = readout(grab.handle, &geo);
                let galley = painter.layout_no_wrap(
                    text,
                    egui::FontId::monospace(13.0),
                    egui::Color32::WHITE,
                );
                let mut pill = egui::Rect::from_min_size(
                    at + egui::vec2(16.0, -34.0),
                    galley.size() + egui::vec2(16.0, 8.0),
                );
                if pill.right() > area.right() - 4.0 {
                    pill = pill.translate(egui::vec2(-(pill.width() + 32.0), 0.0));
                }
                if pill.top() < area.top() + 4.0 {
                    pill = pill.translate(egui::vec2(0.0, 52.0));
                }
                painter.rect_filled(pill, 6.0, egui::Color32::from_black_alpha(205));
                painter.rect_stroke(
                    pill,
                    6.0,
                    egui::Stroke::new(1.0_f32, tokens.accent),
                    egui::StrokeKind::Inside,
                );
                painter.galley(
                    pill.min + egui::vec2(8.0, 4.0),
                    galley,
                    egui::Color32::WHITE,
                );
            }
        }

        // Gesture in progress.
        let Some(grab) = self.visual.grab.clone() else {
            return;
        };
        let Some(now) = pointer else {
            return;
        };
        let to_script = |p: egui::Pos2| {
            (
                (p.x - frame.left()) / scale.x.max(1e-3),
                (p.y - frame.top()) / scale.y.max(1e-3),
            )
        };
        let delta = {
            let mut d = (now - grab.start) / scale;
            if shift {
                if d.x.abs() >= d.y.abs() {
                    d.y = 0.0;
                } else {
                    d.x = 0.0;
                }
            }
            d
        };
        let g0 = &grab.geo;
        // Keep the whole selection rigid. The radius is in screen points, independent of zoom.
        let mut delta = delta;
        if self.settings.settings().safe_zone && matches!(grab.handle, Handle::Pos) && !alt {
            let align = |origin:f32, d:f32, span:f32, zoom:f32| {
                if d == 0.0 || zoom <= 0.0 { return d }
                for fraction in [0.05, 0.10, 0.50, 0.90, 0.95] {
                    let offset = span * fraction / zoom - origin;
                    if (offset - d).abs() * zoom <= 5.0 { return offset }
                }
                d
            };
            delta.x = align(g0.anchor.0, delta.x, frame.width(), scale.x);
            delta.y = align(g0.anchor.1, delta.y, frame.height(), scale.y);
        }
        let gesture = match grab.handle {
            Handle::Pos => Gesture::Pos {
                dx: delta.x,
                dy: delta.y,
            },
            Handle::MoveStart => Gesture::MoveStart {
                dx: delta.x,
                dy: delta.y,
            },
            Handle::MoveEnd => Gesture::MoveEnd {
                dx: delta.x,
                dy: delta.y,
            },
            Handle::Org => Gesture::Org {
                dx: delta.x,
                dy: delta.y,
            },
            Handle::RotZ => {
                let org = to_screen(g0.org);
                Gesture::RotZ {
                    delta: angle_delta(angle_deg(grab.start - org), angle_deg(now - org)),
                    snap: shift,
                }
            }
            Handle::RotXY => {
                let d = now - grab.start;
                let (dx, dy) = if shift {
                    if d.x.abs() >= d.y.abs() {
                        (d.x, 0.0)
                    } else {
                        (0.0, d.y)
                    }
                } else {
                    (d.x, d.y)
                };
                Gesture::RotXY {
                    dfrx: r1(dy * 0.35),
                    dfry: r1(dx * 0.35),
                }
            }
            Handle::ScaleX | Handle::ScaleY | Handle::ScaleBoth => {
                let a = to_screen(g0.anchor);
                let w = (g0.rect.2 - g0.rect.0) * scale.x;
                let h = (g0.rect.3 - g0.rect.1) * scale.y;
                let kx = scale_ratio(a.x, grab.start.x, now.x, w);
                let ky = scale_ratio(a.y, grab.start.y, now.y, h);
                match grab.handle {
                    Handle::ScaleX => Gesture::Scale { kx, ky: 1.0 },
                    Handle::ScaleY => Gesture::Scale { kx: 1.0, ky },
                    _ => {
                        let k = (kx + ky) / 2.0;
                        Gesture::Scale { kx: k, ky: k }
                    }
                }
            }
            Handle::ClipNew => {
                let (sx, sy) = to_script(grab.start);
                let (nx, ny) = to_script(now);
                Gesture::Clip {
                    rect: (sx.min(nx), sy.min(ny), sx.max(nx), sy.max(ny)),
                    inverse: alt,
                }
            }
            Handle::Corner(i) => {
                let (l, t, r, b) = g0.clip.unwrap_or(g0.rect);
                let (nx, ny) = to_script(now);
                let rect = match i {
                    0 => (nx, ny, r, b),
                    1 => (l, ny, nx, b),
                    2 => (l, t, nx, ny),
                    _ => (nx, t, r, ny),
                };
                Gesture::Clip {
                    rect: (
                        rect.0.min(rect.2),
                        rect.1.min(rect.3),
                        rect.0.max(rect.2),
                        rect.1.max(rect.3),
                    ),
                    inverse: alt,
                }
            }
            Handle::FadeIn | Handle::FadeOut => {
                let bar = fade_bar(frame);
                let dur = g0.dur_ms.max(1) as f32;
                let ms = |x: f32| ((x / bar.width().max(1.0)) * dur).round() as i32;
                match grab.handle {
                    Handle::FadeIn => Gesture::Fade {
                        in_ms: ms((now.x - bar.left()).clamp(0.0, bar.width())),
                        out_ms: g0.fad.1,
                    },
                    _ => Gesture::Fade {
                        in_ms: g0.fad.0,
                        out_ms: ms((bar.right() - now.x).clamp(0.0, bar.width())),
                    },
                }
            }
        };
        if released {
            self.visual.grab = None;
            self.commit_gesture(&gesture);
        } else {
            self.preview_gesture(&gesture);
            self.visual.live = Some(gesture);
            ui.ctx().request_repaint();
        }
    }

    /// Identifiers of the target lines (selected plus the active one), in table order.
    pub(super) fn layout_targets_pub(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.core.selection.selected.iter().copied().collect();
        if let Some(active) = self.core.selection.active {
            if !ids.contains(&active) {
                ids.push(active);
            }
        }
        ids
    }
}

/// Fade bar: over the bottom edge of the frame.
fn fade_bar(frame: egui::Rect) -> egui::Rect {
    let w = frame.width() * 0.6;
    egui::Rect::from_min_size(
        egui::pos2(frame.center().x - w / 2.0, frame.bottom() - 34.0),
        egui::vec2(w, 14.0),
    )
}

fn fmt_pt(v: f32) -> String {
    asstags::fmt_num(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geo() -> LineGeo {
        LineGeo {
            anchor: (960.0, 980.0),
            org: (960.0, 980.0),
            rect: (800.0, 940.0, 1120.0, 1000.0),
            frx: 0.0,
            fry: 0.0,
            frz: 0.0,
            sx: 100.0,
            sy: 100.0,
            mv: None,
            clip: None,
            fad: (0, 0),
            dur_ms: 4000,
        }
    }

    #[test]
    fn the_live_geometry_follows_the_gesture_and_the_readout_shows_the_numbers() {
        // The geometry drawn while dragging is the result of the gesture, not the initial one.
        let g0 = geo();
        let after = apply_gesture(
            &Gesture::Fade {
                in_ms: 300,
                out_ms: 500,
            },
            &g0,
            "x",
        );
        assert_eq!(after, r"{\fad(300,500)}x");
        let mut live = g0.clone();
        live.fad = (300, 500);
        assert_eq!(
            readout(Handle::FadeIn, &live),
            "entrada 300 ms · salida 500 ms"
        );
        live.frz = 33.25;
        assert!(
            readout(Handle::RotZ, &live).contains("33.2")
                || readout(Handle::RotZ, &live).contains("33.3")
        );
        live.sx = 120.0;
        live.sy = 80.0;
        assert_eq!(
            readout(Handle::ScaleBoth, &live),
            "ancho 120 %  ·  alto 80 %"
        );
        live.mv = Some((10.0, 20.0, 30.0, 40.0));
        assert_eq!(
            readout(Handle::MoveEnd, &live),
            "inicio 10, 20  →  fin 30, 40"
        );
    }

    #[test]
    fn position_replaces_pos_and_move_and_rounds() {
        let g = Gesture::Pos {
            dx: 10.4,
            dy: -20.6,
        };
        assert_eq!(apply_gesture(&g, &geo(), "Hola"), r"{\pos(970,959)}Hola");
        assert_eq!(
            apply_gesture(&g, &geo(), r"{\an8\move(0,0,5,5)}Hola"),
            r"{\an8\pos(970,959)}Hola"
        );
    }

    #[test]
    fn move_handles_edit_start_or_end_and_keep_the_timing() {
        let start = apply_gesture(&Gesture::MoveStart { dx: 40.0, dy: 0.0 }, &geo(), "Hola");
        assert_eq!(start, r"{\move(1000,980,960,980)}Hola");
        let mut with_move = geo();
        with_move.mv = Some((100.0, 100.0, 300.0, 100.0));
        let end = apply_gesture(
            &Gesture::MoveEnd { dx: 0.0, dy: 50.0 },
            &with_move,
            r"{\move(100,100,300,100,200,900)}x",
        );
        assert_eq!(end, r"{\move(100,100,300,150,200,900)}x");
    }

    #[test]
    fn rotation_adds_the_delta_and_snaps_to_15_degrees() {
        let mut g = geo();
        g.frz = 10.0;
        assert_eq!(
            apply_gesture(
                &Gesture::RotZ {
                    delta: 20.0,
                    snap: false
                },
                &g,
                "x"
            ),
            r"{\frz30}x"
        );
        assert_eq!(
            apply_gesture(
                &Gesture::RotZ {
                    delta: 17.0,
                    snap: true
                },
                &g,
                "x"
            ),
            r"{\frz30}x",
            "27 → 30 (múltiplo de 15)"
        );
        assert_eq!(
            apply_gesture(
                &Gesture::RotXY {
                    dfrx: 12.5,
                    dfry: -8.0
                },
                &geo(),
                "x"
            ),
            r"{\frx12.5\fry-8}x"
        );
        assert_eq!(
            apply_gesture(
                &Gesture::RotXY {
                    dfrx: 0.0,
                    dfry: 5.0
                },
                &geo(),
                "x"
            ),
            r"{\fry5}x",
            "solo el eje que se mueve"
        );
        assert_eq!(
            apply_gesture(&Gesture::Org { dx: 5.0, dy: -5.0 }, &geo(), "x"),
            r"{\org(965,975)}x"
        );
    }

    #[test]
    fn scale_multiplies_by_the_ratio_on_the_chosen_axes() {
        let mut g = geo();
        g.sx = 80.0;
        assert_eq!(
            apply_gesture(&Gesture::Scale { kx: 1.5, ky: 1.0 }, &g, "x"),
            r"{\fscx120}x"
        );
        assert_eq!(
            apply_gesture(&Gesture::Scale { kx: 1.0, ky: 2.0 }, &g, "x"),
            r"{\fscy200}x"
        );
        assert_eq!(
            apply_gesture(&Gesture::Scale { kx: 1.25, ky: 1.25 }, &geo(), "x"),
            r"{\fscx125\fscy125}x"
        );
        assert_eq!(
            apply_gesture(&Gesture::Scale { kx: 1.0, ky: 1.0 }, &geo(), "x"),
            "x",
            "sin cambio no escribe nada"
        );
    }

    #[test]
    fn clip_fade_and_vector_clip_write_their_tags() {
        let g = Gesture::Clip {
            rect: (10.4, 20.0, 300.0, 200.6),
            inverse: false,
        };
        assert_eq!(apply_gesture(&g, &geo(), "x"), r"{\clip(10,20,300,201)}x");
        let inv = Gesture::Clip {
            rect: (0.0, 0.0, 5.0, 5.0),
            inverse: true,
        };
        assert_eq!(apply_gesture(&inv, &geo(), "x"), r"{\iclip(0,0,5,5)}x");
        assert_eq!(
            apply_gesture(
                &Gesture::Fade {
                    in_ms: 300,
                    out_ms: 500
                },
                &geo(),
                "x"
            ),
            r"{\fad(300,500)}x"
        );
        // The fade never exceeds the line's duration: it is split proportionally.
        let mut short = geo();
        short.dur_ms = 400;
        assert_eq!(
            apply_gesture(
                &Gesture::Fade {
                    in_ms: 300,
                    out_ms: 500
                },
                &short,
                "x"
            ),
            r"{\fad(150,250)}x"
        );
        assert_eq!(
            apply_gesture(
                &Gesture::Fade {
                    in_ms: -5,
                    out_ms: 0
                },
                &geo(),
                "x"
            ),
            r"{\fad(0,0)}x"
        );
        let vector = Gesture::VClip {
            path: "m 0 0 l 10 0 10 10".into(),
        };
        assert_eq!(
            apply_gesture(&vector, &geo(), "x"),
            r"{\clip(m 0 0 l 10 0 10 10)}x"
        );
    }

    #[test]
    fn gestures_only_touch_their_own_tags() {
        let text = r"{\an8\fs50\1c&H00FF00&\pos(1,2)}Hola";
        assert_eq!(
            apply_gesture(
                &Gesture::RotZ {
                    delta: 10.0,
                    snap: false
                },
                &geo(),
                text
            ),
            r"{\an8\fs50\1c&H00FF00&\pos(1,2)\frz10}Hola"
        );
        assert_eq!(
            apply_gesture(&Gesture::Pos { dx: 0.0, dy: 0.0 }, &geo(), text),
            r"{\an8\fs50\1c&H00FF00&\pos(960,980)}Hola"
        );
    }

    #[test]
    fn angles_are_measured_counterclockwise_and_deltas_wrap() {
        assert!((angle_deg(egui::vec2(1.0, 0.0))).abs() < 1e-4);
        assert!(
            (angle_deg(egui::vec2(0.0, -1.0)) - 90.0).abs() < 1e-4,
            "arriba en pantalla = 90°"
        );
        assert!((angle_deg(egui::vec2(-1.0, 0.0)).abs() - 180.0).abs() < 1e-4);
        assert!(
            (angle_delta(170.0, -170.0) - 20.0).abs() < 1e-4,
            "cruza el corte de ±180°"
        );
        assert!((angle_delta(-170.0, 170.0) + 20.0).abs() < 1e-4);
        assert!((angle_delta(10.0, 40.0) - 30.0).abs() < 1e-4);
    }

    #[test]
    fn scale_ratio_follows_the_distance_to_the_anchor_or_falls_back_to_the_extent() {
        // Handle at 100 px from the anchor, dragged to 150: ×1.5.
        assert!((scale_ratio(0.0, 100.0, 150.0, 200.0) - 1.5).abs() < 1e-4);
        // Handle over the anchor (right alignment): uses the text size (200 px): +50 px → ×1.25.
        assert!((scale_ratio(100.0, 100.0, 150.0, 200.0) - 1.25).abs() < 1e-4);
        // Reasonable limits.
        assert!(scale_ratio(0.0, 100.0, -1000.0, 200.0) >= 0.05);
        assert!(scale_ratio(0.0, 100.0, 100000.0, 200.0) <= 20.0);
    }

    #[test]
    fn vector_paths_round_trip_and_curves_are_not_editable() {
        let points = vec![(0.0, 0.0), (100.0, 0.0), (100.5, 50.0)];
        let path = vector_path(&points);
        assert_eq!(path, "m 0 0 l 100 0 100.5 50");
        assert_eq!(parse_vector_path(&path), Some(points));
        assert_eq!(
            parse_vector_path("m 0 0 l 10 10 20 0"),
            Some(vec![(0.0, 0.0), (10.0, 10.0), (20.0, 0.0)])
        );
        assert_eq!(
            parse_vector_path("m 0 0 b 1 1 2 2 3 3"),
            None,
            "las curvas no se editan"
        );
        assert_eq!(parse_vector_path("m 0 0 l 10"), None, "pares incompletos");
        assert_eq!(
            parse_vector_path("m 0 0 l 1 1"),
            None,
            "menos de tres puntos"
        );
        assert_eq!(parse_vector_path("m a b l c d e f"), None);
    }

    #[test]
    fn every_tool_has_a_unique_key_label_and_hint() {
        let keys: std::collections::BTreeSet<&str> =
            VisualTool::ALL.iter().map(|t| t.key()).collect();
        let labels: std::collections::BTreeSet<&str> =
            VisualTool::ALL.iter().map(|t| t.label()).collect();
        assert_eq!((keys.len(), labels.len()), (9, 9));
        assert!(
            VisualTool::ALL
                .iter()
                .all(|t| !t.hint().is_empty() && !t.glyph().is_empty())
        );
    }
}
