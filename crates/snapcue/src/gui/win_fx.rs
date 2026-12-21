//! "Animations" tab: gallery of the 30 engine effects (`snapcue_editor::fx`) with their
//! parameters, live preview on the video and application to the chosen lines in a single
//! undo step.

use super::color_editor::color_button;
use super::color_pick::ColorPickTarget;
use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;
use snapcue_contracts::SubtitleLine;
use snapcue_editor::AssColor;
use snapcue_editor::asstags::TagKind;
use snapcue_editor::fx::{self, Category, FxInfo, FxParams};
use std::collections::BTreeMap;

/// Which lines the effect is applied to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum FxScope {
    Selected,
    All,
    Style,
}

pub(super) struct FxState {
    pub selected: Option<&'static str>,
    pub category: Option<Category>,
    pub search: String,
    pub scope: FxScope,
    pub style: String,
    pub live: bool,
    /// Colors chosen for the effects that accept them (`glow`, `k_flash`, `k_glow`).
    pub colors: BTreeMap<String, [u8; 3]>,
    /// Signature of the last preview sent to the video.
    pub preview_sig: Option<String>,
}

#[derive(Default)]
pub(super) struct EffectHistory {
    // Bound the per-document history independently of video and undo caches.
    originals: BTreeMap<u64, (String, String, String, String)>,
    bytes: usize,
}
impl EffectHistory {
    fn record(&mut self, original: &SubtitleLine, output: &SubtitleLine) {
        let cost = original.text.len() + original.effect.len() + output.text.len() + output.effect.len();
        if cost > 512 * 1024 { return; }
        if self.bytes + cost > 512 * 1024 || self.originals.len() >= 2048 {
            self.originals.clear();
            self.bytes = 0;
        }
        let (text,effect) = match self.originals.get(&original.id) {
            Some((text,effect,after,marker)) if original.text == *after && original.effect == *marker =>
                (text.clone(),effect.clone()),
            _ => (original.text.clone(),original.effect.clone()),
        };
        self.bytes += cost;
        self.originals.insert(original.id, (text, effect, output.text.clone(), output.effect.clone()));
    }
    fn restore(&self, line: &mut SubtitleLine) -> bool {
        let Some((text,effect,after,marker)) = self.originals.get(&line.id) else {return false};
        if line.text != *after || line.effect != *marker {return false}
        line.text.clone_from(text);
        line.effect.clone_from(effect);
        true
    }
}

impl Default for FxState {
    fn default() -> Self {
        Self {
            selected: None,
            category: None,
            search: String::new(),
            scope: FxScope::Selected,
            style: String::new(),
            live: true,
            colors: BTreeMap::new(),
            preview_sig: None,
        }
    }
}

fn category_icon(category: Category) -> &'static str {
    match category {
        Category::Rotulo => icon::SPARKLE,
        Category::Texto => icon::TEXT_AA,
        Category::Karaoke => icon::MICROPHONE_STAGE,
        Category::Movimiento => icon::ARROWS_OUT_CARDINAL,
    }
}

fn category_color(category: Category, tokens: &theme::Tokens) -> egui::Color32 {
    match category {
        Category::Rotulo => tokens.accent,
        Category::Texto => tokens.info,
        Category::Karaoke => tokens.warning,
        Category::Movimiento => tokens.success,
    }
}

/// Effects that accept their own color besides numbers.
fn takes_color(id: &str) -> bool {
    matches!(id, "glow" | "k_flash" | "k_glow" | "kp_neon" | "kp_flash_pop" | "kp_full" | "kp_party")
}

impl SnapCueApp {
    /// Identifiers of the target lines according to the scope.
    pub(super) fn fx_targets(&self) -> Vec<u64> {
        let Some(doc) = self.core.document() else {
            return Vec::new();
        };
        match self.fx.scope {
            FxScope::All => doc
                .lines
                .iter()
                .filter(|l| !l.comment)
                .map(|l| l.id)
                .collect(),
            FxScope::Style => doc
                .lines
                .iter()
                .filter(|l| !l.comment && l.style.eq_ignore_ascii_case(&self.fx.style))
                .map(|l| l.id)
                .collect(),
            FxScope::Selected => {
                let mut ids: Vec<u64> = doc
                    .lines
                    .iter()
                    .filter(|l| self.core.selection.selected.contains(&l.id))
                    .map(|l| l.id)
                    .collect();
                if ids.is_empty() {
                    ids.extend(self.core.selection.active);
                }
                ids
            }
        }
    }

    /// Geometric context and parameters of a line for the engine.
    fn fx_params_for(&self, line: &SubtitleLine, info: &FxInfo) -> FxParams {
        let res = self.script_resolution_f32();
        let style = self.style_for(&line.style);
        let (ax, ay) = self.anchor_of(line);
        let parsed = snapcue_editor::asstags::parse(&line.text);
        let alignment = match parsed.get(TagKind::An) {
            Some(snapcue_editor::asstags::Tag::An(v)) => *v,
            _ => style.as_ref().map(|s| s.alignment).unwrap_or(2),
        };
        let font_size = match parsed.get(TagKind::Fs) {
            Some(snapcue_editor::asstags::Tag::Fs(v)) => *v,
            _ => style.as_ref().map(|s| s.size).unwrap_or(40.0),
        };
        let mut params = FxParams {
            resolution: res,
            anchor: (ax, ay),
            alignment,
            font_size,
            bbox: self.line_script_rect(line, res),
            duration_ms: (((line.end.0 - line.start.0) / 1000) as i32).max(1),
            ..FxParams::default()
        };
        let saved = self.settings.settings().fx_params.get(info.id);
        for spec in info.params {
            let value = saved
                .and_then(|m| m.get(spec.key))
                .copied()
                .unwrap_or(spec.default);
            params.values.insert(spec.key.to_owned(), value);
        }
        if takes_color(info.id) {
            if let Some([r, g, b]) = self.fx.colors.get(info.id) {
                params
                    .colors
                    .insert("color".to_owned(), AssColor::rgb(*r, *g, *b));
            }
        }
        params
    }

    /// Result of applying the effect to the line (with that line's context).
    fn fx_output(&self, info: &FxInfo, line: &SubtitleLine) -> Vec<SubtitleLine> {
        let params = self.fx_params_for(line, info);
        fx::apply(info.id, line, &params)
            .map(|o| o.lines)
            .unwrap_or_else(|_| vec![line.clone()])
    }

    /// Applies the effect to the target lines as a single undo step.
    pub(super) fn fx_apply(&mut self, info: &'static FxInfo) -> usize {
        let targets = self.fx_targets();
        let mut results: Vec<(u64, Vec<SubtitleLine>)> = Vec::new();
        if let Some(doc) = self.core.document() {
            for id in &targets {
                if let Some(line) = doc.lines.iter().find(|l| l.id == *id) {
                    let output = self.fx_output(info, line);
                    if let [after] = output.as_slice() {
                        self.review.effects.record(line, after);
                    }
                    results.push((*id, output));
                }
            }
        }
        let count = results.len();
        self.core.clear_preview();
        self.fx.preview_sig = None;
        self.core.transform_document(
            &tf!("Animación «{name}»", name = crate::i18n::tr(info.name_es)),
            |doc| replace_lines(doc, results),
        );
        self.after_fx_edit();
        count
    }

    /// Removes the animation (the one marked by SnapCue or, failing that, any animation) from the target lines.
    pub(super) fn fx_remove(&mut self) -> usize {
        let targets = self.fx_targets();
        let mut count = 0;
        self.core.clear_preview();
        self.fx.preview_sig = None;
        self.core.transform_document(t!("Quitar animación"), |doc| {
            for line in doc.lines.iter_mut().filter(|l| targets.contains(&l.id)) {
                if self.review.effects.restore(line) {
                    count += 1;
                    continue;
                }
                let marker = line
                    .effect
                    .strip_prefix(fx::MARKER_PREFIX)
                    .map(str::to_owned);
                let cleaned = match marker {
                    Some(id) => {
                        line.effect.clear();
                        fx::remove_fx(&id, &line.text)
                    }
                    None => fx::strip_fx(&line.text),
                };
                if cleaned != line.text {
                    line.text = cleaned;
                    count += 1;
                }
            }
        });
        self.after_fx_edit();
        count
    }

    fn after_fx_edit(&mut self) {
        // The active line may have changed its text: the edit box is reloaded.
        self.buf_revision = u64::MAX;
        self.sync_edit_buffers();
    }

    /// Live preview of the chosen effect on the first visible target line.
    pub(super) fn fx_live_preview(&mut self) {
        let wanted = self.fx.live && self.tab_open(DockTab::Fx) && self.dock_active == DockTab::Fx;
        let Some(info) = self.fx.selected.and_then(fx::info).filter(|_| wanted) else {
            if self.fx.preview_sig.take().is_some() {
                self.core.clear_preview();
            }
            return;
        };
        let position = self.core.video.as_ref().map(|v| v.position());
        let targets = self.fx_targets();
        let pick = self.core.document().and_then(|d| {
            let visible =
                |l: &&SubtitleLine| position.is_none_or(|p| l.start.0 <= p.0 && p.0 < l.end.0);
            targets
                .iter()
                .filter_map(|id| d.lines.iter().find(|l| l.id == *id))
                .find(visible)
                .or_else(|| {
                    targets
                        .first()
                        .and_then(|id| d.lines.iter().find(|l| l.id == *id))
                })
                .cloned()
        });
        let Some(line) = pick else {
            return;
        };
        let output = self.fx_output(info, &line);
        let signature = format!(
            "{}|{}|{}",
            info.id,
            line.id,
            output
                .iter()
                .map(|l| format!("{}@{}", l.text, l.start.0))
                .collect::<Vec<_>>()
                .join("¦")
        );
        if self.fx.preview_sig.as_deref() != Some(signature.as_str()) {
            self.fx.preview_sig = Some(signature);
            self.core.preview_replace(line.id, &output);
        }
    }

    /// Content of the tab.
    pub(super) fn fx_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        if !self.core.has_project() {
            widgets::empty_state(
                ui,
                icon::SPARKLE,
                t!("Sin proyecto"),
                t!("Abre o crea un subtítulo para animar sus líneas."),
            );
            return;
        }
        // Actions at the top: always in view even when the tab is long.
        let targets = self.fx_targets();
        let selected_info = self.fx.selected.and_then(fx::info);
        let mut apply = false;
        let mut remove = false;
        let mut play = false;
        widgets::card(ui, |ui| {
            match selected_info {
                Some(info) => ui.label(
                    egui::RichText::new(tf!(
                        "{icon}  {name}",
                        icon = category_icon(info.category),
                        name = crate::i18n::tr(info.name_es)
                    ))
                    .strong(),
                ),
                None => ui.label(
                    egui::RichText::new(t!("Elige una animación de la galería"))
                        .color(tokens.text_weak),
                ),
            };
            ui.label(
                egui::RichText::new(match targets.len() {
                    0 => t!("No hay líneas destino (selecciona alguna en la tabla).").to_owned(),
                    1 => t!("Cambiará 1 línea.").to_owned(),
                    n => tf!("Cambiará {n} líneas.", n = n),
                })
                .size(12.0)
                .color(if targets.is_empty() {
                    tokens.warning
                } else {
                    tokens.text_weak
                }),
            );
            ui.horizontal_wrapped(|ui| {
                let ready = selected_info.is_some() && !targets.is_empty();
                if ui
                    .add_enabled(
                        ready,
                        egui::Button::new(
                            egui::RichText::new(tf!(
                                "{icon}  Aplicar animación",
                                icon = icon::SPARKLE
                            ))
                            .strong()
                            .color(tokens.on_accent),
                        )
                        .fill(tokens.accent)
                        .min_size(egui::vec2(0.0, 28.0)),
                    )
                    .on_hover_text(t!("Un único paso de deshacer (Ctrl+Z)"))
                    .clicked()
                {
                    apply = true;
                }
                if ui
                    .add_enabled(
                        ready && self.core.video.is_some(),
                        egui::Button::new(tf!("{icon}  Previsualizar", icon = icon::PLAY)),
                    )
                    .on_hover_text(t!("Reproduce la primera línea con el efecto"))
                    .clicked()
                {
                    play = true;
                }
                if ui
                    .add_enabled(
                        !targets.is_empty(),
                        egui::Button::new(t!("Quitar animación")),
                    )
                    .clicked()
                {
                    remove = true;
                }
            });
        });
        ui.add_space(theme::space::SM);
        if let (true, Some(info)) = (apply, selected_info) {
            let count = self.fx_apply(info);
            self.core.say(
                StatusKind::Success,
                tf!(
                    "Animación «{name}» aplicada a {count} línea(s)",
                    name = crate::i18n::tr(info.name_es),
                    count = count
                ),
            );
        }
        if remove {
            let count = self.fx_remove();
            self.core.say(
                StatusKind::Success,
                tf!("Animación quitada de {count} línea(s)", count = count),
            );
        }
        if play {
            // Moves the video to the start of the first target line and plays only that line.
            if let Some(id) = targets.first().copied() {
                self.core.selection.select(id, false);
            }
            self.fx.live = true;
            self.seek_to_active_line();
            let ctx = ui.ctx().clone();
            self.run_command(Command::AudioPlaySelection, &ctx);
        }

        // Search box and categories.
        ui.add(
            egui::TextEdit::singleline(&mut self.fx.search)
                .hint_text(tf!(
                    "{icon}  Buscar animación…",
                    icon = icon::MAGNIFYING_GLASS
                ))
                .desired_width(f32::INFINITY),
        );
        ui.horizontal_wrapped(|ui| {
            if widgets::chip(ui, t!("Todas"), self.fx.category.is_none()).clicked() {
                self.fx.category = None;
            }
            for category in [
                Category::Rotulo,
                Category::Texto,
                Category::Karaoke,
                Category::Movimiento,
            ] {
                if widgets::chip(
                    ui,
                    crate::i18n::tr(category.label_es()),
                    self.fx.category == Some(category),
                )
                .clicked()
                {
                    self.fx.category = Some(category);
                }
            }
        });
        ui.add_space(theme::space::SM);

        // Cards.
        let needle = self.fx.search.trim().to_owned();
        let shown: Vec<&'static FxInfo> = fx::catalog()
            .iter()
            .filter(|f| self.fx.category.is_none_or(|c| c == f.category))
            .filter(|f| {
                crate::subtext::matches_all_words(&needle, &[&crate::i18n::tr(f.name_es), &crate::i18n::tr(f.summary_es), f.id])
            })
            .collect();
        if shown.is_empty() {
            widgets::empty_state(
                ui,
                icon::MAGNIFYING_GLASS,
                t!("Sin resultados"),
                t!("Prueba con otra palabra o categoría."),
            );
        }
        let gap = 6.0;
        // With a narrow width the cards switch to one column, so the panel can shrink without the content reopening it.
        let mut chosen: Option<&'static FxInfo> = None;
        egui::ScrollArea::vertical()
            .id_salt("fx-cards")
            .max_height(230.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                // The width is measured INSIDE the scrolling area: outside it the scrollbar is not subtracted and the rows
                // would overflow it by 9 px, which made the panel grow on every frame up to its maximum.
                let columns = if ui.available_width() >= 300.0 { 2 } else { 1 };
                let width = ((ui.available_width() - gap * (columns as f32 - 1.0))
                    / columns as f32)
                    .max(100.0);
                for pair in shown.chunks(columns) {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for info in pair {
                            let selected = self.fx.selected == Some(info.id);
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(width, 58.0), egui::Sense::click());
                            let painter = ui.painter_at(rect);
                            let accent = category_color(info.category, &tokens);
                            let fill = if selected {
                                tokens.accent_soft
                            } else if response.hovered() {
                                tokens.surface_hover
                            } else {
                                tokens.surface_high
                            };
                            painter.rect_filled(rect, tokens.radius, fill);
                            painter.rect_stroke(
                                rect,
                                tokens.radius,
                                egui::Stroke::new(
                                    if selected { 1.5_f32 } else { 1.0_f32 },
                                    if selected {
                                        tokens.accent
                                    } else {
                                        tokens.border
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            painter.rect_filled(
                                egui::Rect::from_min_size(rect.min, egui::vec2(3.0, rect.height())),
                                2.0,
                                accent,
                            );
                            painter.text(
                                rect.left_top() + egui::vec2(14.0, 10.0),
                                egui::Align2::LEFT_TOP,
                                category_icon(info.category),
                                egui::FontId::proportional(15.0),
                                accent,
                            );
                            painter.text(
                                rect.left_top() + egui::vec2(36.0, 9.0),
                                egui::Align2::LEFT_TOP,
                                crate::i18n::tr(info.name_es),
                                egui::FontId::proportional(12.5),
                                tokens.text,
                            );
                            let summary = painter.layout(
                                crate::i18n::tr(info.summary_es).to_owned(),
                                egui::FontId::proportional(10.5),
                                tokens.text_weak,
                                width - 24.0,
                            );
                            painter.galley(
                                rect.left_top() + egui::vec2(14.0, 31.0),
                                summary,
                                tokens.text_weak,
                            );
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::Button,
                                    true,
                                    selected,
                                    tf!("Animación {name}", name = crate::i18n::tr(info.name_es)),
                                )
                            });
                            if response.clicked() {
                                chosen = Some(info);
                            }
                        }
                    });
                    ui.add_space(gap - 2.0);
                }
            });
        if let Some(info) = chosen {
            self.fx.selected = Some(info.id);
        }

        let Some(info) = self.fx.selected.and_then(fx::info) else {
            ui.add_space(theme::space::SM);
            ui.label(
                egui::RichText::new(t!("Elige una animación para ajustarla y aplicarla."))
                    .size(12.5)
                    .color(tokens.text_weak),
            );
            return;
        };

        // Parameters.
        ui.add_space(theme::space::SM);
        widgets::section_header(
            ui,
            &tf!(
                "Parámetros de «{name}»",
                name = crate::i18n::tr(info.name_es)
            ),
        );
        let mut values: BTreeMap<String, f32> = self
            .settings
            .settings()
            .fx_params
            .get(info.id)
            .cloned()
            .unwrap_or_default();
        let mut changed = false;
        let mut recent_colors = self.settings.settings().recent_colors.clone();
        widgets::card(ui, |ui| {
            for spec in info.params {
                let mut value = values.get(spec.key).copied().unwrap_or(spec.default);
                let before = value;
                match spec.key {
                    "unit" => {
                        ui.horizontal_wrapped(|ui| {
                            widgets::field_label(ui, t!("Unidad"));
                            for (v, label) in [
                                (0.0, t!("Letra")),
                                (1.0, t!("Palabra")),
                                (2.0, t!("Sílabas con |")),
                            ] {
                                if widgets::chip(ui, label, (value - v).abs() < 0.5).clicked() {
                                    value = v;
                                }
                            }
                        });
                    }
                    "direction" => {
                        ui.horizontal_wrapped(|ui| {
                            widgets::field_label(ui, t!("Dirección"));
                            for (v, glyph) in [
                                (0.0, icon::ARROW_LEFT),
                                (1.0, icon::ARROW_RIGHT),
                                (2.0, icon::ARROW_UP),
                                (3.0, icon::ARROW_DOWN),
                            ] {
                                if widgets::chip(ui, glyph, (value - v).abs() < 0.5).clicked() {
                                    value = v;
                                }
                            }
                        });
                    }
                    "keep_timing" => {
                        let mut on = value >= 0.5;
                        ui.checkbox(&mut on, t!("Respetar los \\k que ya tiene la línea"));
                        value = if on { 1.0 } else { 0.0 };
                    }
                    _ => {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_sized(
                                [108.0, 20.0],
                                egui::Label::new(
                                    egui::RichText::new(crate::i18n::tr(spec.label_es))
                                        .size(12.0)
                                        .color(tokens.text_weak),
                                ),
                            );
                            let slider = egui::Slider::new(&mut value, spec.min..=spec.max)
                                .suffix(if spec.unit.is_empty() {
                                    String::new()
                                } else {
                                    format!(" {}", spec.unit)
                                })
                                .trailing_fill(true);
                            ui.add(slider);
                        });
                    }
                }
                if (value - before).abs() > f32::EPSILON {
                    changed = true;
                }
                values.insert(spec.key.to_owned(), value);
            }
            if takes_color(info.id) {
                let mut rgb = self
                    .fx
                    .colors
                    .get(info.id)
                    .copied()
                    .unwrap_or(match info.id {
                        "glow" => [60, 160, 255],
                        "k_flash" => [255, 230, 80],
                        _ => [255, 255, 140],
                    });
                ui.horizontal_wrapped(|ui| {
                    widgets::field_label(ui, t!("Color"));
                    let mut eyedropper = false;
                    if color_button(
                        ui,
                        egui::Id::new(("fx-color", info.id)),
                        &mut rgb,
                        &mut recent_colors,
                        &mut eyedropper,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    if eyedropper {
                        self.arm_color_pick(ColorPickTarget::FxColor(info.id));
                    }
                });
                self.fx.colors.insert(info.id.to_owned(), rgb);
            }
            if info.params.is_empty() && !takes_color(info.id) {
                ui.label(
                    egui::RichText::new(t!("Este efecto no tiene parámetros."))
                        .size(12.0)
                        .color(tokens.text_weak),
                );
            }
        });
        if recent_colors != self.settings.settings().recent_colors {
            self.settings.settings_mut().recent_colors = recent_colors;
        }
        ui.horizontal_wrapped(|ui|{
            if ui.button(t!("Guardar ajuste en el perfil")).clicked() {
                let color = self.fx.colors.get(info.id).copied();
                if let Ok(encoded) = serde_json::to_string(&(&values,color)) {
                    self.review.profile.fx.insert(info.id.to_owned(), encoded);
                    if let Some(path) = self.core.document_path().and_then(|p|crate::core::review::Profile::location(&p)) {
                        if let Err(e)=self.review.profile.save(&path){self.core.error=Some(e.to_string())}
                    } else { self.core.status=t!("Ajuste disponible durante esta sesión").to_owned(); }
                }
            }
            if let Some(encoded)=self.review.profile.fx.get(info.id)
                && ui.button(t!("Recuperar ajuste del proyecto")).clicked()
                && let Ok((params, color))=serde_json::from_str::<(BTreeMap<String,f32>,Option<[u8;3]>)>(encoded) {
                values=params;
                if let Some(c)=color {self.fx.colors.insert(info.id.to_owned(),c);}
                changed=true;
            }
        });
        if changed {
            self.settings
                .settings_mut()
                .fx_params
                .insert(info.id.to_owned(), values);
            self.settings.touch();
        }

        // Scope.
        ui.add_space(theme::space::SM);
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Aplicar a"));
            if widgets::chip(ui, t!("Seleccionadas"), self.fx.scope == FxScope::Selected).clicked()
            {
                self.fx.scope = FxScope::Selected;
            }
            if widgets::chip(ui, t!("Todas"), self.fx.scope == FxScope::All).clicked() {
                self.fx.scope = FxScope::All;
            }
            if widgets::chip(ui, t!("Un estilo"), self.fx.scope == FxScope::Style).clicked() {
                self.fx.scope = FxScope::Style;
                if self.fx.style.is_empty() {
                    self.fx.style = self.core.styles().first().cloned().unwrap_or_default();
                }
            }
        });
        if self.fx.scope == FxScope::Style {
            let styles = self.core.styles();
            egui::ComboBox::from_id_salt("fx-style")
                .selected_text(self.fx.style.clone())
                .show_ui(ui, |ui| {
                    for s in &styles {
                        ui.selectable_value(&mut self.fx.style, s.clone(), s);
                    }
                });
        }
        if info.category == Category::Movimiento {
            ui.label(
                egui::RichText::new(t!(
                    "Divide cada línea en tramos encadenados (un solo paso de deshacer)."
                ))
                .size(11.5)
                .color(tokens.text_weak),
            );
        }
        ui.checkbox(&mut self.fx.live, t!("Vista previa en vivo en el vídeo"));
    }
}

/// Replaces each line with its result (one or more), giving new identifiers to the extra ones.
fn replace_lines(doc: &mut snapcue_contracts::Document, results: Vec<(u64, Vec<SubtitleLine>)>) {
    let mut next_id = doc.lines.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    for (id, mut lines) in results {
        let Some(index) = doc.lines.iter().position(|l| l.id == id) else {
            continue;
        };
        for (i, line) in lines.iter_mut().enumerate() {
            if i == 0 {
                line.id = id;
            } else {
                line.id = next_id;
                next_id += 1;
            }
        }
        doc.lines.splice(index..=index, lines);
    }
}
