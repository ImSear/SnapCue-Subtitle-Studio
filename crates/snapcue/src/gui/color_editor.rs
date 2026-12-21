//! Colour codes and the full colour picker used by every swatch in the interface.
//!
//! `parse_color` accepts the formats people copy between programs (HTML hex, RGB,
//! HSL, HSV, ASS and the CSS colour names) and the formatters produce the same
//! values for copying back. The widget keeps egui's 2D picker and adds the code
//! field, the palette and the recently used colours.

use super::color_pick::{clipboard_color_text, eyedropper_button};
use super::*;
use crate::{t, tf};
use egui::Color32;
use egui_phosphor::regular as icon;

/// CSS/HTML colour names (lowercase) and their RGB value.
const HTML_COLORS: &[(&str, [u8; 3])] = &[
    ("aliceblue", [240, 248, 255]),
    ("antiquewhite", [250, 235, 215]),
    ("aqua", [0, 255, 255]),
    ("aquamarine", [127, 255, 212]),
    ("azure", [240, 255, 255]),
    ("beige", [245, 245, 220]),
    ("bisque", [255, 228, 196]),
    ("black", [0, 0, 0]),
    ("blanchedalmond", [255, 235, 205]),
    ("blue", [0, 0, 255]),
    ("blueviolet", [138, 43, 226]),
    ("brown", [165, 42, 42]),
    ("burlywood", [222, 184, 135]),
    ("cadetblue", [95, 158, 160]),
    ("chartreuse", [127, 255, 0]),
    ("chocolate", [210, 105, 30]),
    ("coral", [255, 127, 80]),
    ("cornflowerblue", [100, 149, 237]),
    ("cornsilk", [255, 248, 220]),
    ("crimson", [220, 20, 60]),
    ("cyan", [0, 255, 255]),
    ("darkblue", [0, 0, 139]),
    ("darkcyan", [0, 139, 139]),
    ("darkgoldenrod", [184, 134, 11]),
    ("darkgray", [169, 169, 169]),
    ("darkgreen", [0, 100, 0]),
    ("darkgrey", [169, 169, 169]),
    ("darkkhaki", [189, 183, 107]),
    ("darkmagenta", [139, 0, 139]),
    ("darkolivegreen", [85, 107, 47]),
    ("darkorange", [255, 140, 0]),
    ("darkorchid", [153, 50, 204]),
    ("darkred", [139, 0, 0]),
    ("darksalmon", [233, 150, 122]),
    ("darkseagreen", [143, 188, 143]),
    ("darkslateblue", [72, 61, 139]),
    ("darkslategray", [47, 79, 79]),
    ("darkslategrey", [47, 79, 79]),
    ("darkturquoise", [0, 206, 209]),
    ("darkviolet", [148, 0, 211]),
    ("deeppink", [255, 20, 147]),
    ("deepskyblue", [0, 191, 255]),
    ("dimgray", [105, 105, 105]),
    ("dimgrey", [105, 105, 105]),
    ("dodgerblue", [30, 144, 255]),
    ("firebrick", [178, 34, 34]),
    ("floralwhite", [255, 250, 240]),
    ("forestgreen", [34, 139, 34]),
    ("fuchsia", [255, 0, 255]),
    ("gainsboro", [220, 220, 220]),
    ("ghostwhite", [248, 248, 255]),
    ("gold", [255, 215, 0]),
    ("goldenrod", [218, 165, 32]),
    ("gray", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("greenyellow", [173, 255, 47]),
    ("grey", [128, 128, 128]),
    ("honeydew", [240, 255, 240]),
    ("hotpink", [255, 105, 180]),
    ("indianred", [205, 92, 92]),
    ("indigo", [75, 0, 130]),
    ("ivory", [255, 255, 240]),
    ("khaki", [240, 230, 140]),
    ("lavender", [230, 230, 250]),
    ("lavenderblush", [255, 240, 245]),
    ("lawngreen", [124, 252, 0]),
    ("lemonchiffon", [255, 250, 205]),
    ("lightblue", [173, 216, 230]),
    ("lightcoral", [240, 128, 128]),
    ("lightcyan", [224, 255, 255]),
    ("lightgoldenrodyellow", [250, 250, 210]),
    ("lightgray", [211, 211, 211]),
    ("lightgreen", [144, 238, 144]),
    ("lightgrey", [211, 211, 211]),
    ("lightpink", [255, 182, 193]),
    ("lightsalmon", [255, 160, 122]),
    ("lightseagreen", [32, 178, 170]),
    ("lightskyblue", [135, 206, 250]),
    ("lightslategray", [119, 136, 153]),
    ("lightslategrey", [119, 136, 153]),
    ("lightsteelblue", [176, 196, 222]),
    ("lightyellow", [255, 255, 224]),
    ("lime", [0, 255, 0]),
    ("limegreen", [50, 205, 50]),
    ("linen", [250, 240, 230]),
    ("magenta", [255, 0, 255]),
    ("maroon", [128, 0, 0]),
    ("mediumaquamarine", [102, 205, 170]),
    ("mediumblue", [0, 0, 205]),
    ("mediumorchid", [186, 85, 211]),
    ("mediumpurple", [147, 112, 219]),
    ("mediumseagreen", [60, 179, 113]),
    ("mediumslateblue", [123, 104, 238]),
    ("mediumspringgreen", [0, 250, 154]),
    ("mediumturquoise", [72, 209, 204]),
    ("mediumvioletred", [199, 21, 133]),
    ("midnightblue", [25, 25, 112]),
    ("mintcream", [245, 255, 250]),
    ("mistyrose", [255, 228, 225]),
    ("moccasin", [255, 228, 181]),
    ("navajowhite", [255, 222, 173]),
    ("navy", [0, 0, 128]),
    ("oldlace", [253, 245, 230]),
    ("olive", [128, 128, 0]),
    ("olivedrab", [107, 142, 35]),
    ("orange", [255, 165, 0]),
    ("orangered", [255, 69, 0]),
    ("orchid", [218, 112, 214]),
    ("palegoldenrod", [238, 232, 170]),
    ("palegreen", [152, 251, 152]),
    ("paleturquoise", [175, 238, 238]),
    ("palevioletred", [219, 112, 147]),
    ("papayawhip", [255, 239, 213]),
    ("peachpuff", [255, 218, 185]),
    ("peru", [205, 133, 63]),
    ("pink", [255, 192, 203]),
    ("plum", [221, 160, 221]),
    ("powderblue", [176, 224, 230]),
    ("purple", [128, 0, 128]),
    ("rebeccapurple", [102, 51, 153]),
    ("red", [255, 0, 0]),
    ("rosybrown", [188, 143, 143]),
    ("royalblue", [65, 105, 225]),
    ("saddlebrown", [139, 69, 19]),
    ("salmon", [250, 128, 114]),
    ("sandybrown", [244, 164, 96]),
    ("seagreen", [46, 139, 87]),
    ("seashell", [255, 245, 238]),
    ("sienna", [160, 82, 45]),
    ("silver", [192, 192, 192]),
    ("skyblue", [135, 206, 235]),
    ("slateblue", [106, 90, 205]),
    ("slategray", [112, 128, 144]),
    ("slategrey", [112, 128, 144]),
    ("snow", [255, 250, 250]),
    ("springgreen", [0, 255, 127]),
    ("steelblue", [70, 130, 180]),
    ("tan", [210, 180, 140]),
    ("teal", [0, 128, 128]),
    ("thistle", [216, 191, 216]),
    ("tomato", [255, 99, 71]),
    ("turquoise", [64, 224, 208]),
    ("violet", [238, 130, 238]),
    ("wheat", [245, 222, 179]),
    ("white", [255, 255, 255]),
    ("whitesmoke", [245, 245, 245]),
    ("yellow", [255, 255, 0]),
    ("yellowgreen", [154, 205, 50]),
];

/// Quick palette: the CSS basics and a few grays (two rows of twelve).
const PALETTE: [[u8; 3]; 24] = [
    [0, 0, 0],
    [255, 255, 255],
    [128, 128, 128],
    [192, 192, 192],
    [255, 0, 0],
    [128, 0, 0],
    [255, 165, 0],
    [255, 215, 0],
    [255, 255, 0],
    [128, 128, 0],
    [0, 255, 0],
    [0, 128, 0],
    [0, 128, 128],
    [0, 255, 255],
    [0, 0, 255],
    [0, 0, 128],
    [128, 0, 128],
    [255, 0, 255],
    [255, 192, 203],
    [165, 42, 42],
    [139, 69, 19],
    [210, 180, 140],
    [70, 130, 180],
    [46, 139, 87],
];

/// Swatch that opens the full colour picker.
pub(super) fn color_button(
    ui: &mut egui::Ui,
    id: egui::Id,
    rgb: &mut [u8; 3],
    recent: &mut Vec<[u8; 3]>,
    on_eyedropper: &mut bool,
) -> egui::Response {
    let mut color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let response = color_button_impl(
        ui,
        id,
        &mut color,
        egui::color_picker::Alpha::Opaque,
        recent,
        on_eyedropper,
    );
    *rgb = [color.r(), color.g(), color.b()];
    response
}

/// Swatch with transparency for the style editor.
pub(super) fn color_button_alpha(
    ui: &mut egui::Ui,
    id: egui::Id,
    color: &mut Color32,
    recent: &mut Vec<[u8; 3]>,
    on_eyedropper: &mut bool,
) -> egui::Response {
    color_button_impl(
        ui,
        id,
        color,
        egui::color_picker::Alpha::OnlyBlend,
        recent,
        on_eyedropper,
    )
}

fn color_button_impl(
    ui: &mut egui::Ui,
    id: egui::Id,
    color: &mut Color32,
    alpha: egui::color_picker::Alpha,
    recent: &mut Vec<[u8; 3]>,
    on_eyedropper: &mut bool,
) -> egui::Response {
    let popup_id = id.with("popup");
    let state_id = id.with("picker-edit");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(24.0, 20.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::ColorButton, true, t!("Color"))
    });

    let mut confirmed = false;
    let was_open = open;
    egui::Popup::from_toggle_button_response(&response)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(320.0)
        .show(|ui| {
            // One fixed width: the picker, the code field and the rows below all follow it.
            ui.set_width(300.0);
            ui.spacing_mut().slider_width = 220.0;
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            // The caller may rebuild the colour from the document every frame. The drag lives here,
            // so the swatch (and a style draft) can follow it without a document edit on each tick.
            let mut state = ui.data(|data| data.get_temp::<PickerEdit>(state_id)).unwrap_or(PickerEdit {
                origin: *color,
                current: *color,
            });
            let mut value = state.current;
            // Dragging updates the preview only. A click on a swatch, a pasted code or a finished
            // code field is one explicit choice and applies immediately.
            let picker_top = ui.next_widget_position();
            let _dragged = egui::color_picker::color_picker_color32(ui, &mut value, alpha);
            let picker_bounds = ui.min_rect();
            ui.data_mut(|data| {
                data.insert_temp(
                    picker_surface_id(),
                    egui::Rect::from_min_max(
                        egui::pos2(picker_bounds.left(), picker_top.y),
                        picker_bounds.right_bottom(),
                    ),
                )
            });
            let mut apply_now = code_field(ui, id, &mut value, alpha);
            if let Some(name) = nearest_name(color_rgb(value)) {
                ui.label(
                    egui::RichText::new(tf!("Nombre HTML: {name}", name = name))
                        .size(11.5)
                        .color(ui.visuals().weak_text_color()),
                );
            }
            // Actions sit above the format list and the palette so they stay on screen.
            ui.horizontal(|ui| {
                apply_now |= clipboard_row(ui, id, &mut value, alpha);
                if eyedropper_button(ui).clicked() {
                    *on_eyedropper = true;
                    ui.close();
                }
            });
            let mut cancel = false;
            let mut commit_code = false;
            ui.horizontal_wrapped(|ui| {
                if ui.button(t!("Aplicar")).clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    commit_code = true;
                    apply_now = true;
                    ui.close();
                }
                if ui.button(t!("Cancelar")).clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    cancel = true;
                    apply_now = false;
                    ui.close();
                }
                if ui.button(t!("Guardar en mis colores")).clicked() {
                    remember_color(recent, color_rgb(value));
                }
            });
            if cancel {
                value = state.origin;
            } else if commit_code {
                // Aplicar must honour a code that is still focused (the field applies on blur).
                if let Some(buffer) = ui.data(|data| data.get_temp::<String>(id.with("code").with("buffer"))) {
                    if let Some(rgb) = parse_color(&buffer) {
                        let _ = apply_rgb(&mut value, rgb, alpha);
                    }
                }
            }
            formats_row(ui, value, alpha);
            ui.separator();
            apply_now |= palette_grid(ui, id, &mut value, alpha);
            apply_now |= recent_grid(ui, id, recent, &mut value, alpha);
            if cancel {
                apply_now = false;
                value = state.origin;
            }
            state.current = value;
            *color = value;
            if apply_now && state.current != state.origin {
                confirmed = true;
                remember_color(recent, color_rgb(state.current));
                state.origin = state.current;
            }
            ui.data_mut(|data| data.insert_temp(state_id, state));
        });

    let now_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    if was_open && !now_open {
        if let Some(state) = ui.data(|data| data.get_temp::<PickerEdit>(state_id)) {
            // Clicking outside, Esc or Cancelar drops a drag that was never applied.
            if !confirmed {
                *color = state.origin;
            }
        }
        ui.data_mut(|data| {
            data.remove::<PickerEdit>(state_id);
            data.remove::<egui::Rect>(picker_surface_id());
        });
    }
    if ui.is_rect_visible(rect) {
        paint_swatch(
            ui,
            rect,
            *color,
            now_open,
            alpha != egui::color_picker::Alpha::Opaque,
        );
    }
    if confirmed {
        response.mark_changed();
    }
    response
}

/// Colour being edited in the popup, and the one to restore if the edit is cancelled.
#[derive(Clone, Copy)]
struct PickerEdit {
    origin: Color32,
    current: Color32,
}

/// Temp id of the open picker's drag surface (the square and the sliders).
pub(super) fn picker_surface_id() -> egui::Id {
    egui::Id::new("snapcue-color-picker-surface")
}

fn paint_swatch(ui: &egui::Ui, rect: egui::Rect, color: Color32, open: bool, has_alpha: bool) {
    let painter = ui.painter();
    if has_alpha {
        let step = 5.0;
        let mut y = rect.top();
        let mut row = 0;
        while y < rect.bottom() {
            let mut x = rect.left();
            let mut column = 0;
            while x < rect.right() {
                if (row + column) % 2 == 0 {
                    let cell = egui::Rect::from_min_max(
                        egui::pos2(x, y),
                        egui::pos2((x + step).min(rect.right()), (y + step).min(rect.bottom())),
                    );
                    painter.rect_filled(cell, egui::CornerRadius::ZERO, Color32::from_gray(170));
                }
                x += step;
                column += 1;
            }
            y += step;
            row += 1;
        }
    }
    let radius = egui::CornerRadius::same(2);
    painter.rect_filled(rect.shrink(1.0), radius, color);
    let stroke = if open {
        ui.visuals().widgets.open.bg_fill
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke.color
    };
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
}

fn code_field(
    ui: &mut egui::Ui,
    id: egui::Id,
    color: &mut Color32,
    alpha: egui::color_picker::Alpha,
) -> bool {
    let code_id = id.with("code");
    let current = color_rgb(*color);
    let buffer_id = code_id.with("buffer");
    let invalid_id = code_id.with("invalid");
    let mut buffer = ui
        .data(|data| data.get_temp::<String>(buffer_id))
        .unwrap_or_else(|| hex_text(current));
    let response = ui.add(
        egui::TextEdit::singleline(&mut buffer)
            .id(code_id)
            .hint_text(t!("#RRGGBB, rgb(), hsl(), &H…& o nombre HTML"))
            .desired_width(f32::INFINITY),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, t!("Código")));
    if response.gained_focus() {
        select_all(ui, response.id, &buffer);
    }
    let mut invalid = ui.data(|data| data.get_temp::<bool>(invalid_id).unwrap_or(false));
    let mut changed = false;
    if response.changed() {
        invalid = false;
    }
    if !response.has_focus() && !response.changed() && !response.lost_focus() {
        buffer = hex_text(current);
    }
    if response.lost_focus() {
        match parse_color(&buffer) {
            Some(rgb) => {
                changed = apply_rgb(color, rgb, alpha);
                buffer = hex_text(rgb);
                invalid = false;
            }
            None => invalid = true,
        }
    }
    if invalid {
        ui.painter().rect_stroke(
            response.rect.expand(1.0),
            egui::CornerRadius::same(2),
            egui::Stroke::new(1.0_f32, ui.visuals().error_fg_color),
            egui::StrokeKind::Inside,
        );
    }
    ui.data_mut(|data| {
        data.insert_temp(buffer_id, buffer);
        data.insert_temp(invalid_id, invalid);
    });
    changed
}

fn select_all(ui: &egui::Ui, id: egui::Id, text: &str) {
    use egui::text::{CCursor, CCursorRange};
    if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
        let end = text.chars().count();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(end))));
        state.store(ui.ctx(), id);
    }
}

fn formats_row(ui: &mut egui::Ui, color: Color32, _alpha: egui::color_picker::Alpha) {
    let rgb = color_rgb(color);
    let values = [
        ("HEX", hex_text(rgb)),
        ("RGB", rgb_text(rgb)),
        ("HSL", hsl_text(rgb)),
        ("ASS", ass_text(rgb)),
    ];
    egui::Grid::new("color-formats").num_columns(3).spacing([8.0, 3.0]).show(ui, |ui| {
        for (name, value) in values {
            ui.label(egui::RichText::new(name).size(11.5).color(ui.visuals().weak_text_color()));
            ui.label(egui::RichText::new(value.clone()).size(12.0).monospace());
            let copy = ui.small_button(icon::COPY);
            copy.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tf!("Copiar {format}", format = name))
            });
            if copy.on_hover_text(tf!("Copiar {format}", format = name)).clicked() {
                ui.ctx().copy_text(value);
            }
            ui.end_row();
        }
    });
}

fn clipboard_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    color: &mut Color32,
    alpha: egui::color_picker::Alpha,
) -> bool {
    let note_id = id.with("paste-note");
    let mut failed = ui.data(|data| data.get_temp::<bool>(note_id).unwrap_or(false));
    let mut changed = false;
    if ui.button(t!("Copiar")).clicked() {
        ui.ctx().copy_text(hex_text(color_rgb(*color)));
        failed = false;
    }
    if ui.button(t!("Pegar")).clicked() {
        match clipboard_color_text(ui.ctx()).and_then(|text| parse_color(&text)) {
            Some(rgb) => {
                changed = apply_rgb(color, rgb, alpha);
                failed = false;
            }
            None => failed = true,
        }
    }
    if failed {
        ui.label(
            egui::RichText::new(t!("No hay un color en el portapapeles"))
                .size(11.5)
                .color(ui.visuals().error_fg_color),
        );
    }
    ui.data_mut(|data| data.insert_temp(note_id, failed));
    changed
}

fn palette_grid(
    ui: &mut egui::Ui,
    id: egui::Id,
    color: &mut Color32,
    alpha: egui::color_picker::Alpha,
) -> bool {
    let mut changed = false;
    ui.label(egui::RichText::new(t!("Paleta")).size(11.5));
    egui::Grid::new(id.with("palette"))
        .num_columns(12)
        .min_col_width(18.0)
        .min_row_height(18.0)
        .spacing([4.0, 4.0])
        .show(ui, |ui| {
            for (index, rgb) in PALETTE.iter().enumerate() {
                if swatch(ui, *rgb, egui::vec2(18.0, 18.0), palette_label(*rgb)).clicked() {
                    changed |= apply_rgb(color, *rgb, alpha);
                }
                if (index + 1) % 12 == 0 {
                    ui.end_row();
                }
            }
        });
    changed
}

fn recent_grid(
    ui: &mut egui::Ui,
    id: egui::Id,
    recent: &[[u8; 3]],
    color: &mut Color32,
    alpha: egui::color_picker::Alpha,
) -> bool {
    if recent.is_empty() {
        return false;
    }
    let mut changed = false;
    ui.label(egui::RichText::new(t!("Recientes")).size(11.5));
    egui::Grid::new(id.with("recent"))
        .num_columns(12)
        .min_col_width(18.0)
        .min_row_height(18.0)
        .spacing([4.0, 4.0])
        .show(ui, |ui| {
            for (index, rgb) in recent.iter().enumerate() {
                let label = tf!("Color reciente {hex}", hex = hex_text(*rgb));
                if swatch(ui, *rgb, egui::vec2(18.0, 18.0), label).clicked() {
                    changed |= apply_rgb(color, *rgb, alpha);
                }
                if (index + 1) % 12 == 0 {
                    ui.end_row();
                }
            }
        });
    changed
}

fn palette_label(rgb: [u8; 3]) -> String {
    match nearest_name(rgb) {
        Some(name) => tf!("Paleta {name}", name = name),
        None => tf!("Paleta {hex}", hex = hex_text(rgb)),
    }
}

fn swatch(ui: &mut egui::Ui, rgb: [u8; 3], size: egui::Vec2, label: String) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label.clone()));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = egui::CornerRadius::same(2);
        painter.rect_filled(rect, radius, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    response
}

fn remember_color(recent: &mut Vec<[u8; 3]>, rgb: [u8; 3]) {
    recent.retain(|existing| *existing != rgb);
    recent.insert(0, rgb);
    recent.truncate(crate::settings::MAX_RECENT_COLORS);
}

fn color_rgb(color: Color32) -> [u8; 3] {
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    [r, g, b]
}

fn apply_rgb(color: &mut Color32, rgb: [u8; 3], alpha: egui::color_picker::Alpha) -> bool {
    let updated = set_rgb(*color, rgb, alpha);
    if updated == *color {
        return false;
    }
    *color = updated;
    true
}

fn set_rgb(color: Color32, rgb: [u8; 3], alpha: egui::color_picker::Alpha) -> Color32 {
    if alpha == egui::color_picker::Alpha::Opaque {
        Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    } else {
        let [_, _, _, a] = color.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
    }
}

/// `#RRGGBB` (uppercase) of an RGB colour.
pub(super) fn hex_text(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// `rgb(255, 128, 0)`.
pub(super) fn rgb_text(rgb: [u8; 3]) -> String {
    format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2])
}

/// `hsl(30, 100%, 50%)`.
pub(super) fn hsl_text(rgb: [u8; 3]) -> String {
    let (h, s, l) = rgb_to_hsl(rgb);
    format!(
        "hsl({}, {:.0}%, {:.0}%)",
        h.round() as i32,
        s.round(),
        l.round()
    )
}

/// `&HBBGGRR&` (ASS order, no alpha).
pub(super) fn ass_text(rgb: [u8; 3]) -> String {
    format!("&H{:02X}{:02X}{:02X}&", rgb[2], rgb[1], rgb[0])
}

/// Exact CSS/HTML name of a colour, if any.
pub(super) fn nearest_name(rgb: [u8; 3]) -> Option<&'static str> {
    HTML_COLORS
        .iter()
        .find_map(|(name, value)| (*value == rgb).then_some(*name))
}

/// Parses any of the accepted colour codes.
pub(super) fn parse_color(text: &str) -> Option<[u8; 3]> {
    let text = clean(text);
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();

    // ASS override tag: \1c&HBBGGRR&
    if let Some(rest) = lower.strip_prefix("\\1c") {
        let rest = rest.trim();
        let hex = rest.strip_prefix("&h")?;
        return parse_ass_hex(hex);
    }
    if let Some(hex) = lower.strip_prefix("&h") {
        return parse_ass_hex(hex);
    }
    if let Some(hex) = lower.strip_prefix("0x") {
        return parse_hex_plain(hex);
    }
    if let Some(inner) = function_args(&lower, "rgb") {
        return parse_rgb_args(inner);
    }
    if let Some(inner) = function_args(&lower, "hsl") {
        return parse_hsl_args(inner);
    }
    if let Some(inner) = function_args(&lower, "hsv") {
        return parse_hsv_args(inner);
    }
    let hex = lower.strip_prefix('#').unwrap_or(&lower);
    if let Some(rgb) = parse_hex_plain(hex) {
        return Some(rgb);
    }
    HTML_COLORS
        .iter()
        .find_map(|(name, value)| (*name == lower).then_some(*value))
}

fn clean(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let trimmed = text
            .trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '{' | '}'));
        if trimmed.len() == text.len() {
            return text;
        }
        text = trimmed;
    }
}

fn function_args<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(name)?;
    let inner = rest.strip_prefix('(')?;
    inner.strip_suffix(')')
}

fn parse_hex_plain(hex: &str) -> Option<[u8; 3]> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let mut digits = hex.chars().map(|c| c.to_digit(16).unwrap() as u8);
            Some([
                digits.next()? * 17,
                digits.next()? * 17,
                digits.next()? * 17,
            ])
        }
        // The last two digits are alpha, which the swatches do not keep.
        6 | 8 => {
            let value = u32::from_str_radix(&hex[..6], 16).ok()?;
            Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
        }
        _ => None,
    }
}

fn parse_ass_hex(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.trim().trim_end_matches('&');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digits = match hex.len() {
        6 => hex,
        8 => &hex[2..],
        _ => return None,
    };
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some([
        (value & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        ((value >> 16) & 0xFF) as u8,
    ])
}

fn split_args(inner: &str) -> Vec<&str> {
    inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect()
}

fn parse_channel(part: &str) -> Option<u8> {
    let part = part.trim();
    if let Some(percent) = part.strip_suffix('%') {
        let value = percent.trim().parse::<f32>().ok()?;
        if !(0.0..=100.0).contains(&value) {
            return None;
        }
        return Some((value * 255.0 / 100.0).round() as u8);
    }
    let value = part.parse::<f32>().ok()?;
    if !(0.0..=255.0).contains(&value) {
        return None;
    }
    Some(value.round() as u8)
}

fn parse_percent(part: &str) -> Option<f32> {
    let part = part.trim().strip_suffix('%').unwrap_or(part.trim());
    let value = part.parse::<f32>().ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

fn parse_angle(part: &str) -> Option<f32> {
    let part = part.trim();
    let part = part
        .strip_suffix("deg")
        .or_else(|| part.strip_suffix('°'))
        .unwrap_or(part);
    let value = part.trim().parse::<f32>().ok()?;
    value.is_finite().then_some(value)
}

fn parse_rgb_args(inner: &str) -> Option<[u8; 3]> {
    let parts = split_args(inner);
    if parts.len() != 3 {
        return None;
    }
    Some([
        parse_channel(parts[0])?,
        parse_channel(parts[1])?,
        parse_channel(parts[2])?,
    ])
}

fn parse_hsl_args(inner: &str) -> Option<[u8; 3]> {
    let parts = split_args(inner);
    if parts.len() != 3 {
        return None;
    }
    let h = parse_angle(parts[0])?;
    let s = parse_percent(parts[1])?;
    let l = parse_percent(parts[2])?;
    Some(hsl_to_rgb(h, s, l))
}

fn parse_hsv_args(inner: &str) -> Option<[u8; 3]> {
    let parts = split_args(inner);
    if parts.len() != 3 {
        return None;
    }
    let h = parse_angle(parts[0])?;
    let s = parse_percent(parts[1])?;
    let v = parse_percent(parts[2])?;
    Some(hsv_to_rgb(h, s, v))
}

/// RGB → HSL (hue in degrees, saturation and lightness in percent).
pub(super) fn rgb_to_hsl(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta.abs() < f32::EPSILON {
        return (0.0, 0.0, lightness * 100.0);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == r {
        60.0 * (((g - b) / delta) % 6.0)
    } else if max == g {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    (hue.rem_euclid(360.0), saturation * 100.0, lightness * 100.0)
}

/// HSL → RGB (hue in degrees, saturation and lightness in percent).
pub(super) fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0) / 60.0;
    let s = (s / 100.0).clamp(0.0, 1.0);
    let l = (l / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h.floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0) / 60.0;
    let s = (s / 100.0).clamp(0.0, 1.0);
    let v = (v / 100.0).clamp(0.0, 1.0);
    let sector = h.floor() as i32 % 6;
    let f = h - h.floor();
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match sector {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_text_is_uppercase_with_hash() {
        assert_eq!(hex_text([0, 0x12, 0xFF]), "#0012FF");
    }

    #[test]
    fn the_formatters_produce_the_documented_spelling() {
        assert_eq!(rgb_text([255, 128, 0]), "rgb(255, 128, 0)");
        assert_eq!(hsl_text([255, 128, 0]), "hsl(30, 100%, 50%)");
        assert_eq!(ass_text([255, 128, 0]), "&H0080FF&");
    }

    #[test]
    fn parse_accepts_every_documented_hex_form() {
        assert_eq!(parse_color("#12AB34"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color("12ab34"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color("#F0A"), Some([0xFF, 0x00, 0xAA]));
        assert_eq!(parse_color("#12AB34FF"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color("0x12ab34"), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color("  '#12AB34'; "), Some([0x12, 0xAB, 0x34]));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("not a colour"), None);
    }

    #[test]
    fn parse_accepts_rgb_percentages_and_spaces() {
        assert_eq!(parse_color("rgb(1, 2, 3)"), Some([1, 2, 3]));
        assert_eq!(parse_color(" rgb(1 2 3) "), Some([1, 2, 3]));
        assert_eq!(parse_color("RGB(50%, 50%, 50%)"), Some([128, 128, 128]));
        assert_eq!(parse_color("rgb(300,0,0)"), None);
        assert_eq!(parse_color("rgb(1,2)"), None);
    }

    #[test]
    fn parse_accepts_hsl_and_hsv_in_degrees() {
        assert_eq!(parse_color("hsl(0, 100%, 50%)"), Some([255, 0, 0]));
        assert_eq!(parse_color("hsl(120deg, 100%, 50%)"), Some([0, 255, 0]));
        assert_eq!(parse_color("hsl(240 100% 50%)"), Some([0, 0, 255]));
        assert_eq!(parse_color("hsv(120, 100%, 100%)"), Some([0, 255, 0]));
        assert_eq!(parse_color("hsl(0, 200%, 50%)"), None);
    }

    #[test]
    fn parse_uses_ass_bgr_order_and_ignores_the_alpha() {
        assert_eq!(parse_color("&H0000FF&"), Some([0xFF, 0, 0]));
        assert_eq!(parse_color("&HFF0000"), Some([0, 0, 0xFF]));
        assert_eq!(parse_color("&H00112233&"), Some([0x33, 0x22, 0x11]));
        assert_eq!(parse_color("&H112233"), Some([0x33, 0x22, 0x11]));
        assert_eq!(parse_color("\\1c&H0000FF&"), Some([0xFF, 0, 0]));
    }

    #[test]
    fn parse_accepts_the_css_names_in_any_case() {
        assert_eq!(parse_color("red"), Some([255, 0, 0]));
        assert_eq!(parse_color(" Orange "), Some([255, 165, 0]));
        assert_eq!(parse_color("SKYBLUE"), Some([135, 206, 235]));
        assert_eq!(parse_color("rebeccapurple"), Some([102, 51, 153]));
        assert_eq!(parse_color("gray"), Some([128, 128, 128]));
        assert_eq!(parse_color("grey"), Some([128, 128, 128]));
        assert_eq!(parse_color("notacolour"), None);
    }

    #[test]
    fn every_html_name_round_trips_through_parse_and_nearest_name() {
        for (name, rgb) in HTML_COLORS {
            assert_eq!(parse_color(name), Some(*rgb), "{name}");
            assert!(nearest_name(*rgb).is_some(), "{name}");
        }
        assert_eq!(nearest_name([255, 0, 0]), Some("red"));
        assert_eq!(nearest_name([1, 2, 3]), None);
    }

    #[test]
    fn the_formatters_can_be_parsed_back() {
        for rgb in [[255, 128, 0], [18, 171, 52], [0, 0, 0], [255, 255, 255]] {
            assert_eq!(parse_color(&hex_text(rgb)), Some(rgb));
            assert_eq!(parse_color(&rgb_text(rgb)), Some(rgb));
            assert_eq!(parse_color(&ass_text(rgb)), Some(rgb));
        }
        assert_eq!(parse_color(&hsl_text([255, 128, 0])), Some([255, 128, 0]));
    }

    #[test]
    fn hsl_and_rgb_round_trip_within_one_step() {
        for rgb in [
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [18, 171, 52],
            [200, 100, 50],
            [7, 90, 190],
        ] {
            let (h, s, l) = rgb_to_hsl(rgb);
            let back = hsl_to_rgb(h, s, l);
            for channel in 0..3 {
                let difference = (back[channel] as i16 - rgb[channel] as i16).abs();
                assert!(difference <= 1, "{rgb:?} -> {back:?}");
            }
        }
    }
}
