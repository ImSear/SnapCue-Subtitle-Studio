//! Numeric keypad: egui delivers the keypad's `1` the same way as the `1` of the number row. To be able to
//! bind them separately, the physical state of the key in Windows (`GetAsyncKeyState`) is queried at the
//! moment of the key press. On other systems they are not told apart (always «number row»).

use eframe::egui;

/// egui has no key for the keypad's `*` (the window layer only sends the typed character), so it is bound under this
/// stand-in key, which no keyboard produces: [`synthesize_multiply`] turns the real key press into an event for it.
pub const MULTIPLY: egui::Key = egui::Key::F35;

#[cfg(not(test))]
static MULTIPLY_WAS_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Adds a key event for the keypad's `*` when it was pressed this frame: the typed `*` that arrives together with
/// the physical key (Windows), or, with Ctrl or Alt held (no text is sent then), the key going down.
pub fn synthesize_multiply(input: &mut egui::InputState) {
    let down = numpad_pressed(MULTIPLY);
    #[cfg(not(test))]
    let was_down = MULTIPLY_WAS_DOWN.swap(down, std::sync::atomic::Ordering::Relaxed);
    if !down {
        return;
    }
    let typed = input.events.iter().any(|event| matches!(event, egui::Event::Text(text) if text == "*"));
    let chorded = input.modifiers.ctrl || input.modifiers.alt || input.modifiers.command;
    let already = input.events.iter().any(|event| matches!(event, egui::Event::Key { key, .. } if *key == MULTIPLY));
    if !already && (typed || (chorded && !was_down)) {
        input.events.push(egui::Event::Key {
            key: MULTIPLY,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: input.modifiers,
        });
    }
}

/// `true` if `key` can come from the numeric keypad (digits, `+`, `-`, `/`, `*` and the decimal point).
pub fn numpad_capable(key: egui::Key) -> bool {
    virtual_key(key).is_some()
}

/// Windows virtual key code of the numeric-keypad equivalent of `key`.
fn virtual_key(key: egui::Key) -> Option<i32> {
    use egui::Key::*;
    Some(match key {
        Num0 => 0x60,
        Num1 => 0x61,
        Num2 => 0x62,
        Num3 => 0x63,
        Num4 => 0x64,
        Num5 => 0x65,
        Num6 => 0x66,
        Num7 => 0x67,
        Num8 => 0x68,
        Num9 => 0x69,
        Plus => 0x6B,
        Minus => 0x6D,
        Period => 0x6E,
        Slash => 0x6F,
        F35 => 0x6A,
        _ => return None,
    })
}

/// `true` if the keypad key equivalent to `key` is pressed right now.
pub fn numpad_pressed(key: egui::Key) -> bool {
    #[cfg(not(test))]
    {
        let Some(vk) = virtual_key(key) else { return false };
        os_key_down(vk)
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

