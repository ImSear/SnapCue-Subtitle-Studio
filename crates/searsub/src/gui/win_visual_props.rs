//! Numeric visual properties (part of the "Position" tab): all the magnitudes that are
//! also edited with the video tools (3D rotation, origin, movement, fade,
//! borders and shadows, colors and alpha, clip) with **live preview** while dragging and
//! applied to **all the selected lines** in a single undo step.

use super::color_editor::color_button;
use super::color_pick::ColorPickTarget;
use super::*;
use crate::linecolor::ColorSlot;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;
use searsub_contracts::SubtitleLine;
use searsub_editor::AssColor;
use searsub_editor::asstags::{self, ClipShape, Tag, TagKind};

/// Pending value to confirm (a numeric row, or several for the rows with multiple fields).
#[derive(Default)]
pub(super) struct PropsPending {
    key: String,
    values: Vec<f32>,
    /// Color being picked in a selector (slot, RGB).
    color: Option<(u8, [u8; 3])>,
}

/// Field of a multi-value row.
struct Field {
    label: &'static str,
    range: std::ops::RangeInclusive<f32>,
    speed: f32,
    suffix: &'static str,
}

fn field(
    label: &'static str,
    range: std::ops::RangeInclusive<f32>,
    speed: f32,
    suffix: &'static str,
) -> Field {
    Field {
        label,
        range,
        speed,
        suffix,
    }
}

impl SearSubApp {
    /// Active line (or the first target).
    fn props_line(&self) -> Option<SubtitleLine> {
        let ids = self.layout_targets_pub();
        let id = self.core.selection.active.or(ids.first().copied())?;
        self.core
            .document()?
            .lines
            .iter()
            .find(|l| l.id == id)
            .cloned()
    }

    /// Preview of putting `tag` (or removing its type) on the visible target lines.
    fn props_preview(&mut self, tag: Option<Tag>, remove: Option<TagKind>) {
        let drafts: Vec<SubtitleLine> = {
            let position = self.core.video.as_ref().map(|v| v.position());
            let ids = self.layout_targets_pub();
            let Some(doc) = self.core.document() else {
                return;
            };
            ids.iter()
                .filter_map(|id| doc.lines.iter().find(|l| l.id == *id))
                .filter(|l| position.is_none_or(|p| l.start.0 <= p.0 && p.0 < l.end.0))
                .map(|l| {
                    let mut line = asstags::parse(&l.text);
                    if let Some(kind) = remove {
                        line.remove(kind);
                    }
                    if let Some(tag) = &tag {
                        line.set(tag.clone());
                    }
                    SubtitleLine {
                        text: line.render(),
                        ..l.clone()
                    }
                })
                .collect()
        };
        let signature = format!("{tag:?}|{remove:?}");
        if self.visual_sig_matches(&signature) {
            return;
        }
        self.core.preview_lines(&drafts);
    }

    /// Writes (or removes) the tag on all target lines: a single undo step.
    pub(super) fn props_commit(&mut self, tag: Option<Tag>, remove: Option<TagKind>) {
        self.core.clear_preview();
        self.visual.reset_preview_signature();
        self.edit_targets(move |_, line| {
            let mut parsed = asstags::parse(&line.text);
            if let Some(kind) = remove {
                parsed.remove(kind);
            }
            if let Some(tag) = &tag {
                parsed.set(tag.clone());
            }
            parsed.render()
        });
    }

    /// `true` if the signature matches the last preview (so it does not need to be resent).
    fn visual_sig_matches(&mut self, signature: &str) -> bool {
        self.visual.matches_or_store(signature)
    }

    /// Multi-field numeric row. Returns `(preview, confirmed)` with the current values.
    fn multi_row(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        key: &str,
        current: Vec<f32>,
        fields: &[Field],
    ) -> (Option<Vec<f32>>, Option<Vec<f32>>) {
        let mut values = match &self.props_pending {
            Some(p) if p.key == key && p.values.len() == current.len() => p.values.clone(),
            _ => current,
        };
        let mut preview = None;
        let mut commit = None;
        widgets::form_row(ui, label, |ui| {
            for (value, f) in values.iter_mut().zip(fields) {
                let response = ui.add(
                    egui::DragValue::new(value)
                        .range(f.range.clone())
                        .speed(f.speed)
                        .prefix(format!("{} ", f.label))
                        .suffix(f.suffix),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::DragValue,
                        true,
                        format!("{label} {}", f.label),
                    )
                });
                if response.changed() {
                    preview = Some(());
                }
                if response.drag_stopped() || response.lost_focus() {
                    commit = Some(());
                }
            }
        });
        if preview.is_some() {
            self.props_pending = Some(PropsPending {
                key: key.to_owned(),
                values: values.clone(),
                color: None,
            });
        }
        if commit.is_some() {
            let pending = self.props_pending.take().filter(|p| p.key == key);
            return (None, pending.map(|p| p.values));
        }
        (preview.map(|_| values), None)
    }

    /// A row with a single numeric tag of the first block.
    fn one_row(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        kind: TagKind,
        own: Option<f32>,
        default: f32,
        f: Field,
        make: impl Fn(f32) -> Tag,
    ) {
        let key = format!("{kind:?}");
        let (preview, commit) = self.multi_row(ui, label, &key, vec![own.unwrap_or(default)], &[f]);
        if let Some(v) = preview {
            self.props_preview(Some(make(v[0])), None);
        }
        if let Some(v) = commit {
            self.props_commit(Some(make(v[0])), None);
        }
    }

    /// "×" button to remove an own tag.
    fn reset_button(&mut self, ui: &mut egui::Ui, tip: &str, kind: TagKind) {
        if widgets::icon_button(ui, icon::ARROW_COUNTER_CLOCKWISE, tip, None, true).clicked() {
            self.props_commit(None, Some(kind));
        }
    }

    /// The numeric sections of the tab.
    pub(super) fn visual_props(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let Some(line) = self.props_line() else {
            return;
        };
        let parsed = asstags::parse(&line.text);
        let num = |kind: TagKind| -> Option<f32> {
            match parsed.get(kind)? {
                Tag::Frx(v)
                | Tag::Fry(v)
                | Tag::Fax(v)
                | Tag::Fay(v)
                | Tag::Xbord(v)
                | Tag::Ybord(v)
                | Tag::Xshad(v)
                | Tag::Yshad(v)
                | Tag::Be(v) => Some(*v),
                _ => None,
            }
        };
        let geo = self.geo_of(&line);
        ui.add_space(theme::space::SM);

        widgets::collapsible(
            ui,
            "props-rot3d",
            icon::CUBE,
            t!("Rotación 3D y cizalla"),
            false,
            |ui| {
                self.one_row(
                    ui,
                    t!("Giro X"),
                    TagKind::Frx,
                    num(TagKind::Frx),
                    0.0,
                    field("", -360.0..=360.0, 0.5, "°"),
                    Tag::Frx,
                );
                self.one_row(
                    ui,
                    t!("Giro Y"),
                    TagKind::Fry,
                    num(TagKind::Fry),
                    0.0,
                    field("", -360.0..=360.0, 0.5, "°"),
                    Tag::Fry,
                );
                self.one_row(
                    ui,
                    t!("Cizalla X"),
                    TagKind::Fax,
                    num(TagKind::Fax),
                    0.0,
                    field("", -5.0..=5.0, 0.01, ""),
                    Tag::Fax,
                );
                self.one_row(
                    ui,
                    t!("Cizalla Y"),
                    TagKind::Fay,
                    num(TagKind::Fay),
                    0.0,
                    field("", -5.0..=5.0, 0.01, ""),
                    Tag::Fay,
                );
                ui.horizontal(|ui| {
                    self.reset_button(ui, t!("Quitar los giros 3D"), TagKind::Frx);
                    ui.label(
                        egui::RichText::new(t!(
                            "(quita \\frx; usa «×» de cada fila para el resto)"
                        ))
                        .size(11.5)
                        .color(tokens.text_weak),
                    );
                });
            },
        );

        widgets::collapsible(
            ui,
            "props-org",
            icon::CROSSHAIR,
            t!("Origen de la rotación"),
            false,
            |ui| {
                let has_org = matches!(parsed.get(TagKind::Org), Some(Tag::Org(..)));
                let (p, c) = self.multi_row(
                    ui,
                    t!("Origen (\\org)"),
                    "org",
                    vec![geo.org.0, geo.org.1],
                    &[
                        field("X", -20000.0..=20000.0, 1.0, ""),
                        field("Y", -20000.0..=20000.0, 1.0, ""),
                    ],
                );
                if let Some(v) = p {
                    self.props_preview(Some(Tag::Org(v[0], v[1])), None);
                }
                if let Some(v) = c {
                    self.props_commit(Some(Tag::Org(v[0], v[1])), None);
                }
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(if has_org {
                            t!("origen propio (\\org)")
                        } else {
                            t!("origen = punto de anclaje")
                        })
                        .size(12.0)
                        .color(if has_org {
                            tokens.accent
                        } else {
                            tokens.text_weak
                        }),
                    );
                    if has_org {
                        self.reset_button(ui, t!("Quitar \\org"), TagKind::Org);
                    }
                });
            },
        );

        widgets::collapsible(
            ui,
            "props-move",
            icon::ARROW_BEND_DOWN_RIGHT,
            t!("Movimiento (\\move)"),
            false,
            |ui| {
                let (x1, y1, x2, y2) =
                    geo.mv
                        .unwrap_or((geo.anchor.0, geo.anchor.1, geo.anchor.0, geo.anchor.1));
                let times = match parsed.get(TagKind::Move) {
                    Some(Tag::Move {
                        t: Some((a, b)), ..
                    }) => Some((*a, *b)),
                    _ => None,
                };
                let (p, c) = self.multi_row(
                    ui,
                    t!("Inicio"),
                    "move-a",
                    vec![x1, y1],
                    &[
                        field("X", -20000.0..=20000.0, 1.0, ""),
                        field("Y", -20000.0..=20000.0, 1.0, ""),
                    ],
                );
                let make = |a: &[f32], b: (f32, f32), t: Option<(i32, i32)>| Tag::Move {
                    x1: a[0],
                    y1: a[1],
                    x2: b.0,
                    y2: b.1,
                    t,
                };
                if let Some(v) = p {
                    self.props_preview(Some(make(&v, (x2, y2), times)), None);
                }
                if let Some(v) = c {
                    self.props_commit(Some(make(&v, (x2, y2), times)), None);
                }
                let (p, c) = self.multi_row(
                    ui,
                    t!("Fin"),
                    "move-b",
                    vec![x2, y2],
                    &[
                        field("X", -20000.0..=20000.0, 1.0, ""),
                        field("Y", -20000.0..=20000.0, 1.0, ""),
                    ],
                );
                let make_b = |b: &[f32], a: (f32, f32), t: Option<(i32, i32)>| Tag::Move {
                    x1: a.0,
                    y1: a.1,
                    x2: b[0],
                    y2: b[1],
                    t,
                };
                if let Some(v) = p {
                    self.props_preview(Some(make_b(&v, (x1, y1), times)), None);
                }
                if let Some(v) = c {
                    self.props_commit(Some(make_b(&v, (x1, y1), times)), None);
                }
                let (t1, t2) = times.unwrap_or((0, 0));
                let (p, c) = self.multi_row(
                    ui,
                    t!("Tiempos"),
                    "move-t",
                    vec![t1 as f32, t2 as f32],
                    &[
                        field(t!("de"), 0.0..=600000.0, 10.0, " ms"),
                        field(t!("a"), 0.0..=600000.0, 10.0, " ms"),
                    ],
                );
                let make_t = |v: &[f32]| {
                    let t = (v[1] > v[0]).then_some((v[0] as i32, v[1] as i32));
                    Tag::Move { x1, y1, x2, y2, t }
                };
                if let Some(v) = p {
                    self.props_preview(Some(make_t(&v)), None);
                }
                if let Some(v) = c {
                    self.props_commit(Some(make_t(&v)), None);
                }
                ui.horizontal(|ui| {
                if geo.mv.is_some() {
                    self.reset_button(ui, t!("Quitar el movimiento"), TagKind::Move);
                }
                if ui.button(t!("Movimiento periódico…")).on_hover_text(t!("Abre las animaciones de movimiento (mover cada N segundos, flotar, balanceo, órbita)")).clicked() {
                    self.fx.category = Some(searsub_editor::fx::Category::Movimiento);
                    self.focus_tab(DockTab::Fx);
                }
            });
            },
        );

        widgets::collapsible(
            ui,
            "props-fade",
            icon::GRADIENT,
            t!("Desvanecimiento"),
            false,
            |ui| {
                let has_fad = matches!(parsed.get(TagKind::Fad), Some(Tag::Fad(..)));
                let (p, c) = self.multi_row(
                    ui,
                    t!("Fundido"),
                    "fad",
                    vec![geo.fad.0 as f32, geo.fad.1 as f32],
                    &[
                        field(t!("entra"), 0.0..=60000.0, 10.0, " ms"),
                        field(t!("sale"), 0.0..=60000.0, 10.0, " ms"),
                    ],
                );
                if let Some(v) = p {
                    self.props_preview(Some(Tag::Fad(v[0] as i32, v[1] as i32)), None);
                }
                if let Some(v) = c {
                    self.props_commit(Some(Tag::Fad(v[0] as i32, v[1] as i32)), None);
                }
                if has_fad {
                    self.reset_button(ui, t!("Quitar \\fad"), TagKind::Fad);
                }
            },
        );

        widgets::collapsible(
            ui,
            "props-borders",
            icon::SQUARE,
            t!("Bordes, sombras y desenfoque"),
            false,
            |ui| {
                self.one_row(
                    ui,
                    t!("Borde X"),
                    TagKind::Xbord,
                    num(TagKind::Xbord),
                    0.0,
                    field("", 0.0..=100.0, 0.1, ""),
                    Tag::Xbord,
                );
                self.one_row(
                    ui,
                    t!("Borde Y"),
                    TagKind::Ybord,
                    num(TagKind::Ybord),
                    0.0,
                    field("", 0.0..=100.0, 0.1, ""),
                    Tag::Ybord,
                );
                self.one_row(
                    ui,
                    t!("Sombra X"),
                    TagKind::Xshad,
                    num(TagKind::Xshad),
                    0.0,
                    field("", -100.0..=100.0, 0.1, ""),
                    Tag::Xshad,
                );
                self.one_row(
                    ui,
                    t!("Sombra Y"),
                    TagKind::Yshad,
                    num(TagKind::Yshad),
                    0.0,
                    field("", -100.0..=100.0, 0.1, ""),
                    Tag::Yshad,
                );
                self.one_row(
                    ui,
                    t!("Suavizado"),
                    TagKind::Be,
                    num(TagKind::Be),
                    0.0,
                    field("", 0.0..=20.0, 0.1, ""),
                    Tag::Be,
                );
            },
        );

        let mut recent_colors = self.settings.settings().recent_colors.clone();
        widgets::collapsible(
            ui,
            "props-colors",
            icon::PALETTE,
            t!("Colores y transparencia"),
            false,
            |ui| {
                for (slot, name) in [
                    (1u8, t!("Texto")),
                    (2, t!("Karaoke")),
                    (3, t!("Contorno")),
                    (4, t!("Sombra")),
                ] {
                    let own = match parsed.get(TagKind::Color(slot)) {
                        Some(Tag::Color(_, c)) => Some(*c),
                        _ => None,
                    };
                    let own_alpha = match parsed.get(TagKind::Alpha(slot)) {
                        Some(Tag::Alpha(_, a)) => Some(*a),
                        _ => None,
                    };
                    let mut rgb = match (&self.props_pending, own) {
                        (
                            Some(PropsPending {
                                color: Some((s, rgb)),
                                ..
                            }),
                            _,
                        ) if *s == slot => *rgb,
                        (_, Some(c)) => [c.r, c.g, c.b],
                        _ => [255, 255, 255],
                    };
                    let mut alpha = own_alpha.unwrap_or(0) as f32;
                    let target = ColorPickTarget::EditAreaSlot(match slot {
                        1 => ColorSlot::Primary,
                        2 => ColorSlot::Secondary,
                        3 => ColorSlot::Outline,
                        _ => ColorSlot::Shadow,
                    });
                    widgets::form_row(ui, name, |ui| {
                        let mut eyedropper = false;
                        let response = color_button(
                            ui,
                            egui::Id::new(("visual-props-color", slot)),
                            &mut rgb,
                            &mut recent_colors,
                            &mut eyedropper,
                        );
                        if eyedropper {
                            self.arm_color_pick(target);
                        }
                        if response.changed() {
                            self.props_pending = Some(PropsPending {
                                key: format!("color{slot}"),
                                values: Vec::new(),
                                color: Some((slot, rgb)),
                            });
                            self.props_preview(
                                Some(Tag::Color(slot, AssColor::rgb(rgb[0], rgb[1], rgb[2]))),
                                None,
                            );
                        }
                        let a = ui.add(
                            egui::DragValue::new(&mut alpha)
                                .range(0.0..=255.0)
                                .prefix("α "),
                        );
                        a.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::DragValue,
                                true,
                                tf!("Transparencia de {name}", name = name),
                            )
                        });
                        if a.changed() {
                            self.props_preview(Some(Tag::Alpha(slot, alpha as u8)), None);
                        }
                        if a.drag_stopped() || a.lost_focus() {
                            self.props_commit(Some(Tag::Alpha(slot, alpha as u8)), None);
                        }
                        if own.is_some() {
                            self.reset_button(
                                ui,
                                t!("Quitar el color propio"),
                                TagKind::Color(slot),
                            );
                        }
                    });
                }
                // The chosen color is confirmed on mouse release (a single undo step).
                let pending_color = self.props_pending.as_ref().and_then(|p| p.color);
                if let Some((slot, rgb)) = pending_color {
                    if ui.input(|i| i.pointer.any_released()) {
                        self.props_pending = None;
                        self.props_commit(
                            Some(Tag::Color(slot, AssColor::rgb(rgb[0], rgb[1], rgb[2]))),
                            None,
                        );
                    }
                }
            },
        );
        if recent_colors != self.settings.settings().recent_colors {
            self.settings.settings_mut().recent_colors = recent_colors;
        }

        widgets::collapsible(ui, "props-clip", icon::CROP, t!("Recorte"), false, |ui| {
            let (rect, inverse) = match parsed.get(TagKind::Clip) {
                Some(Tag::Clip {
                    shape: ClipShape::Rect(a, b, c, d),
                    inverse,
                    ..
                }) => (Some((*a, *b, *c, *d)), *inverse),
                _ => (None, false),
            };
            let (resx, resy) = self.script_resolution_f32();
            let cur = rect.unwrap_or((0.0, 0.0, resx, resy));
            let (p, c) = self.multi_row(
                ui,
                t!("Esquinas"),
                "clip",
                vec![cur.0, cur.1, cur.2, cur.3],
                &[
                    field("x1", -20000.0..=20000.0, 1.0, ""),
                    field("y1", -20000.0..=20000.0, 1.0, ""),
                    field("x2", -20000.0..=20000.0, 1.0, ""),
                    field("y2", -20000.0..=20000.0, 1.0, ""),
                ],
            );
            let make = |v: &[f32], inv: bool| Tag::Clip {
                inverse: inv,
                shape: ClipShape::Rect(v[0], v[1], v[2], v[3]),
                scale: None,
            };
            if let Some(v) = p {
                self.props_preview(Some(make(&v, inverse)), None);
            }
            if let Some(v) = c {
                self.props_commit(Some(make(&v, inverse)), None);
            }
            ui.horizontal(|ui| {
                let mut inv = inverse;
                if ui
                    .add_enabled(
                        rect.is_some(),
                        egui::Checkbox::new(&mut inv, t!("Recorte inverso (\\iclip)")),
                    )
                    .changed()
                {
                    self.props_commit(Some(make(&[cur.0, cur.1, cur.2, cur.3], inv)), None);
                }
                if matches!(parsed.get(TagKind::Clip), Some(Tag::Clip { .. })) {
                    self.reset_button(ui, t!("Quitar el recorte"), TagKind::Clip);
                }
            });
        });
    }
}
