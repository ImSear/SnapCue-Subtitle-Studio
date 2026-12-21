//! Non-blocking floating notices: confirmations, warnings and errors
//! that appear for a few seconds above the status bar and fade out.

use super::*;
use crate::widgets;
use egui_phosphor::regular as icon;
use std::time::Instant;

/// Visible notice.
pub(super) struct Toast {
    text: String,
    tone: StatusTone,
    created: Instant,
}

/// Time on screen according to the tone (errors last longer).
pub(super) fn lifetime(tone: StatusTone) -> Duration {
    match tone {
        StatusTone::Error => Duration::from_secs(8),
        StatusTone::Warning => Duration::from_secs(6),
        _ => Duration::from_secs(3),
    }
}

/// Opacity (0..=1) of a notice with `age` of life: it appears at once and
/// fades during the last half second.
pub(super) fn opacity(age: Duration, tone: StatusTone) -> f32 {
    let life = lifetime(tone).as_secs_f32();
    let left = life - age.as_secs_f32();
    (left / 0.5).clamp(0.0, 1.0)
}

/// Only what deserves attention is announced (information goes to the bar).
pub(super) fn is_toast_worthy(tone: StatusTone) -> bool {
    !matches!(tone, StatusTone::Info)
}

const MAX_TOASTS: usize = 3;

impl SnapCueApp {
    /// Creates a notice when the status message changes and draws the active ones.
    pub(super) fn toasts(&mut self, ctx: &egui::Context) {
        if self.core.status != self.toast_seen {
            self.toast_seen = self.core.status.clone();
            let tone = self.status_tone();
            if is_toast_worthy(tone) && !self.toast_seen.is_empty() {
                self.toast_list.push(Toast {
                    text: truncate(&self.toast_seen, 140),
                    tone,
                    created: Instant::now(),
                });
                if self.toast_list.len() > MAX_TOASTS {
                    self.toast_list.remove(0);
                }
            }
        }
        self.toast_list
            .retain(|toast| toast.created.elapsed() < lifetime(toast.tone));
        if self.toast_list.is_empty() {
            return;
        }
        super::repaint_in(ctx, Duration::from_millis(50));
        let tokens = theme::current(ctx);
        let mut dismiss: Option<usize> = None;
        // Top-down, anchored at the bottom. `bottom_up` made the area claim the
        // free space above the notices, so a click on the tools panel hit the toast.
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -42.0))
            .order(egui::Order::Tooltip)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                for (index, toast) in self.toast_list.iter().enumerate() {
                    let alpha = opacity(toast.created.elapsed(), toast.tone);
                    let (glyph, color) = match toast.tone {
                        StatusTone::Success => (icon::CHECK_CIRCLE, tokens.success),
                        StatusTone::Warning => (icon::WARNING, tokens.warning),
                        StatusTone::Error => (icon::WARNING_OCTAGON, tokens.error),
                        StatusTone::Info => (icon::INFO, tokens.info),
                    };
                    let fade = |c: egui::Color32| c.gamma_multiply(alpha);
                    let response = egui::Frame::new()
                        .fill(fade(tokens.surface))
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            fade(widgets::blend(color, tokens.surface, 0.6)),
                        ))
                        .corner_radius(tokens.radius_lg)
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 4],
                            blur: 14,
                            spread: 0,
                            color: egui::Color32::from_black_alpha((90.0 * alpha) as u8),
                        })
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(glyph).size(18.0).color(fade(color)),
                                );
                                ui.label(
                                    egui::RichText::new(&toast.text).color(fade(tokens.text)),
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        dismiss = Some(index);
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(index) = dismiss {
            if index < self.toast_list.len() {
                self.toast_list.remove(index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_notable_tones_become_toasts() {
        assert!(!is_toast_worthy(StatusTone::Info));
        assert!(is_toast_worthy(StatusTone::Success));
        assert!(is_toast_worthy(StatusTone::Warning));
        assert!(is_toast_worthy(StatusTone::Error));
    }

    #[test]
    fn errors_last_longer_than_confirmations() {
        assert!(lifetime(StatusTone::Error) > lifetime(StatusTone::Warning));
        assert!(lifetime(StatusTone::Warning) > lifetime(StatusTone::Success));
    }

    #[test]
    fn opacity_is_full_then_fades_at_the_end() {
        let tone = StatusTone::Success;
        assert_eq!(opacity(Duration::from_millis(100), tone), 1.0);
        let almost = lifetime(tone) - Duration::from_millis(250);
        let value = opacity(almost, tone);
        assert!(value > 0.4 && value < 0.6, "{value}");
        assert_eq!(opacity(lifetime(tone), tone), 0.0);
        assert_eq!(opacity(lifetime(tone) + Duration::from_secs(5), tone), 0.0);
    }
}
