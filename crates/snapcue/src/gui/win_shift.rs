//! Full form for "Shift times" (see `crate::shift`): by amount (time or
//! frames) or up to a reference, with scope, affected times, filters and a
//! preview of what will change before applying it.

use super::*;
use crate::shift::{self, FrameMap, Scope, ShiftSpec, Unit, Which};
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShiftMode {
    /// One fixed amount.
    Amount,
    /// What is needed for the active line to match a reference.
    Reference,
    /// Stretches or compresses the times around an anchor, with an optional offset.
    Scale,
    /// Two lines with their new times fix the offset and the scale (two-point sync).
    Sync,
}

/// Point that does not move when scaling.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ScaleAnchor {
    Zero,
    FirstLine,
    ActiveLine,
    VideoPosition,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RefTarget {
    VideoPosition,
    LineStart,
    LineEnd,
    Typed,
}

#[derive(Clone, Debug)]
pub(super) struct ShiftForm {
    pub mode: ShiftMode,
    pub unit: Unit,
    pub amount: String,
    pub forward: bool,
    pub which: Which,
    pub scope: Scope,
    /// Empty = all styles.
    pub style: String,
    pub skip_comments: bool,
    /// Reference: use the end (instead of the start) of the active line as the origin.
    pub from_end: bool,
    pub target: RefTarget,
    pub target_line: u32,
    pub target_time: String,
    /// Scale in percent (100 = no change).
    pub scale: String,
    pub anchor: ScaleAnchor,
    /// Sync: reference lines (number) and the new start time of each one.
    pub sync_a: u32,
    pub sync_b: u32,
    pub sync_a_time: String,
    pub sync_b_time: String,
}

impl Default for ShiftForm {
    fn default() -> Self {
        Self {
            mode: ShiftMode::Amount,
            unit: Unit::Time,
            amount: "0:00:00.50".to_owned(),
            forward: true,
            which: Which::Both,
            scope: Scope::All,
            style: String::new(),
            skip_comments: false,
            from_end: false,
            target: RefTarget::VideoPosition,
            target_line: 1,
            target_time: "0:00:00.00".to_owned(),
            scale: "100".to_owned(),
            anchor: ScaleAnchor::Zero,
            sync_a: 1,
            sync_b: 2,
            sync_a_time: "0:00:00.00".to_owned(),
            sync_b_time: "0:00:00.00".to_owned(),
        }
    }
}

/// Converts the form into the shift specification, the shift in
/// microseconds (if known) and, if something is missing or invalid, the error message.
fn resolve_shift(
    form: &ShiftForm,
    lines: &[snapcue_contracts::SubtitleLine],
    active: Option<u64>,
    position: Option<Time>,
) -> (ShiftSpec, Option<i64>, Option<String>) {
    let mut spec = ShiftSpec {
        which: form.which,
        scope: form.scope,
        style: (!form.style.is_empty()).then(|| form.style.clone()),
        skip_comments: form.skip_comments,
        ..ShiftSpec::default()
    };
    let mut delta = None;
    let mut error = None;
    match form.mode {
        ShiftMode::Amount => {
            let sign = if form.forward { 1 } else { -1 };
            match form.unit {
                Unit::Time => match parse_time(&form.amount) {
                    Some(t) => {
                        spec.unit = Unit::Time;
                        spec.micros = sign * t.0;
                        delta = Some(spec.micros);
                    }
                    None => error = Some(t!("Cantidad: usa el formato h:mm:ss.cc").to_owned()),
                },
                Unit::Frames => match form.amount.trim().parse::<i64>() {
                    Ok(n) => {
                        spec.unit = Unit::Frames;
                        spec.frames = sign * n.abs();
                    }
                    Err(_) => {
                        error =
                            Some(t!("Cantidad: escribe un número entero de fotogramas").to_owned())
                    }
                },
            }
        }
        ShiftMode::Scale => {
            let sign = if form.forward { 1 } else { -1 };
            let percent = form
                .scale
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|p| *p > 0.0);
            let offset = parse_time(&form.amount);
            let anchor = match form.anchor {
                ScaleAnchor::Zero => Some(Time(0)),
                ScaleAnchor::FirstLine => lines.first().map(|l| l.start),
                ScaleAnchor::ActiveLine => active
                    .and_then(|id| lines.iter().find(|l| l.id == id))
                    .map(|l| l.start),
                ScaleAnchor::VideoPosition => position,
            };
            match (percent, offset, anchor) {
                (Some(percent), Some(offset), Some(anchor)) => {
                    spec.unit = Unit::Time;
                    spec.scale = percent / 100.0;
                    spec.anchor = anchor;
                    spec.micros = sign * offset.0;
                    delta = Some(spec.micros);
                }
                (None, _, _) => {
                    error =
                        Some(t!("Escala: un porcentaje mayor que 0 (100 = sin cambio)").to_owned())
                }
                (_, None, _) => error = Some(t!("Desfase: usa el formato h:mm:ss.cc").to_owned()),
                (_, _, None) => {
                    error =
                        Some(t!("Ancla: no hay línea o vídeo para usar como punto fijo").to_owned())
                }
            }
        }
        ShiftMode::Sync => {
            let line_at = |n: u32| lines.get(n.saturating_sub(1) as usize);
            match (
                line_at(form.sync_a),
                line_at(form.sync_b),
                parse_time(&form.sync_a_time),
                parse_time(&form.sync_b_time),
            ) {
                (Some(a), Some(b), Some(a2), Some(b2)) => match shift::sync_two_points(a.start, a2, b.start, b2) {
                    Some((scale, micros)) => {
                        spec.unit = Unit::Time;
                        spec.scale = scale;
                        spec.anchor = a.start;
                        spec.micros = micros;
                        delta = Some(micros);
                    }
                    None => {
                        error = Some(
                            t!("Sincronizar: las dos líneas deben tener inicios distintos y mantener su orden").to_owned(),
                        )
                    }
                },
                (None, _, _, _) | (_, None, _, _) => error = Some(t!("Sincronizar: elige líneas que existan").to_owned()),
                _ => error = Some(t!("Sincronizar: tiempos con el formato h:mm:ss.cc").to_owned()),
            }
        }
        ShiftMode::Reference => {
            let source = active.and_then(|id| lines.iter().find(|l| l.id == id));
            let from = source.map(|l| if form.from_end { l.end } else { l.start });
            let line_at = |n: u32| lines.get(n.saturating_sub(1) as usize);
            let to = match form.target {
                RefTarget::VideoPosition => position,
                RefTarget::LineStart => line_at(form.target_line).map(|l| l.start),
                RefTarget::LineEnd => line_at(form.target_line).map(|l| l.end),
                RefTarget::Typed => parse_time(&form.target_time),
            };
            match (from, to) {
                (Some(from), Some(to)) => {
                    spec.unit = Unit::Time;
                    spec.micros = to.0 - from.0;
                    delta = Some(spec.micros);
                }
                (None, _) => {
                    error = Some(t!("Elige primero la línea que servirá de origen").to_owned())
                }
                (_, None) => {
                    error = Some(match form.target {
                        RefTarget::VideoPosition => {
                            t!("Abre un vídeo para usar su posición").to_owned()
                        }
                        RefTarget::Typed => t!("Tiempo: usa el formato h:mm:ss.cc").to_owned(),
                        _ => t!("La línea de referencia no existe").to_owned(),
                    });
                }
            }
        }
    }
    (spec, delta, error)
}

impl SnapCueApp {
    /// Content of the "Shift times" section of the Tools tab.
    pub(super) fn shift_section(&mut self, ui: &mut egui::Ui) {
        let tokens = theme::current(ui.ctx());
        let mut form = self.tools.shift.clone();
        let lines = self
            .core
            .document()
            .map(|d| d.lines.as_slice())
            .unwrap_or_default();
        let selected = &self.core.selection.selected;
        let active = self.core.selection.active;
        let timecodes = self
            .core
            .video
            .as_ref()
            .map(|v| v.info().timecodes.as_slice())
            .unwrap_or_default();
        let has_video = !timecodes.is_empty();
        let position = self.core.video.as_ref().map(|v| v.position());
        let styles = self.core.styles();
        if !has_video && form.unit == Unit::Frames {
            form.unit = Unit::Time;
        }
        let map = has_video.then(|| FrameMap {
            timecodes,
        });

        // --- Summary and "Apply" at the top: always visible even when the form is long ---
        let (spec, delta_micros, error) = resolve_shift(&form, lines, active, position);
        let changes = if error.is_none() {
            shift::plan(lines, selected, &spec, map.as_ref())
        } else {
            Vec::new()
        };
        let mut apply = false;
        widgets::card(ui, |ui| {
            if let Some(message) = &error {
                ui.label(egui::RichText::new(message).color(tokens.warning));
            } else {
                let summary = match (spec.unit, delta_micros) {
                    (Unit::Frames, _) => tf!(
                        "{count} fotograma(s)",
                        count = if spec.frames >= 0 {
                            format!("+{}", spec.frames)
                        } else {
                            spec.frames.to_string()
                        }
                    ),
                    (Unit::Time, Some(micros)) => {
                        let mut text = shift::format_signed(micros);
                        if let Some(map) = &map {
                            let per_frame = map.time_of(1).0 - map.time_of(0).0;
                            if per_frame > 0 {
                                text.push_str(&tf!(
                                    " (≈ {frames:.1} fotogramas)",
                                    frames = micros as f64 / per_frame as f64
                                ));
                            }
                        }
                        text
                    }
                    _ => String::new(),
                };
                ui.label(
                    egui::RichText::new(tf!("Desplazamiento: {summary}", summary = summary))
                        .monospace()
                        .size(12.5),
                );
                if (spec.scale - 1.0).abs() > f64::EPSILON {
                    ui.label(
                        egui::RichText::new(tf!(
                            "Escala: ×{factor:.6} ({percent:.4} %) respecto a {anchor}",
                            factor = spec.scale,
                            percent = spec.scale * 100.0,
                            anchor = spec.anchor.ass()
                        ))
                        .monospace()
                        .size(12.0),
                    );
                }
                ui.label(
                    egui::RichText::new(match changes.len() {
                        0 => t!("No cambiaría ninguna línea.").to_owned(),
                        1 => t!("Cambiará 1 línea.").to_owned(),
                        n => tf!("Cambiará {n} líneas.", n = n),
                    })
                    .color(if changes.is_empty() {
                        tokens.warning
                    } else {
                        tokens.text
                    }),
                );
                if let Some((id, start, end)) = changes.first() {
                    if let Some(index) = lines.iter().position(|l| l.id == *id) {
                        let before = &lines[index];
                        ui.label(
                            egui::RichText::new(tf!(
                                "Línea {number}: {old_start} → {new_start}  ·  {old_end} → {new_end}",
                                number = index + 1,
                                old_start = before.start.ass(),
                                new_start = start.ass(),
                                old_end = before.end.ass(),
                                new_end = end.ass()
                            ))
                            .monospace()
                            .size(11.5)
                            .color(tokens.text_weak),
                        );
                    }
                }
                if matches!(
                    spec.scope,
                    Scope::Selected | Scope::FromSelected | Scope::UpToSelected
                ) && selected.is_empty()
                {
                    ui.label(
                        egui::RichText::new(t!("No hay líneas seleccionadas en la tabla."))
                            .size(12.0)
                            .color(tokens.warning),
                    );
                }
            }
            ui.add_space(theme::space::XS);
            apply = ui
                .add_enabled(
                    !changes.is_empty(),
                    egui::Button::new(
                        egui::RichText::new(tf!(
                            "{icon}  Aplicar desplazamiento",
                            icon = icon::CLOCK_COUNTER_CLOCKWISE
                        ))
                        .strong()
                        .color(tokens.on_accent),
                    )
                    .fill(tokens.accent)
                    .min_size(egui::vec2(0.0, 28.0)),
                )
                .on_hover_text(t!("Un único paso de deshacer (Ctrl+Z)"))
                .on_hover_ui(|ui| {
                    if !changes.is_empty() {
                        ui.strong(t!("Comprobar tiempos antes de aplicar"));
                        let (invalid, outside, overlaps) = crate::core::review::shift_risks(
                            lines, &changes, self.core.video.as_ref().map(|v| v.duration()));
                        ui.label(tf!("Duraciones inválidas {i} · Fuera del vídeo {o} · Solapes nuevos entre vecinos {s}",i=invalid,o=outside,s=overlaps));
                    }
                })
                .clicked();
        });
        ui.add_space(theme::space::SM);

        // --- Mode ---
        ui.horizontal_wrapped(|ui| {
            if widgets::chip(ui, t!("Cantidad"), form.mode == ShiftMode::Amount).clicked() {
                form.mode = ShiftMode::Amount;
            }
            if widgets::chip(ui, t!("Hasta una referencia"), form.mode == ShiftMode::Reference)
                .on_hover_text(t!("Mueve lo necesario para que la línea activa coincida con la posición del vídeo, con otra línea o con un tiempo"))
                .clicked()
            {
                form.mode = ShiftMode::Reference;
            }
            if widgets::chip(ui, t!("Offset / Escala"), form.mode == ShiftMode::Scale)
                .on_hover_text(t!("Estira o comprime los tiempos alrededor de un punto fijo (p. ej. 23,976 → 25 fps) y suma un desfase"))
                .clicked()
            {
                form.mode = ShiftMode::Scale;
                if form.unit == Unit::Frames {
                    form.unit = Unit::Time;
                }
                if parse_time(&form.amount).is_none() {
                    form.amount = "0:00:00.00".to_owned();
                }
            }
            if widgets::chip(ui, t!("Sincronizar"), form.mode == ShiftMode::Sync)
                .on_hover_text(t!("Dos líneas y sus tiempos nuevos: calcula el desfase y la escala para todo el resto"))
                .clicked()
            {
                form.mode = ShiftMode::Sync;
                // Useful starting point: first and last line, with their current starts.
                if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
                    form.sync_a = 1;
                    form.sync_b = lines.len() as u32;
                    form.sync_a_time = first.start.ass();
                    form.sync_b_time = last.start.ass();
                }
            }
        });
        ui.add_space(theme::space::SM);

        // --- Amount or reference ---
        match form.mode {
            ShiftMode::Amount => {
                ui.horizontal_wrapped(|ui| {
                    widgets::field_label(ui, t!("Unidad"));
                    if widgets::chip(ui, t!("Tiempo"), form.unit == Unit::Time).clicked() {
                        form.unit = Unit::Time;
                        if form.amount.trim().parse::<i64>().is_ok() {
                            form.amount = "0:00:00.50".to_owned();
                        }
                    }
                    ui.add_enabled_ui(has_video, |ui| {
                        if widgets::chip(ui, t!("Fotogramas"), form.unit == Unit::Frames)
                            .on_hover_text(t!(
                                "Cuenta fotogramas reales del vídeo abierto (respeta VFR)"
                            ))
                            .clicked()
                        {
                            form.unit = Unit::Frames;
                            if parse_time(&form.amount).is_some() {
                                form.amount = "12".to_owned();
                            }
                        }
                    });
                });
                widgets::form_row(ui, t!("Cantidad"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.amount)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(110.0)
                            .hint_text(if form.unit == Unit::Time {
                                t!("h:mm:ss.cc")
                            } else {
                                t!("nº de fotogramas")
                            }),
                    );
                });
                // Own row, stacked chips: side by side the two buttons wrapped unevenly in a narrow panel.
                widgets::form_row(ui, t!("Dirección"), |ui| {
                    ui.vertical(|ui| {
                        if widgets::chip(ui, t!("Adelantar +"), form.forward).clicked() {
                            form.forward = true;
                        }
                        if widgets::chip(ui, t!("Atrasar −"), !form.forward).clicked() {
                            form.forward = false;
                        }
                    });
                });
            }
            ShiftMode::Scale => {
                widgets::form_row(ui, t!("Escala %"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.scale)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(90.0),
                    );
                    if ui
                        .small_button("23,976→25")
                        .on_hover_text(t!("Pasa de 23,976 a 25 fps: 95,904 %"))
                        .clicked()
                    {
                        form.scale = "95.904".to_owned();
                    }
                    if ui
                        .small_button("25→23,976")
                        .on_hover_text(t!("Pasa de 25 a 23,976 fps: 104,271 %"))
                        .clicked()
                    {
                        form.scale = "104.271".to_owned();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    widgets::field_label(ui, t!("Punto fijo"));
                    for (anchor, label) in [
                        (ScaleAnchor::Zero, "0:00"),
                        (ScaleAnchor::FirstLine, t!("primera línea")),
                        (ScaleAnchor::ActiveLine, t!("línea activa")),
                        (ScaleAnchor::VideoPosition, t!("posición del vídeo")),
                    ] {
                        if widgets::chip(ui, label, form.anchor == anchor).clicked() {
                            form.anchor = anchor;
                        }
                    }
                });
                widgets::form_row(ui, t!("Desfase"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.amount)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(110.0),
                    );
                });
                widgets::form_row(ui, t!("Dirección"), |ui| {
                    ui.vertical(|ui| {
                        if widgets::chip(ui, t!("Adelantar +"), form.forward).clicked() {
                            form.forward = true;
                        }
                        if widgets::chip(ui, t!("Atrasar −"), !form.forward).clicked() {
                            form.forward = false;
                        }
                    });
                });
            }
            ShiftMode::Sync => {
                let max = lines.len().max(1) as u32;
                for (label, which) in [(t!("Línea A"), 'a'), (t!("Línea B"), 'b')] {
                    let (line_no, buffer) = if which == 'a' {
                        (&mut form.sync_a, &mut form.sync_a_time)
                    } else {
                        (&mut form.sync_b, &mut form.sync_b_time)
                    };
                    let current = lines
                        .get(line_no.saturating_sub(1) as usize)
                        .map(|l| l.start);
                    widgets::form_row(ui, label, |ui| {
                        ui.add(egui::DragValue::new(line_no).range(1..=max));
                        ui.label(
                            egui::RichText::new(match current {
                                Some(start) => tf!("ahora {time}  →", time = start.ass()),
                                None => t!("no existe  →").to_owned(),
                            })
                            .monospace()
                            .size(12.0)
                            .color(tokens.text_weak),
                        );
                        ui.add(
                            egui::TextEdit::singleline(buffer)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(100.0),
                        );
                        if ui
                            .add_enabled(position.is_some(), egui::Button::new(icon::CROSSHAIR))
                            .on_hover_text(t!("Usar la posición del vídeo como tiempo nuevo"))
                            .clicked()
                        {
                            if let Some(time) = position {
                                *buffer = time.ass();
                            }
                        }
                    });
                }
                ui.label(
                    egui::RichText::new(
                        t!("Elige dos líneas lejanas entre sí (p. ej. la primera y la última) y el inicio que deben tener."),
                    )
                    .size(12.0)
                    .color(tokens.text_weak),
                );
            }
            ShiftMode::Reference => {
                let source = active.and_then(|id| lines.iter().find(|l| l.id == id));
                ui.horizontal_wrapped(|ui| {
                    widgets::field_label(ui, t!("Mover el"));
                    if widgets::chip(ui, t!("inicio"), !form.from_end).clicked() {
                        form.from_end = false;
                    }
                    if widgets::chip(ui, t!("fin"), form.from_end).clicked() {
                        form.from_end = true;
                    }
                    match source {
                        Some(line) => {
                            let number = lines
                                .iter()
                                .position(|l| l.id == line.id)
                                .map(|i| i + 1)
                                .unwrap_or(0);
                            ui.label(
                                egui::RichText::new(tf!(
                                    "de la línea activa ({number})",
                                    number = number
                                ))
                                .color(tokens.text_weak),
                            );
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(t!("(elige una línea en la tabla)"))
                                    .color(tokens.warning),
                            );
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    widgets::field_label(ui, t!("hasta"));
                    for (target, label) in [
                        (RefTarget::VideoPosition, t!("la posición del vídeo")),
                        (RefTarget::LineStart, t!("el inicio de la línea")),
                        (RefTarget::LineEnd, t!("el fin de la línea")),
                        (RefTarget::Typed, t!("un tiempo")),
                    ] {
                        if widgets::chip(ui, label, form.target == target).clicked() {
                            form.target = target;
                        }
                    }
                });
                match form.target {
                    RefTarget::LineStart | RefTarget::LineEnd => {
                        widgets::form_row(ui, t!("Línea nº"), |ui| {
                            ui.add(
                                egui::DragValue::new(&mut form.target_line)
                                    .range(1..=lines.len().max(1) as u32),
                            );
                        });
                    }
                    RefTarget::Typed => {
                        widgets::form_row(ui, t!("Tiempo"), |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.target_time)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(110.0),
                            );
                        });
                    }
                    RefTarget::VideoPosition => {}
                }
            }
        }

        // --- Scope, times and filters ---
        ui.add_space(theme::space::SM);
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Afecta a"));
            for (scope, label, tip) in [
                (Scope::All, t!("Todas"), t!("Todas las líneas")),
                (
                    Scope::Selected,
                    t!("Seleccionadas"),
                    t!("Solo las líneas seleccionadas"),
                ),
                (
                    Scope::FromSelected,
                    t!("Desde la seleccionada"),
                    t!("Desde la primera seleccionada hasta el final"),
                ),
                (
                    Scope::UpToSelected,
                    t!("Hasta la seleccionada"),
                    t!("Desde el principio hasta la última seleccionada"),
                ),
            ] {
                if widgets::chip(ui, label, form.scope == scope)
                    .on_hover_text(tip)
                    .clicked()
                {
                    form.scope = scope;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Tiempos"));
            for (which, label) in [
                (Which::Both, t!("Inicio y fin")),
                (Which::Start, t!("Solo inicio")),
                (Which::End, t!("Solo fin")),
            ] {
                if widgets::chip(ui, label, form.which == which).clicked() {
                    form.which = which;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            widgets::field_label(ui, t!("Estilo"));
            egui::ComboBox::from_id_salt("shift_style")
                .width(150.0)
                .selected_text(if form.style.is_empty() {
                    t!("Todos").to_owned()
                } else {
                    form.style.clone()
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(form.style.is_empty(), t!("Todos"))
                        .clicked()
                    {
                        form.style.clear();
                    }
                    for style in &styles {
                        if ui.selectable_label(&form.style == style, style).clicked() {
                            form.style = style.clone();
                        }
                    }
                });
            ui.checkbox(&mut form.skip_comments, t!("Ignorar comentarios"));
        });
        // --- Difference: read only, with a button to use it as the amount ---
        ui.add_space(theme::space::MD);
        widgets::section_header(ui, t!("Diferencia"));
        let source = active.and_then(|id| lines.iter().find(|l| l.id == id));
        let mut use_difference: Option<i64> = None;
        widgets::card(ui, |ui| {
            let row = |ui: &mut egui::Ui,
                       label: &str,
                       micros: Option<i64>,
                       usable: bool|
             -> Option<i64> {
                let mut picked = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(label)
                            .size(12.5)
                            .color(tokens.text_weak),
                    );
                    match micros {
                        Some(value) => {
                            ui.label(
                                egui::RichText::new(shift::format_signed(value))
                                    .monospace()
                                    .size(12.5),
                            );
                            if usable
                                && ui
                                    .small_button(t!("Usar como cantidad"))
                                    .on_hover_text(t!("Pasa esta diferencia a «Cantidad»"))
                                    .clicked()
                            {
                                picked = Some(value);
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new("—").color(tokens.text_faint));
                        }
                    }
                });
                picked
            };
            use_difference = use_difference.or(row(
                ui,
                t!("Inicio de la línea activa − posición del vídeo"),
                source
                    .zip(position)
                    .map(|(l, p)| shift::difference(l.start, p)),
                true,
            ));
            use_difference = use_difference.or(row(
                ui,
                t!("Fin de la línea activa − posición del vídeo"),
                source
                    .zip(position)
                    .map(|(l, p)| shift::difference(l.end, p)),
                true,
            ));
            let _ = row(
                ui,
                t!("Duración de la línea activa"),
                source.map(|l| shift::difference(l.end, l.start)),
                false,
            );
            let (first, last) = (
                lines.iter().find(|l| selected.contains(&l.id)),
                lines.iter().rev().find(|l| selected.contains(&l.id)),
            );
            let _ = row(
                ui,
                t!("Última − primera seleccionada (inicios)"),
                first
                    .zip(last)
                    .filter(|(a, b)| a.id != b.id)
                    .map(|(a, b)| shift::difference(b.start, a.start)),
                false,
            );
        });
        if let Some(value) = use_difference {
            form.mode = ShiftMode::Amount;
            form.unit = Unit::Time;
            form.forward = value >= 0;
            form.amount = Time(value.abs()).ass();
        }
        self.tools.shift = form;
        if apply {
            let applied = self.core.apply_time_changes(&changes);
            self.core.say(
                StatusKind::Success,
                tf!(
                    "Desplazados los tiempos de {applied} línea(s)",
                    applied = applied
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::SubtitleLine;

    fn lines() -> Vec<SubtitleLine> {
        [(1, 10_000), (2, 60_000), (3, 110_000)]
            .into_iter()
            .map(|(id, ms)| SubtitleLine {
                id,
                start: Time::from_ms(ms),
                end: Time::from_ms(ms + 1000),
                ..SubtitleLine::default()
            })
            .collect()
    }

    #[test]
    fn the_scale_mode_builds_a_stretch_around_the_chosen_anchor() {
        let form = ShiftForm {
            mode: ShiftMode::Scale,
            scale: "95,904".to_owned(),
            anchor: ScaleAnchor::FirstLine,
            amount: "0:00:00.50".to_owned(),
            forward: false,
            ..ShiftForm::default()
        };
        let (spec, delta, error) = resolve_shift(&form, &lines(), None, None);
        assert!(error.is_none(), "{error:?}");
        assert!(
            (spec.scale - 0.95904).abs() < 1e-9,
            "acepta la coma decimal"
        );
        assert_eq!(spec.anchor, Time::from_ms(10_000));
        assert_eq!(delta, Some(-500_000));
        // Invalid percentage or no anchor: clear message, nothing applied.
        let bad = ShiftForm {
            scale: "0".to_owned(),
            ..form.clone()
        };
        assert!(resolve_shift(&bad, &lines(), None, None).2.is_some());
        let no_anchor = ShiftForm {
            anchor: ScaleAnchor::VideoPosition,
            ..form
        };
        assert!(
            resolve_shift(&no_anchor, &lines(), None, None).2.is_some(),
            "sin vídeo no hay ancla"
        );
    }

    #[test]
    fn the_sync_mode_maps_two_lines_to_their_new_times() {
        let form = ShiftForm {
            mode: ShiftMode::Sync,
            sync_a: 1,
            sync_b: 3,
            sync_a_time: "0:00:12.00".to_owned(),
            sync_b_time: "0:01:53.00".to_owned(),
            ..ShiftForm::default()
        };
        let (spec, _, error) = resolve_shift(&form, &lines(), None, None);
        assert!(error.is_none(), "{error:?}");
        let plan = shift::plan(&lines(), &Default::default(), &spec, None);
        // Line 1 goes from 10 s to 12 s and line 3 from 110 s to 113 s; line 2 stays between both.
        assert_eq!(plan[0].1, Time::from_ms(12_000));
        assert_eq!(plan[2].1, Time::from_ms(113_000));
        assert_eq!(plan[1].1, Time::from_ms(62_500));
        // Two equal lines do not define the line.
        let same = ShiftForm { sync_b: 1, ..form };
        assert!(resolve_shift(&same, &lines(), None, None).2.is_some());
    }
}
