//! Application design system: tokens, typography and application to egui.
//!
//! A single source of truth for colors, radii, spacing and typography, so
//! that all panels and windows look consistent. Panels must not
//! use literal `Color32` values: they read the tokens with [`current`] (stored
//! in the egui context by [`apply`]). Text/background pairs meet WCAG AA
//! and the tests in this module check it.

use crate::settings::ThemeChoice;
use eframe::egui;
use egui::Color32;

/// Spacing scale (logical px).
pub mod space {
    pub const XS: f32 = 2.0;
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 8.0;
    pub const LG: f32 = 12.0;
    pub const XL: f32 = 16.0;
}

/// Theme tokens (named colors).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    /// `true` for dark themes.
    pub dark: bool,
    /// Base background of the window and of the recessed areas (fields, waveform).
    pub background: Color32,
    /// Surface of panels and windows.
    pub surface: Color32,
    /// Raised surface (cards, fields, alternating rows).
    pub surface_high: Color32,
    /// Surface under the pointer.
    pub surface_hover: Color32,
    /// Subtle border.
    pub border: Color32,
    /// Strong border (focus, active separators).
    pub border_strong: Color32,
    /// Main text.
    pub text: Color32,
    /// Secondary text.
    pub text_weak: Color32,
    /// Tertiary text (decorative only: does not meet AA).
    pub text_faint: Color32,
    /// Accent color (selection, focus, main actions).
    pub accent: Color32,
    /// Soft accent background (selected row, active chip).
    pub accent_soft: Color32,
    /// Text on the solid accent.
    pub on_accent: Color32,
    /// Information.
    pub info: Color32,
    /// Warning.
    pub warning: Color32,
    /// Error.
    pub error: Color32,
    /// Success.
    pub success: Color32,
    /// Background of the waveform and spectrum.
    pub wave_bg: Color32,
    /// Audio waveform.
    pub wave_fg: Color32,
    /// Waveform outside the selection.
    pub wave_dim: Color32,
    /// Region of the selected line over the waveform.
    pub wave_sel: Color32,
    /// Playback head.
    pub playhead: Color32,
    /// Markers (keyframes).
    pub marker: Color32,
    /// Corner radius of widgets.
    pub radius: u8,
    /// Corner radius of windows and cards.
    pub radius_lg: u8,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Dark theme tokens (default).
pub fn dark_tokens() -> Tokens {
    Tokens {
        dark: true,
        background: rgb(0x0e1014),
        surface: rgb(0x15181d),
        surface_high: rgb(0x1d2127),
        surface_hover: rgb(0x262b33),
        border: rgb(0x2a2f38),
        border_strong: rgb(0x626c7e),
        text: rgb(0xe9ecf1),
        text_weak: rgb(0x9aa3b2),
        text_faint: rgb(0x677080),
        accent: rgb(0x3ddc97),
        accent_soft: rgb(0x1b3a31),
        on_accent: rgb(0x06140d),
        info: rgb(0x6cb4ff),
        warning: rgb(0xf5c451),
        error: rgb(0xf47b73),
        success: rgb(0x58d98b),
        wave_bg: rgb(0x0b0e13),
        wave_fg: rgb(0x4ea1f5),
        wave_dim: rgb(0x2c4e75),
        wave_sel: Color32::from_rgba_unmultiplied(0x3d, 0xdc, 0x97, 0x2e),
        playhead: rgb(0xf5c451),
        marker: rgb(0xb18cff),
        radius: 6,
        radius_lg: 10,
    }
}

/// Light theme tokens.
pub fn light_tokens() -> Tokens {
    Tokens {
        dark: false,
        background: rgb(0xeceff3),
        surface: rgb(0xfafbfc),
        surface_high: rgb(0xffffff),
        surface_hover: rgb(0xdde3ec),
        border: rgb(0xb0b8c6),
        border_strong: rgb(0x7d8798),
        text: rgb(0x151a21),
        text_weak: rgb(0x4a5361),
        text_faint: rgb(0x6f7988),
        accent: rgb(0x0a7a54),
        accent_soft: rgb(0xb2e0cb),
        on_accent: rgb(0xffffff),
        info: rgb(0x1a5fb4),
        warning: rgb(0x8a5a00),
        error: rgb(0xb3261e),
        success: rgb(0x0b7a43),
        wave_bg: rgb(0xf1f4f8),
        wave_fg: rgb(0x3a7cc9),
        wave_dim: rgb(0xb4c7e2),
        wave_sel: Color32::from_rgba_unmultiplied(0x0a, 0x7a, 0x54, 0x30),
        playhead: rgb(0xb8470a),
        marker: rgb(0x6d3fc7),
        radius: 6,
        radius_lg: 10,
    }
}

/// High-contrast tokens (on top of the dark theme).
pub fn high_contrast_tokens() -> Tokens {
    Tokens {
        background: rgb(0x000000),
        surface: rgb(0x0a0a0a),
        surface_high: rgb(0x141414),
        surface_hover: rgb(0x262626),
        border: rgb(0x8c8c8c),
        border_strong: rgb(0xffffff),
        text: rgb(0xffffff),
        text_weak: rgb(0xf0f0f0),
        text_faint: rgb(0xb8b8b8),
        wave_fg: rgb(0x8fc4ff),
        wave_dim: rgb(0x5a86b8),
        info: rgb(0x9ccbff),
        warning: rgb(0xffd966),
        success: rgb(0x7cf0ae),
        accent: rgb(0x5cffb0),
        accent_soft: rgb(0x0b4a30),
        error: rgb(0xff8f87),
        ..dark_tokens()
    }
}

/// Resolves the effective theme (the system one if «follow the system» was requested).
pub fn resolve(choice: ThemeChoice, ctx: &egui::Context) -> ThemeChoice {
    match choice {
        ThemeChoice::System => match ctx.system_theme() {
            Some(egui::Theme::Dark) => ThemeChoice::Dark,
            Some(egui::Theme::Light) => ThemeChoice::Light,
            None => ThemeChoice::Dark,
        },
        other => other,
    }
}

/// Tokens of the effective theme.
pub fn tokens(choice: ThemeChoice, ctx: &egui::Context) -> Tokens {
    match resolve(choice, ctx) {
        ThemeChoice::Light => light_tokens(),
        _ => dark_tokens(),
    }
}

fn tokens_id() -> egui::Id {
    egui::Id::new("snapcue-theme-tokens")
}

/// Tokens currently applied (the ones left by [`apply`]); dark if there are none.
pub fn current(ctx: &egui::Context) -> Tokens {
    ctx.data(|data| data.get_temp::<Tokens>(tokens_id()))
        .unwrap_or_else(dark_tokens)
}

/// Look options applied together with the theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub choice: ThemeChoice,
    /// Scale of the whole interface (1.0 = 100 %).
    pub scale: f32,
    pub high_contrast: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            choice: ThemeChoice::Dark,
            scale: 1.0,
            high_contrast: false,
        }
    }
}

/// Applies the theme to the whole interface (only the choice; see [`apply_look`]).
pub fn apply(ctx: &egui::Context, choice: ThemeChoice) {
    apply_look(
        ctx,
        Look {
            choice,
            ..Look::default()
        },
    );
}

/// Applies theme, typography, spacing and scale.
pub fn apply_look(ctx: &egui::Context, look: Look) {
    let resolved = resolve(look.choice, ctx);
    let tokens = if look.high_contrast && resolved != ThemeChoice::Light {
        high_contrast_tokens()
    } else {
        tokens(look.choice, ctx)
    };
    ctx.data_mut(|data| data.insert_temp(tokens_id(), tokens));
    // Sets egui's theme to ours: with the "follow the system" preference (egui's default),
    // a Windows machine in light mode made egui switch to its light default colors on top of
    // our dark panels (dimmed text, white fields). The styles are also applied to both egui themes,
    // in case the system changes mode.
    ctx.set_theme(if tokens.dark {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    });
    let look_visuals = visuals(&tokens);
    ctx.set_visuals_of(egui::Theme::Dark, look_visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, look_visuals);
    ctx.all_styles_mut(|style| style_metrics(style, &tokens));
    let scale = look.scale.clamp(0.75, 2.0);
    if (ctx.zoom_factor() - scale).abs() > f32::EPSILON {
        ctx.set_zoom_factor(scale);
    }
}

fn visuals(t: &Tokens) -> egui::Visuals {
    let mut v = if t.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let radius = egui::CornerRadius::same(t.radius);
    v.dark_mode = t.dark;
    v.panel_fill = t.surface;
    v.window_fill = t.surface;
    // Text fields: white in light mode (on the grey background they looked disabled).
    v.extreme_bg_color = if t.dark { t.background } else { t.surface_high };
    v.faint_bg_color = t.surface_high;
    v.code_bg_color = t.surface_high;
    v.override_text_color = Some(t.text);
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.warning;
    v.error_fg_color = t.error;
    v.selection.bg_fill = t.accent_soft;
    v.selection.stroke = egui::Stroke::new(1.0_f32, t.accent);
    v.window_stroke = egui::Stroke::new(1.0_f32, t.border);
    v.window_corner_radius = egui::CornerRadius::same(t.radius_lg);
    v.menu_corner_radius = egui::CornerRadius::same(t.radius_lg - 2);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if t.dark { 150 } else { 50 }),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(if t.dark { 130 } else { 40 }),
    };
    v.resize_corner_size = 10.0;
    v.striped = false;
    v.indent_has_left_vline = false;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    // Disabled controls stay readable (by default they fade to 0.5).
    let high_contrast = t.border_strong == rgb(0xffffff);
    v.disabled_alpha = if high_contrast {
        0.85
    } else if t.dark {
        0.62
    } else {
        0.8
    };

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface;
    w.noninteractive.weak_bg_fill = t.surface;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, t.border);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, t.text);

    w.inactive.bg_fill = if t.dark { t.surface_high } else { rgb(0xd3d9e3) };
    w.inactive.weak_bg_fill = t.surface_high;
    w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, t.border);
    w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, t.text);

    w.hovered.bg_fill = t.surface_hover;
    w.hovered.weak_bg_fill = t.surface_hover;
    w.hovered.bg_stroke = egui::Stroke::new(1.0_f32, t.border_strong);
    w.hovered.fg_stroke = egui::Stroke::new(1.5_f32, t.text);

    w.active.bg_fill = t.accent_soft;
    w.active.weak_bg_fill = t.accent_soft;
    w.active.bg_stroke = egui::Stroke::new(1.0_f32, t.accent);
    w.active.fg_stroke = egui::Stroke::new(2.0_f32, t.text);

    w.open.bg_fill = t.surface_hover;
    w.open.weak_bg_fill = t.surface_hover;
    w.open.bg_stroke = egui::Stroke::new(1.0_f32, t.border_strong);
    w.open.fg_stroke = egui::Stroke::new(1.0_f32, t.text);

    if high_contrast {
        // High contrast: thicker control borders, in the strong color.
        for widget in [&mut w.noninteractive, &mut w.inactive, &mut w.open] {
            widget.bg_stroke = egui::Stroke::new(1.5_f32, t.border_strong);
        }
    }
    for widget in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        widget.corner_radius = radius;
        widget.expansion = 0.0;
    }
    v
}

fn style_metrics(style: &mut egui::Style, _t: &Tokens) {
    use egui::{FontFamily, FontId, TextStyle};
    style.spacing.item_spacing = egui::vec2(space::MD, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size = egui::vec2(36.0, 26.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.window_margin = egui::Margin::same(12);
    style.spacing.indent = 16.0;
    style.spacing.icon_width = 16.0;
    style.spacing.icon_spacing = 6.0;
    style.spacing.combo_width = 120.0;
    // Fixed bars: the user can see when there is more content than is visible.
    // The handle uses the text color with partial opacity: visible without being harsh in any theme.
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 9.0,
        floating_width: 7.0,
        floating_allocated_width: 9.0,
        foreground_color: true,
        dormant_background_opacity: 1.0,
        active_background_opacity: 1.0,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 0.32,
        active_handle_opacity: 0.5,
        interact_handle_opacity: 0.85,
        ..egui::style::ScrollStyle::solid()
    };
    style.spacing.tooltip_width = 420.0;
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(19.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(13.5, FontFamily::Monospace),
        ),
    ]
    .into();
    style.interaction.tooltip_delay = 0.35;
}

/// Color for the text of a status (`ok`/`warning`/`error`).
pub fn status_color(tokens: &Tokens, status: StatusTone) -> Color32 {
    match status {
        StatusTone::Info => tokens.text_weak,
        StatusTone::Success => tokens.success,
        StatusTone::Warning => tokens.warning,
        StatusTone::Error => tokens.error,
    }
}

/// Tone of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Info,
    Success,
    Warning,
    Error,
}

/// WCAG relative luminance of an opaque color.
pub fn luminance(color: Color32) -> f32 {
    fn channel(value: u8) -> f32 {
        let c = value as f32 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

/// WCAG contrast ratio between two opaque colors (1.0 to 21.0).
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> [(&'static str, Tokens); 3] {
        [
            ("oscuro", dark_tokens()),
            ("claro", light_tokens()),
            ("alto contraste", high_contrast_tokens()),
        ]
    }

    #[test]
    fn dark_and_light_tokens_are_distinct() {
        let dark = dark_tokens();
        let light = light_tokens();
        assert_ne!(dark.background, light.background);
        assert_ne!(dark.text, light.text);
        for (_, tokens) in all() {
            assert_ne!(tokens.text, tokens.background);
            assert_ne!(tokens.border, tokens.surface);
        }
    }

    #[test]
    fn text_pairs_meet_wcag_aa() {
        for (name, t) in all() {
            for (label, fg, bg) in [
                ("texto/fondo", t.text, t.background),
                ("texto/superficie", t.text, t.surface),
                ("texto/elevada", t.text, t.surface_high),
                ("texto/hover", t.text, t.surface_hover),
                ("secundario/superficie", t.text_weak, t.surface),
                ("secundario/elevada", t.text_weak, t.surface_high),
                ("acento/superficie", t.accent, t.surface),
                ("acento/elevada", t.accent, t.surface_high),
                ("texto/acento suave", t.text, t.accent_soft),
                ("sobre acento", t.on_accent, t.accent),
                ("info/superficie", t.info, t.surface),
                ("aviso/superficie", t.warning, t.surface),
                ("error/superficie", t.error, t.surface),
                ("éxito/superficie", t.success, t.surface),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{name}: {label} tiene contraste {ratio:.2} < 4.5"
                );
            }
        }
    }

    #[test]
    fn graphics_meet_wcag_non_text_contrast() {
        for (name, t) in all() {
            for (label, fg, bg) in [
                ("onda/fondo", t.wave_fg, t.wave_bg),
                ("cabezal/onda", t.playhead, t.wave_bg),
                ("marcador/onda", t.marker, t.wave_bg),
                ("borde marcado/superficie", t.border_strong, t.surface),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 3.0,
                    "{name}: {label} tiene contraste {ratio:.2} < 3.0"
                );
            }
        }
    }

    #[test]
    fn contrast_ratio_matches_wcag_extremes() {
        let ratio = contrast_ratio(Color32::BLACK, Color32::WHITE);
        assert!((ratio - 21.0).abs() < 0.01, "{ratio}");
        assert!((contrast_ratio(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn status_colors_follow_the_tone() {
        let tokens = dark_tokens();
        assert_eq!(status_color(&tokens, StatusTone::Error), tokens.error);
        assert_eq!(status_color(&tokens, StatusTone::Warning), tokens.warning);
        assert_eq!(status_color(&tokens, StatusTone::Success), tokens.success);
        assert_eq!(status_color(&tokens, StatusTone::Info), tokens.text_weak);
    }

    #[test]
    fn explicit_choice_wins_over_the_system() {
        let ctx = egui::Context::default();
        assert_eq!(resolve(ThemeChoice::Dark, &ctx), ThemeChoice::Dark);
        assert_eq!(resolve(ThemeChoice::Light, &ctx), ThemeChoice::Light);
        assert!(matches!(
            resolve(ThemeChoice::System, &ctx),
            ThemeChoice::Dark | ThemeChoice::Light
        ));
    }

    #[test]
    fn applied_tokens_are_readable_from_the_context() {
        let ctx = egui::Context::default();
        apply_look(
            &ctx,
            Look {
                choice: ThemeChoice::Light,
                scale: 1.25,
                high_contrast: false,
            },
        );
        assert_eq!(current(&ctx), light_tokens());
        // The zoom is applied at the start of the next frame.
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        assert!(
            (ctx.zoom_factor() - 1.25).abs() < 1e-4,
            "{}",
            ctx.zoom_factor()
        );
        apply(&ctx, ThemeChoice::Dark);
        assert_eq!(current(&ctx), dark_tokens());
    }
}
