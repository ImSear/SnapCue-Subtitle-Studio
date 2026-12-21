//! Transport bar: playback, position, loop, zoom of the
//! timeline, volume and audio track.

use super::*;
use crate::widgets;
use crate::{t, tf};
use egui_phosphor::regular as icon;

impl SnapCueApp {
    pub(super) fn transport(&mut self, ctx: &egui::Context) {
        let tokens = theme::current(ctx);
        let video_info = self.core.video.as_ref().map(|v| {
            (
                v.duration(),
                v.position(),
                v.is_playing(),
                v.has_audio(),
                v.active_audio_track(),
                v.info().audio_tracks.clone(),
                v.info().frames,
            )
        });
        let frame_index = self
            .core
            .video
            .as_ref()
            .map(|v| v.frame_number_at(v.position()))
            .unwrap_or(0);
        let volume = self.core.volume;
        let large_step = self.settings.settings().large_step_frames as i64;
        let can_audition = self.waveform_selection.is_some() || self.core.selection.active.is_some();
        let mut loop_selection = self.loop_selection;
        let mut command: Option<Transport> = None;
        let mut switch_track: Option<i32> = None;
        let mut reconnect_audio = false;
        let mut zoom_request: Option<f32> = None;
        let zoom = self.tl_zoom;
        egui::TopBottomPanel::bottom("transport")
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let Some((duration, position, playing, has_audio, active_track, tracks, frames)) =
                        video_info
                    else {
                        ui.label(
                            egui::RichText::new(tf!(
                                "{icon}  Abre un vídeo para reproducir (Archivo → Abrir vídeo, o arrástralo aquí)",
                                icon = icon::INFO
                            ))
                            .color(tokens.text_weak),
                        );
                        return;
                    };
                    let has = |c: Command| self.shortcuts.label(c);
                    // A narrow window keeps the essentials (start, frame steps, play, end, times, volume) and drops
                    // what has another way in (large steps: keys; timeline zoom: the timeline's own bar).
                    let compact = ui.available_width() < 760.0;
                    let large_back = self.shortcuts.chord_list(Command::VideoFramePrevLarge);
                    let large_forward = self.shortcuts.chord_list(Command::VideoFrameNextLarge);
                    if widgets::icon_button(ui, icon::SKIP_BACK, t!("Ir al inicio"), Some(&has(Command::VideoJumpStart)), true).clicked() {
                        command = Some(Transport::Seek(Time(0)));
                    }
                    if !compact && widgets::icon_button(ui, icon::CARET_DOUBLE_LEFT, &tf!("Retroceso grande ({large_step} fotogramas)", large_step = large_step), Some(&large_back), true).clicked() {
                        command = Some(Transport::Step(-large_step));
                    }
                    if widgets::icon_button(ui, icon::CARET_LEFT, t!("Fotograma anterior"), Some(&has(Command::VideoFramePrev)), true).clicked() {
                        command = Some(Transport::Step(-1));
                    }
                    let (play_icon, play_tip) = if playing {
                        (icon::PAUSE, t!("Pausar"))
                    } else {
                        (icon::PLAY, t!("Reproducir"))
                    };
                    {
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(38.0, 30.0), egui::Sense::click());
                        let fill = if response.hovered() { tokens.accent } else { widgets::blend(tokens.accent, tokens.surface, 0.9) };
                        ui.painter().rect_filled(rect, egui::CornerRadius::same(15), fill);
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            play_icon,
                            egui::FontId::proportional(18.0),
                            tokens.on_accent,
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, play_tip)
                        });
                        if response
                            .on_hover_text(widgets::hover_with_shortcut(play_tip, Some(&self.shortcuts.label(Command::VideoPlay))))
                            .clicked()
                        {
                            command = Some(Transport::Toggle);
                        }
                    }
                    if widgets::icon_button(ui, icon::CARET_RIGHT, t!("Fotograma siguiente"), Some(&has(Command::VideoFrameNext)), true).clicked() {
                        command = Some(Transport::Step(1));
                    }
                    if !compact && widgets::icon_button(ui, icon::CARET_DOUBLE_RIGHT, &tf!("Avance grande ({large_step} fotogramas)", large_step = large_step), Some(&large_forward), true).clicked() {
                        command = Some(Transport::Step(large_step));
                    }
                    if widgets::icon_button(ui, icon::SKIP_FORWARD, t!("Ir al final"), Some(&has(Command::VideoJumpEnd)), true).clicked() {
                        command = Some(Transport::Seek(duration));
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(position.ass())
                            .monospace()
                            .size(15.0)
                            .color(tokens.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("/ {}", duration.ass()))
                            .monospace()
                            .size(13.0)
                            .color(tokens.text_weak),
                    );
                    // On narrow windows the secondary controls are hidden so they do not overlap.
                    let room = ui.available_width();
                    let narrow = room < 1000.0;
                    // Below this the selection buttons and the timeline zoom leave the bar.
                    let tight = room < 430.0;
                    // Below this only the mute button stays of the volume.
                    let tiny = room < 250.0;
                    if !narrow {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(format!("f {} / {}", frame_index + 1, frames))
                                .size(12.0)
                                .color(tokens.text_weak),
                        );
                    }
                    if !tight {
                        ui.add_space(8.0);
                        ui.separator();
                        if widgets::icon_button(ui, icon::PLAY_CIRCLE, t!("Reproducir la selección"), Some(&has(Command::AudioPlaySelection)), can_audition).clicked() {
                            command = Some(Transport::PlaySelection);
                        }
                        if widgets::icon_toggle(ui, icon::REPEAT, t!("Repetir la selección en bucle"), None, loop_selection).clicked() {
                            loop_selection = !loop_selection;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        // Right margin: the volume handle at 100 % must not touch the window edge.
                        ui.add_space(10.0);
                        if !tracks.is_empty()
                            && !narrow
                            && widgets::icon_button(ui, icon::ARROWS_CLOCKWISE, t!("Reconectar el dispositivo de audio predeterminado"), None, true).clicked()
                        {
                            reconnect_audio = true;
                        }
                        if tracks.len() > 1 && !narrow {
                            let selected_label = active_track
                                .and_then(|idx| tracks.iter().find(|t| t.index == idx))
                                .map(|t| format!("#{} {}", t.index, t.label))
                                .unwrap_or_else(|| t!("Pista").to_owned());
                            egui::ComboBox::from_id_salt("combo_pista_audio")
                                .width(120.0)
                                .selected_text(selected_label)
                                .show_ui(ui, |ui| {
                                    for track in &tracks {
                                        let label = format!("#{} {}", track.index, track.label);
                                        if ui
                                            .selectable_label(active_track == Some(track.index), label)
                                            .clicked()
                                            && active_track != Some(track.index)
                                        {
                                            switch_track = Some(track.index);
                                        }
                                    }
                                });
                        }
                        if has_audio {
                            let mut volume_value = volume;
                            // Small handle: the default circle is out of proportion on a 4 px bar.
                            ui.spacing_mut().slider_rail_height = 4.0;
                            ui.spacing_mut().interact_size.y = 16.0;
                            if !tiny
                                && ui
                                .add_sized(
                                    [if tight { 64.0 } else { 96.0 }, 14.0],
                                    egui::Slider::new(&mut volume_value, 0.0..=1.0).show_value(false),
                                )
                                .on_hover_text(tf!("Volumen: {volume:.0} %", volume = volume * 100.0))
                                .changed()
                            {
                                command = Some(Transport::Volume(volume_value));
                            }
                            let speaker = if volume <= 0.001 { icon::SPEAKER_X } else if volume < 0.5 { icon::SPEAKER_LOW } else { icon::SPEAKER_HIGH };
                            if widgets::icon_button(ui, speaker, t!("Silenciar / restaurar"), Some(&has(Command::AudioMute)), true).clicked() {
                                command = Some(Transport::Volume(if volume > 0.0 { 0.0 } else { 1.0 }));
                            }
                            ui.add_space(8.0);
                            ui.separator();
                        }
                        if tight {
                            return;
                        }
                        ui.add_space(4.0);
                        if widgets::icon_button(ui, icon::MAGNIFYING_GLASS_PLUS, t!("Ampliar la línea de tiempo (Ctrl + rueda)"), None, zoom < 199.0).clicked() {
                            zoom_request = Some(zoom * 1.5);
                        }
                        ui.label(
                            egui::RichText::new(format!("{:.0}×", zoom))
                                .size(12.0)
                                .monospace()
                                .color(tokens.text_weak),
                        );
                        if widgets::icon_button(ui, icon::MAGNIFYING_GLASS_MINUS, t!("Reducir la línea de tiempo"), None, zoom > 1.001).clicked() {
                            zoom_request = Some(zoom / 1.5);
                        }
                        if !narrow
                            && widgets::icon_button(ui, icon::ARROWS_OUT_LINE_HORIZONTAL, t!("Ver toda la duración"), None, zoom > 1.001).clicked()
                        {
                            zoom_request = Some(1.0);
                        }
                    });
                });
            });
        self.loop_selection = loop_selection;
        if let Some(command) = command {
            self.apply_transport(command);
        }
        if let Some(zoom) = zoom_request {
            let duration_s = self
                .core
                .video
                .as_ref()
                .map(|v| v.duration().0 as f64 / 1e6)
                .unwrap_or(1.0)
                .max(0.001);
            // Centers the zoom on the playhead.
            let position_s = self
                .core
                .video
                .as_ref()
                .map(|v| v.position().0 as f64 / 1e6)
                .unwrap_or(0.0);
            let len = duration_s / self.tl_zoom as f64;
            let fraction = ((position_s - self.tl_start) / len).clamp(0.0, 1.0) as f32;
            self.set_timeline_zoom(zoom, fraction, duration_s);
        }
        if let Some(track) = switch_track {
            if let Err(e) = self.core.begin_select_audio_track(track) {
                self.core.error = Some(tf!("Cambio de pista de audio:\n{e}", e = e));
            }
        }
        if reconnect_audio {
            if let Err(e) = self.core.reopen_audio_device() {
                self.core.error = Some(tf!("Reconectar audio:\n{e}", e = e));
            }
        }
    }
}
