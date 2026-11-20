//! Cards for the three voice recognition modes (Supreme, Intermediate, Fast) and the model list of each one.
//!
//! The UI only decides the user's *intent* (`VoiceSelection`); [`resolve`] says which model would be used and which
//! one actually runs today: models without a built-in engine are shown with their status, and the transcription falls
//! back to the best available model, saying so.

use crate::{t, tf, theme, widgets};
use eframe::egui::{self, RichText};
use egui_phosphor::regular as icon;
use searsub_ai::models::voice_modes::{
    by_id, catalog, install_state, models_for, models_root, pick_auto_with, recommend_mode, IntermedioChoice,
    Runtime, VoiceMode, VoiceModel, VoiceSelection,
};

/// What model would be used and which one runs.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// The one the selection asks for.
    pub chosen: &'static VoiceModel,
    /// The one that runs (the chosen one if it has an engine; otherwise the best available).
    pub run: &'static VoiceModel,
    /// Reason for the automatic choice, or notice of a substitution.
    pub note: String,
}

type Readiness = std::collections::HashMap<&'static str, (std::time::Instant, bool)>;

/// What [`ready`] has already checked: reading the disk on every frame would be wasteful.
static READINESS: std::sync::Mutex<Option<Readiness>> = std::sync::Mutex::new(None);

/// Can this model run now? Whisper always (the panel warns if its files are missing); the sherpa-onnx ones
/// only with their libraries and their files installed.
pub fn ready(model: &VoiceModel) -> bool {
    match model.runtime {
        Runtime::Whisper => true,
        Runtime::Planned(_) => false,
        Runtime::Sherpa(_) => {
            let mut guard = READINESS.lock().unwrap_or_else(|p| p.into_inner());
            let cache = guard.get_or_insert_with(Default::default);
            if let Some((at, value)) = cache.get(model.id) {
                if at.elapsed() < std::time::Duration::from_millis(1500) {
                    return *value;
                }
            }
            let value = searsub_ai::sherpa::availability(model.id).ready;
            cache.insert(model.id, (std::time::Instant::now(), value));
            value
        }
    }
}

/// Forgets what [`ready`] remembered (after downloading or deleting a model).
pub fn forget_readiness() {
    *READINESS.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// Resolves the selection for a language (`""` = automatic) and an audio duration.
pub fn resolve(selection: &VoiceSelection, language: &str, audio_seconds: f64, ram_mb: u64) -> Resolved {
    let (chosen, mut note) = match selection.mode {
        VoiceMode::Supremo => (models_for(VoiceMode::Supremo)[0], String::new()),
        VoiceMode::Intermedio => match &selection.intermedio {
            IntermedioChoice::Auto => {
                let pick = pick_auto_with(language, audio_seconds, ram_mb, false, &|m| ready(m));
                (pick.model, pick.reason)
            }
            IntermedioChoice::Manual(id) => {
                (by_id(id).unwrap_or_else(|| models_for(VoiceMode::Intermedio)[0]), String::new())
            }
        },
        VoiceMode::Rapido => (
            by_id(&selection.rapido_model).unwrap_or_else(|| models_for(VoiceMode::Rapido)[0]),
            String::new(),
        ),
    };
    let run = if ready(chosen) {
        chosen
    } else {
        let fallback = catalog().iter().filter(|m| ready(m)).max_by_key(|m| m.quality).unwrap_or(chosen);
        if fallback.id != chosen.id {
            let text = if chosen.available {
                tf!("{chosen} no está instalado: se usa {fallback}.", chosen = chosen.localized_name(), fallback = fallback.localized_name())
            } else {
                tf!("{chosen} aún no tiene motor integrado: se usa {fallback}.", chosen = chosen.localized_name(), fallback = fallback.localized_name())
            };
            note = if note.is_empty() { text } else { format!("{note} {text}") };
        }
        fallback
    };
    Resolved { chosen, run, note }
}

/// Download key of a catalog model: `base`, `small`… for Whisper and the `id` for the sherpa-onnx ones;
/// `None` if it does not know how to download it.
pub fn download_key(model: &VoiceModel) -> Option<&'static str> {
    if matches!(model.runtime, Runtime::Sherpa(_)) {
        return model.download_url.map(|_| model.id);
    }
    let file = model.file_name?;
    ["tiny", "base", "small"].into_iter().find(|key| file == format!("ggml-{key}.bin"))
}

/// What the user did on the cards.
#[derive(Default)]
pub struct ModesOutcome {
    pub changed: bool,
    pub download: Option<&'static str>,
}

fn dots(quality: u8) -> String {
    (1..=5).map(|i| if i <= quality { '●' } else { '○' }).collect()
}

fn tagline(mode: VoiceMode) -> &'static str {
    match mode {
        VoiceMode::Supremo => t!("Máxima precisión. Más memoria y más lento."),
        VoiceMode::Intermedio => t!("Equilibrio entre precisión y velocidad."),
        VoiceMode::Rapido => t!("Borradores rápidos y equipos modestos."),
    }
}

fn mode_icon(mode: VoiceMode) -> &'static str {
    match mode {
        VoiceMode::Supremo => icon::SEAL_CHECK,
        VoiceMode::Intermedio => icon::SCALES,
        VoiceMode::Rapido => icon::LIGHTNING,
    }
}

/// Draws the three cards and the models of the chosen mode. `ram_mb` and `audio_seconds` only guide the recommendation.
pub fn modes_ui(
    ui: &mut egui::Ui,
    selection: &mut VoiceSelection,
    language: &str,
    audio_seconds: f64,
    ram_mb: u64,
    downloading: bool,
) -> ModesOutcome {
    let tokens = theme::current(ui.ctx());
    let mut outcome = ModesOutcome::default();
    let recommended = recommend_mode(ram_mb, audio_seconds);

    widgets::section_header(ui, t!("Modo de reconocimiento"));
    for mode in VoiceMode::TODOS {
        let selected = selection.mode == mode;
        let models = models_for(mode);
        let any_available = models.iter().any(|m| m.available);
        let frame = egui::Frame::new()
            .fill(if selected { tokens.accent_soft } else { tokens.surface_high })
            .stroke(egui::Stroke::new(if selected { 1.5_f32 } else { 1.0_f32 }, if selected { tokens.accent } else { tokens.border }))
            .corner_radius(tokens.radius)
            .inner_margin(egui::Margin::symmetric(10, 8));
        let response = frame
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(mode_icon(mode)).size(18.0).color(if selected { tokens.accent } else { tokens.text_weak }));
                    ui.label(RichText::new(mode.nombre()).strong().size(14.0).color(tokens.text));
                    if mode == recommended {
                        widgets::badge(ui, t!("Recomendado"), tokens.success);
                    }
                    if !any_available {
                        widgets::badge(ui, t!("Usa Whisper por ahora"), tokens.warning);
                    }
                });
                ui.label(RichText::new(tagline(mode)).size(12.0).color(tokens.text_weak));
            })
            .response
            .interact(egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, tf!("Modo {mode}", mode = mode.nombre())));
        if response.clicked() && !selected {
            selection.mode = mode;
            outcome.changed = true;
        }
        ui.add_space(4.0);
    }

    // Models of the chosen mode.
    let root = models_root();
    let model_row = |ui: &mut egui::Ui, model: &'static VoiceModel, picked: bool, outcome: &mut ModesOutcome| -> bool {
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            let label = format!("{}  {}", if picked { icon::RADIO_BUTTON } else { icon::CIRCLE }, model.localized_name());
            let text = RichText::new(label).color(if picked { tokens.text } else { tokens.text_weak });
            if ui.add(egui::Button::new(text).frame(false)).clicked() {
                clicked = true;
            }
            ui.label(RichText::new(dots(model.quality)).size(11.0).color(tokens.accent));
            if let Some(size) = model.size_bytes {
                ui.label(RichText::new(crate::model_download::human_bytes(size)).size(11.5).color(tokens.text_weak));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_space(22.0);
            match model.runtime {
                Runtime::Sherpa(_) => {
                    let installed = root.as_deref().map(|r| install_state(r, model).installed).unwrap_or(false);
                    if installed && ready(model) {
                        widgets::badge(ui, t!("Instalado"), tokens.success);
                    } else if installed {
                        widgets::badge(ui, t!("Faltan las librerías de sherpa-onnx"), tokens.warning);
                    } else if let Some(key) = download_key(model) {
                        if ui
                            .add_enabled(!downloading, egui::Button::new(format!("{}  {}", icon::DOWNLOAD_SIMPLE, t!("Descargar"))).small())
                            .clicked()
                        {
                            outcome.download = Some(key);
                        }
                    }
                }
                Runtime::Whisper => {
                    let installed = root.as_deref().map(|r| install_state(r, model).installed).unwrap_or(false);
                    if installed {
                        widgets::badge(ui, t!("Instalado"), tokens.success);
                    } else if let Some(key) = download_key(model) {
                        if ui
                            .add_enabled(!downloading, egui::Button::new(format!("{}  {}", icon::DOWNLOAD_SIMPLE, t!("Descargar"))).small())
                            .clicked()
                        {
                            outcome.download = Some(key);
                        }
                    }
                }
                Runtime::Planned(_) => widgets::badge(ui, t!("Aún sin motor"), tokens.warning),
            }
            if model.spanish == searsub_ai::models::voice_modes::Spanish::No {
                widgets::badge(ui, t!("Sin español"), tokens.error);
            }
        });
        clicked
    };

    widgets::section_header(ui, t!("Modelo"));
    widgets::card(ui, |ui| match selection.mode {
        VoiceMode::Supremo => {
            for model in models_for(VoiceMode::Supremo) {
                model_row(ui, model, true, &mut outcome);
            }
        }
        VoiceMode::Intermedio => {
            let auto = selection.intermedio == IntermedioChoice::Auto;
            ui.horizontal_wrapped(|ui| {
                let label = format!("{}  {}", if auto { icon::RADIO_BUTTON } else { icon::CIRCLE }, t!("Automático"));
                if ui.add(egui::Button::new(RichText::new(label).color(if auto { tokens.text } else { tokens.text_weak })).frame(false)).clicked() {
                    selection.intermedio = IntermedioChoice::Auto;
                    outcome.changed = true;
                }
                widgets::badge(ui, t!("Por defecto"), tokens.info);
            });
            ui.label(RichText::new(t!("La app escoge según el idioma y la duración del audio.")).size(12.0).color(tokens.text_weak));
            ui.add_space(4.0);
            for model in models_for(VoiceMode::Intermedio) {
                let picked = matches!(&selection.intermedio, IntermedioChoice::Manual(id) if id == model.id);
                if model_row(ui, model, picked, &mut outcome) {
                    selection.intermedio = IntermedioChoice::Manual(model.id.to_owned());
                    outcome.changed = true;
                }
            }
        }
        VoiceMode::Rapido => {
            for model in models_for(VoiceMode::Rapido) {
                let picked = selection.rapido_model == model.id;
                if model_row(ui, model, picked, &mut outcome) {
                    selection.rapido_model = model.id.to_owned();
                    outcome.changed = true;
                }
            }
        }
    });

    let resolved = resolve(selection, language, audio_seconds, ram_mb);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(t!("Se usará:")).color(tokens.text_weak));
        ui.label(RichText::new(resolved.run.localized_name()).strong().color(tokens.text));
    });
    if !resolved.note.is_empty() {
        ui.label(RichText::new(&resolved.note).size(12.0).color(tokens.text_weak));
    }
    outcome
}

