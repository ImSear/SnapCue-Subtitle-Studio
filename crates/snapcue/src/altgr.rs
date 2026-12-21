//! Right Alt on a Latin layout is AltGr. On layout 0000040A, that key alone
//! makes `GetAsyncKeyState(VK_LCONTROL)` report down as well, and winit then
//! clears both Ctrl and Alt on the key event. A shortcut bound to Alt would
//! never see it. Tests set the fake key state instead of calling
//! `GetAsyncKeyState`.

use eframe::egui;

/// Virtual key: right Alt.
#[allow(dead_code)]
const VK_RMENU: i32 = 0xA5;
/// Virtual key: left Ctrl.
#[allow(dead_code)]
const VK_LCONTROL: i32 = 0xA2;

#[cfg(test)]
thread_local! {
    pub static FAKE_RIGHT_ALT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub static FAKE_LEFT_CTRL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Modifiers as the window reported them, before AltGr is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModSet {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Right Alt is down.
pub fn right_alt_down() -> bool {
    #[cfg(test)]
    {
        return FAKE_RIGHT_ALT.with(|down| down.get());
    }
    #[cfg(not(test))]
    {
        os_key_down(VK_RMENU)
    }
}

/// Left Ctrl is down. AltGr sets this too, so it does not identify a real Ctrl.
pub fn left_ctrl_down() -> bool {
    #[cfg(test)]
    {
        return FAKE_LEFT_CTRL.with(|down| down.get());
    }
    #[cfg(not(test))]
    {
        os_key_down(VK_LCONTROL)
    }
}

/// AltGr: the right Alt key is down.
///
/// `left_ctrl` is accepted so callers can pass the state they observed. It is
/// not a filter: Windows raises `VK_LCONTROL` for the right Alt by itself, so
/// a real left Ctrl held with the right Alt looks the same. A Ctrl+Alt chord
/// still matches when the right Alt is up (left Ctrl together with left Alt).
pub fn is_altgr(right_alt: bool, _left_ctrl: bool) -> bool {
    right_alt
}

/// Modifiers a chord is compared against.
///
/// `None` means the chord must not match: a Ctrl chord does not fire on AltGr.
/// A chord without Ctrl sees the right Alt as Alt, even when the event arrived
/// with neither Ctrl nor Alt (winit clears both) or with the synthetic Ctrl.
/// Left Ctrl together with left Alt (right Alt up) is left unchanged.
pub fn match_modifiers(chord_ctrl: bool, reported: ModSet, right_alt: bool, left_ctrl: bool) -> Option<ModSet> {
    if is_altgr(right_alt, left_ctrl) {
        if chord_ctrl {
            return None;
        }
        return Some(ModSet {
            ctrl: false,
            shift: reported.shift,
            alt: true,
        });
    }
    Some(reported)
}

/// Rewrites key events produced while the right Alt is down so they carry Alt.
///
/// winit removes Ctrl and Alt on an AltGr layout. A delivery that still has
/// the synthetic Ctrl is the same chord. Shift is left as it arrived.
pub fn show_as_alt(input: &mut egui::InputState) {
    for event in &mut input.events {
        if let egui::Event::Key { modifiers, .. } = event {
            modifiers.ctrl = false;
            modifiers.command = false;
            modifiers.alt = true;
        }
    }
}

#[cfg(all(windows, not(test)))]
fn os_key_down(vk: i32) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    // SAFETY: read-only system function, without pointers.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

#[cfg(all(not(windows), not(test)))]
fn os_key_down(_vk: i32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn altgr_matches_alt_and_a_real_ctrl_alt_chord_stays() {
        let alt_only = ModSet { ctrl: false, shift: false, alt: true };
        let altgr = ModSet { ctrl: true, shift: false, alt: true };
        let stripped = ModSet { ctrl: false, shift: false, alt: false };
        let ctrl_alt = ModSet { ctrl: true, shift: false, alt: true };
        // Left Alt: right Alt is up, the event has Alt only.
        assert_eq!(match_modifiers(false, alt_only, false, false), Some(alt_only));
        // Right Alt, with the synthetic left Ctrl Windows reports. An Alt chord sees Alt.
        assert_eq!(
            match_modifiers(false, altgr, true, true),
            Some(ModSet { ctrl: false, shift: false, alt: true })
        );
        // winit clears both modifiers. The chord is still Alt.
        assert_eq!(
            match_modifiers(false, stripped, true, true),
            Some(ModSet { ctrl: false, shift: false, alt: true })
        );
        // The same press must not run a Ctrl chord.
        assert_eq!(match_modifiers(true, altgr, true, true), None);
        assert_eq!(match_modifiers(true, stripped, true, true), None);
        // Left Ctrl + left Alt: right Alt is up, so the Ctrl stays.
        assert_eq!(match_modifiers(true, ctrl_alt, false, true), Some(ctrl_alt));
        assert!(is_altgr(true, true));
        assert!(is_altgr(true, false));
        assert!(!is_altgr(false, true));
    }
}
