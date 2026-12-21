//! Keeping the work safe: autosave settings applied to the core, the session file (which tabs are open, to reopen them
//! after a crash or always) and the memory guard (when the system runs out of memory, free what can be rebuilt and write
//! every draft before Windows closes the application).

use super::*;
use crate::session_file::SessionFile;
use crate::settings::ReopenSession;
use crate::widgets;
use crate::{t, tf};

/// Seconds between two checks of the free memory.
const MEMORY_CHECK_S: f64 = 2.0;
/// Seconds between two looks at whether the open tabs changed.
const SESSION_CHECK_S: f64 = 3.0;

/// State of the session file and of the memory guard.
#[derive(Default)]
pub(super) struct SessionGuard {
    /// `session.json` (`None` when the settings are not on disk, as in tests).
    pub path: Option<PathBuf>,
    /// Tabs last written to the session file.
    written: Option<Vec<crate::core::SessionTab>>,
    checked_at: f64,
    memory_checked_at: f64,
    /// Memory is low: the guard already acted and waits until there is room again.
    pub memory_low: bool,
}

impl SnapCueApp {
    /// Applies the autosave and memory settings to the core (cheap: only when something changed).
    pub(super) fn apply_runtime_settings(&mut self) {
        let settings = self.settings.settings();
        let app_dir = self.settings.folder().map(|folder| folder.join("autosave"));
        let config = settings.autosave_config(app_dir);
        if self.core.autosave != config {
            self.core.autosave = config;
        }
        let parked = if self.session.memory_low { 0 } else { settings.parked_videos as usize };
        self.core.set_max_parked_videos(parked);
        // Closing an inactive tab or lowering the budget need not change the active video.
        // Drop its retained picture here too, without doing path lookups on ordinary redraws.
        if self.stashed_pictures.len() > self.core.parked_video_count() {
            self.stashed_pictures.retain(|(path, _)| self.core.is_video_parked(path));
        }
    }

    /// At start: reopens the tabs of the previous session when the settings ask for it and no file was given on the
    /// command line. Then marks the new session as running.
    pub(super) fn restore_previous_session(&mut self, files_given: bool) {
        let Some(path) = self.session.path.clone() else {
            return;
        };
        let previous = SessionFile::load(&path);
        let policy = self.settings.settings().reopen_session;
        let reopen = match (&previous, policy) {
            (None, _) | (_, ReopenSession::Never) => false,
            (Some(_), ReopenSession::Always) => true,
            (Some(session), ReopenSession::AfterCrash) => !session.clean_exit,
        };
        if reopen && !files_given {
            if let Some(session) = previous.filter(|session| !session.tabs.is_empty()) {
                let problems = self.core.restore_session(&session.tabs);
                let reopened = session.tabs.len() - problems.len().min(session.tabs.len());
                if problems.is_empty() {
                    self.core.say(StatusKind::Info, tf!("Sesión anterior reabierta: {count} pestaña(s)", count = reopened));
                } else {
                    self.core.say(
                        StatusKind::Warning,
                        tf!("Sesión anterior reabierta: {count} pestaña(s); no se pudo: {problems}", count = reopened, problems = problems.join("; ")),
                    );
                }
            }
        }
        self.write_session(false);
    }

    /// Writes the open tabs to the session file (`clean_exit` only when the application is closing normally).
    pub(super) fn write_session(&mut self, clean_exit: bool) {
        let Some(path) = self.session.path.clone() else {
            return;
        };
        let tabs = self.core.session_tabs();
        let file = SessionFile { clean_exit, tabs: tabs.clone() };
        if file.save(&path).is_ok() {
            self.session.written = Some(tabs);
        }
    }

    /// Every few seconds: the session file follows the open tabs, and the memory guard checks the free memory.
    pub(super) fn guard_tick(&mut self, now: f64) {
        self.apply_runtime_settings();
        if self.session.path.is_some() && now - self.session.checked_at >= SESSION_CHECK_S {
            self.session.checked_at = now;
            let tabs = self.core.session_tabs();
            if self.session.written.as_ref() != Some(&tabs) {
                self.write_session(false);
            }
        }
        if now - self.session.memory_checked_at >= MEMORY_CHECK_S {
            self.session.memory_checked_at = now;
            if let Some(free) = snapcue_platform::sysmem::available_mb() {
                self.memory_guard_check(free);
                let settings = self.settings.settings();
                if settings.memory_guard {
                    let retained = self.stashed_pictures.iter().map(|(_, picture)| {
                        let f = &picture.yuv;
                        let surface = if f.gpu.is_some() {
                            let samples = f.width as usize * f.height as usize * 3 / 2;
                            if matches!(f.format, crate::gpu_video::YuvFormat::P010) { samples * 2 } else { samples }
                        } else {
                            f.y.len() + f.uv.len()
                        };
                        surface + picture.overlay_image.as_ref().map_or(0, |image| image.rgba.len())
                    }).sum();
                    self.core.balance_retained_media(free, settings.memory_guard_mb as u64, self.temporal.busy(), retained);
                } else if let Some(video) = &self.core.video {
                    video.reset_memory_budget();
                }
            }
        }
    }

    /// Acts once when free memory drops below the limit, and rearms when there is room again.
    pub(super) fn memory_guard_check(&mut self, free_mb: u64) {
        let settings = self.settings.settings();
        if !settings.memory_guard {
            self.session.memory_low = false;
            return;
        }
        let limit = settings.memory_guard_mb as u64;
        if self.session.memory_low {
            if free_mb > limit * 3 / 2 {
                self.session.memory_low = false;
                self.apply_runtime_settings();
            }
            return;
        }
        if free_mb >= limit {
            return;
        }
        self.session.memory_low = true;
        let videos = self.core.free_memory();
        self.stashed_pictures.clear();
        self.apply_runtime_settings();
        let drafts = self.core.write_all_drafts();
        self.write_session(false);
        self.core.say(
            StatusKind::Warning,
            tf!(
                "Memoria baja ({free} MB libres): se cerraron {videos} vídeo(s) de otras pestañas y se guardaron {drafts} borrador(es). Guarda tu trabajo.",
                free = free_mb,
                videos = videos,
                drafts = drafts
            ),
        );
    }

    /// When the application closes normally the user already saved or chose to discard each change: the session keeps
    /// only the files (no drafts), and the drafts of documents that never had a file are removed.
    pub(super) fn close_session(&mut self) {
        let Some(path) = self.session.path.clone() else {
            return;
        };
        let tabs: Vec<_> = self
            .core
            .session_tabs()
            .into_iter()
            .filter(|tab| tab.path.is_some())
            .map(|tab| crate::core::SessionTab { draft: None, ..tab })
            .collect();
        self.core.discard_untitled_drafts();
        let _ = SessionFile { clean_exit: true, tabs }.save(&path);
    }
}

impl SnapCueApp {
    /// «Autosave and recovery» in Preferences: drafts (on/off, interval, folder), reopening the session and the memory
    /// guard.
    pub(super) fn preferences_safety(&mut self, ui: &mut egui::Ui) {
        use crate::settings::AutosaveLocation;
        let tokens = theme::current(ui.ctx());
        let app_dir = self.settings.folder().map(|folder| folder.join("autosave"));
        let mut pick_folder = false;
        {
            let settings = self.settings.settings_mut();
            ui.checkbox(&mut settings.autosave_enabled, t!("Autoguardar los cambios sin guardar"))
                .on_hover_text(t!("Escribe un borrador aparte; tu archivo solo cambia al pulsar «Guardar»"));
            ui.add_enabled_ui(settings.autosave_enabled, |ui| {
                widgets::form_row(ui, t!("Cada"), |ui| {
                    ui.add(egui::DragValue::new(&mut settings.autosave_interval_s).range(5..=3600).suffix(" s"))
                        .on_hover_text(t!("Tiempo mínimo entre dos borradores del mismo documento"));
                });
                widgets::form_row(ui, t!("Guardar los borradores en"), |ui| {
                    ui.vertical(|ui| {
                        ui.radio_value(&mut settings.autosave_location, AutosaveLocation::AppFolder, t!("La carpeta de SnapCue"))
                            .on_hover_text(t!("También guarda los documentos que aún no tienen archivo"));
                        ui.radio_value(&mut settings.autosave_location, AutosaveLocation::NextToFile, t!("Junto a cada archivo (.autosave)"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut settings.autosave_location, AutosaveLocation::Folder, t!("Otra carpeta"));
                            if ui.button(t!("Elegir…")).clicked() {
                                pick_folder = true;
                            }
                        });
                    });
                });
                let shown = match settings.autosave_location {
                    AutosaveLocation::AppFolder => app_dir.clone(),
                    AutosaveLocation::NextToFile => None,
                    AutosaveLocation::Folder => settings.autosave_folder.clone().or_else(|| app_dir.clone()),
                };
                if let Some(folder) = shown {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(folder.display().to_string()).size(11.5).color(tokens.text_weak));
                        if ui.small_button(t!("Abrir")).clicked() {
                            let _ = std::fs::create_dir_all(&folder);
                            let _ = std::process::Command::new("explorer").arg(&folder).spawn();
                        }
                    });
                }
            });
            ui.add_space(theme::space::SM);
            widgets::form_row(ui, t!("Reabrir las pestañas al iniciar"), |ui| {
                egui::ComboBox::from_id_salt("reopen_session")
                    .selected_text(reopen_label(settings.reopen_session))
                    .show_ui(ui, |ui| {
                        for policy in [ReopenSession::AfterCrash, ReopenSession::Always, ReopenSession::Never] {
                            ui.selectable_value(&mut settings.reopen_session, policy, reopen_label(policy));
                        }
                    });
            });
            ui.add_space(theme::space::SM);
            ui.checkbox(&mut settings.memory_guard, t!("Protección de memoria"))
                .on_hover_text(t!("Si el sistema se queda sin memoria, libera los vídeos de otras pestañas y guarda todos los borradores antes de que Windows cierre la aplicación"));
            ui.add_enabled_ui(settings.memory_guard, |ui| {
                widgets::form_row(ui, t!("Actuar con menos de"), |ui| {
                    ui.add(egui::DragValue::new(&mut settings.memory_guard_mb).range(256..=16_384).speed(32.0).suffix(t!(" MB libres")));
                });
            });
            widgets::form_row(ui, t!("Vídeos de otras pestañas abiertos"), |ui| {
                ui.add(egui::DragValue::new(&mut settings.parked_videos).range(0..=2))
                    .on_hover_text(t!("Mantenerlos abiertos hace el cambio de pestaña instantáneo; 0 usa menos memoria"));
            });
        }
        ui.collapsing(t!("Memoria de audio y vídeo por archivo"), |ui| {
            ui.label(t!("Estimación de cachés y audio. Los archivos mapeados y las texturas compartidas no equivalen a RAM privada."));
            for (path, mut m) in self.core.media_usage() {
                if let Some((_, picture)) = self.stashed_pictures.iter().find(|(p, _)| p == path) {
                    let frame = &picture.yuv;
                    if frame.gpu.is_some() {
                        let bytes = if matches!(frame.format, crate::gpu_video::YuvFormat::P010) { 3 } else { 1 };
                        m.textures += frame.width as usize * frame.height as usize * (bytes + 1) * 3 / 4;
                    } else {
                        m.host += frame.y.len() + frame.uv.len();
                    }
                }
                ui.strong(path.file_name().unwrap_or_default().to_string_lossy().as_ref());
                let mb = |n:usize| format!("{:.1}",n as f64/1048576.);
                ui.label(tf!("RAM {ram} MiB · Mapeado {map} MiB · Texturas {gpu} MiB",ram=mb(m.host),map=mb(m.mapped),gpu=mb(m.textures)));
            }
        });
        if pick_folder {
            if let Some(folder) = rfd::FileDialog::new().set_title(t!("Carpeta para los borradores")).pick_folder() {
                let settings = self.settings.settings_mut();
                settings.autosave_folder = Some(folder);
                settings.autosave_location = AutosaveLocation::Folder;
            }
        }
    }
}

/// Label of each reopen policy in Preferences.
pub(super) fn reopen_label(policy: ReopenSession) -> &'static str {
    match policy {
        ReopenSession::Never => t!("Nunca"),
        ReopenSession::AfterCrash => t!("Solo si se cerró de forma inesperada"),
        ReopenSession::Always => t!("Siempre"),
    }
}
