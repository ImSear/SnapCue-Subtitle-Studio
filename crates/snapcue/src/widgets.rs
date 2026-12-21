//! Custom widgets built on the theme tokens: icon buttons, chips,
//! badges, cards and section headers. They keep the look
//! consistent across all panels without repeating styles.

use crate::theme::{self, Tokens, space};
use eframe::egui::{self, Color32, RichText, Sense, Ui};

/// Tooltip text of a command: its name and, if any, its shortcut.
pub fn hover_with_shortcut(label: &str, shortcut: Option<&str>) -> String {
    match shortcut {
        Some(keys) if !keys.is_empty() => format!("{label}  ({keys})"),
        _ => label.to_owned(),
    }
}

/// Square icon-only button (from `egui_phosphor`), with tooltip and shortcut.
pub fn icon_button(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    shortcut: Option<&str>,
    enabled: bool,
) -> egui::Response {
    let t = theme::current(ui.ctx());
    let button = egui::Button::new(RichText::new(icon).size(17.0))
        .frame(false)
        .min_size(egui::vec2(30.0, 28.0))
        .corner_radius(t.radius);
    let response = ui.add_enabled(enabled, button);
    let hover = ui.ctx().animate_bool_with_time(
        response.id.with("hover"),
        response.hovered() && enabled,
        0.12,
    );
    if hover > 0.01 {
        ui.painter().rect_filled(
            response.rect,
            egui::CornerRadius::same(t.radius),
            t.surface_hover.gamma_multiply(hover),
        );
        // Repaints the icon above the hover fill.
        ui.painter().text(
            response.rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(17.0),
            t.text,
        );
    }
    let name = label.to_owned();
    response.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name.clone())
    });
    response.on_hover_text(hover_with_shortcut(label, shortcut))
}

/// Runs `add` in a box `width` wide, on the current row. A truncating combo box cuts its text to the room it is given,
/// not to its `width()`, so this is how a combo box is kept to a size in a narrow panel.
pub fn bounded<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let height = ui.spacing().interact_size.y;
    ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), add)
        .inner
}

/// Small flat icon button (22×22) for panel headers: hide, collapse…
pub fn small_icon_button(ui: &mut Ui, icon: &str, label: &str, shortcut: Option<&str>) -> egui::Response {
    let t = theme::current(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(t.radius), t.surface_hover);
        }
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(14.0),
            if response.hovered() { t.text } else { t.text_weak },
        );
    }
    let name = label.to_owned();
    response.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name.clone()));
    response.on_hover_text(hover_with_shortcut(label, shortcut))
}

/// Icon button with a toggle state (highlighted when `active`).
pub fn icon_toggle(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    shortcut: Option<&str>,
    active: bool,
) -> egui::Response {
    let t = theme::current(ui.ctx());
    let color = if active { t.accent } else { t.text_weak };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(
            response.id.with("hover"),
            response.hovered(),
            0.12,
        );
        let fill = if active {
            t.accent_soft
        } else {
            t.surface_hover.gamma_multiply(hover)
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(t.radius), fill);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(17.0),
            if response.hovered() && !active {
                t.text
            } else {
                color
            },
        );
    }
    let name = label.to_owned();
    response.widget_info(move || {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, name.clone())
    });
    response.on_hover_text(hover_with_shortcut(label, shortcut))
}

/// Primary button (solid accent).
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    let t = theme::current(ui.ctx());
    ui.add(
        egui::Button::new(RichText::new(text).color(t.on_accent).strong())
            .fill(t.accent)
            .stroke(egui::Stroke::NONE)
            .min_size(egui::vec2(0.0, 28.0)),
    )
}

/// Destructive action button (soft red fill).
pub fn danger_button(ui: &mut Ui, text: &str) -> egui::Response {
    let t = theme::current(ui.ctx());
    ui.add(
        egui::Button::new(RichText::new(text).color(t.error))
            .fill(blend(t.error, t.surface, 0.12))
            .stroke(egui::Stroke::new(1.0_f32, blend(t.error, t.surface, 0.5)))
            .min_size(egui::vec2(0.0, 28.0)),
    )
}

/// Centered modal dialog with a dimmed background, icon and title.
pub fn modal<R>(
    ctx: &egui::Context,
    id: &str,
    icon: &str,
    title: &str,
    tone: Color32,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::ModalResponse<R> {
    let t = theme::current(ctx);
    egui::Modal::new(egui::Id::new(id))
        .backdrop_color(Color32::from_black_alpha(if t.dark { 150 } else { 80 }))
        .frame(
            egui::Frame::new()
                .fill(t.surface)
                .stroke(egui::Stroke::new(1.0_f32, t.border_strong))
                .corner_radius(t.radius_lg)
                .shadow(ctx.style().visuals.window_shadow)
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(22.0).color(tone));
                ui.label(RichText::new(title).size(17.0).strong());
            });
            ui.add_space(space::MD);
            add(ui)
        })
}

/// Button with an icon and text.
pub fn labeled_button(ui: &mut Ui, icon: &str, text: &str) -> egui::Response {
    ui.add(egui::Button::new(format!("{icon}  {text}")).min_size(egui::vec2(0.0, 28.0)))
}

/// Selectable chip (filters, modes).
pub fn chip(ui: &mut Ui, text: &str, selected: bool) -> egui::Response {
    let t = theme::current(ui.ctx());
    let (fill, stroke, color) = if selected {
        (t.accent_soft, t.accent, t.text)
    } else {
        (Color32::TRANSPARENT, t.border, t.text)
    };
    ui.add(
        egui::Button::new(RichText::new(text).color(color).size(13.0))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0_f32, stroke))
            .corner_radius(12)
            .wrap_mode(egui::TextWrapMode::Extend)
            .min_size(egui::vec2(0.0, 24.0)),
    )
}

/// Small status badge (not interactive). It is measured before being placed, so in a row that wraps
/// it moves to the next line when it does not fit, instead of overflowing the panel.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) {
    let t = theme::current(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.0), color);
    let padding = egui::vec2(8.0, 2.0);
    let size = galley.size() + padding * 2.0;
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            egui::CornerRadius::same(10),
            blend(color, t.surface, 0.18),
            egui::Stroke::new(1.0_f32, blend(color, t.surface, 0.45)),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + padding, galley, color);
    }
}

/// Card: raised surface with a border and rounded corners.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    let t = theme::current(ui.ctx());
    egui::Frame::new()
        .fill(t.surface_high)
        .stroke(egui::Stroke::new(1.0_f32, t.border))
        .corner_radius(t.radius_lg)
        .inner_margin(egui::Margin::same(space::LG as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
}

/// Collapsible section with an icon for the tool panels.
pub fn collapsible<R>(
    ui: &mut Ui,
    id: &str,
    icon: &str,
    title: &str,
    default_open: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let t = theme::current(ui.ctx());
    egui::CollapsingHeader::new(
        RichText::new(format!("{icon}  {title}"))
            .size(14.5)
            .strong()
            .color(t.text),
    )
    .id_salt(id)
    .default_open(default_open)
    .show(ui, |ui| {
        ui.add_space(space::SM);
        let result = add(ui);
        ui.add_space(space::MD);
        result
    })
    .body_returned
}

/// Section header: small uppercase title and a line.
pub fn section_header(ui: &mut Ui, title: &str) {
    let t = theme::current(ui.ctx());
    ui.add_space(space::SM);
    ui.label(
        RichText::new(title.to_uppercase())
            .size(12.5)
            .strong()
            .color(t.text_weak),
    );
    ui.add_space(space::XS);
}

/// Empty state: large icon, title and a centered line of help.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str) {
    let t = theme::current(ui.ctx());
    ui.vertical_centered(|ui| {
        ui.add_space(space::XL * 2.0);
        ui.label(RichText::new(icon).size(34.0).color(t.text_faint));
        ui.add_space(space::SM);
        ui.label(RichText::new(title).size(15.0).strong());
        ui.label(RichText::new(hint).color(t.text_weak));
    });
}

/// Key drawn like a physical key (to show shortcuts).
pub fn keycap(ui: &mut Ui, text: &str) {
    let t = theme::current(ui.ctx());
    egui::Frame::new()
        .fill(t.surface_high)
        .stroke(egui::Stroke::new(1.0_f32, t.border_strong))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).monospace().size(12.5).color(t.text))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        });
}

/// Field label (secondary text, aligned).
pub fn field_label(ui: &mut Ui, text: &str) {
    let t = theme::current(ui.ctx());
    ui.label(RichText::new(text).size(12.5).color(t.text_weak));
}

/// Form row: fixed-width label on the left and the control beside it.
pub fn form_row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(66.0, 26.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_size(egui::vec2(66.0, 26.0));
                field_label(ui, label);
            },
        );
        // The content takes the rest of the row and wraps inside it, so a narrow panel never widens.
        let width = ui.available_width().max(40.0);
        ui.allocate_ui_with_layout(
            egui::vec2(width, 0.0),
            egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
            |ui| {
                ui.set_width(width);
                add(ui)
            },
        )
        .inner
    })
    .inner
}

/// Blends `a` over `b` with opacity `alpha` (0..=1).
pub fn blend(a: Color32, b: Color32, alpha: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 * alpha + y as f32 * (1.0 - alpha)).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Color of a status tone.
pub fn tone_color(t: &Tokens, tone: theme::StatusTone) -> Color32 {
    theme::status_color(t, tone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_text_includes_the_shortcut_when_present() {
        assert_eq!(
            hover_with_shortcut("Guardar", Some("Ctrl+S")),
            "Guardar  (Ctrl+S)"
        );
        assert_eq!(hover_with_shortcut("Guardar", None), "Guardar");
        assert_eq!(hover_with_shortcut("Guardar", Some("")), "Guardar");
    }

    #[test]
    fn blend_interpolates_between_colors() {
        let black = Color32::BLACK;
        let white = Color32::WHITE;
        assert_eq!(blend(white, black, 0.0), black);
        assert_eq!(blend(white, black, 1.0), white);
        let mid = blend(white, black, 0.5);
        assert!(mid.r() >= 127 && mid.r() <= 128);
    }
}
