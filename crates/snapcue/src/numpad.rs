//! Numeric keypad: egui delivers the keypad's `1` the same way as the `1` of the number row. To be able to
//! bind them separately, the physical state of the key in Windows (`GetAsyncKeyState`) is queried at the
//! moment of the key press. On other systems they are not told apart (always «number row»).

use eframe::egui;

/// Windows can deliver the composed character as a standalone WM_CHAR on Alt release,
/// which winit does not always associate with a key. Keep the digits for that case.
#[derive(Default)]
pub struct AltCode {
    owner: Option<egui::Id>,
    value: u8,
    leading_zero: bool,
}

impl AltCode {
    pub fn process(&mut self, ctx: &egui::Context) {
        if self.owner.is_none() && !ctx.input(|input| input.events.iter().any(|event| {
            matches!(event, egui::Event::Key { modifiers, pressed: true, .. } if modifiers.alt)
        })) {
            return;
        }
        let focus = ctx.memory(|memory| memory.focused())
            .filter(|id| egui::TextEdit::load_state(ctx, *id).is_some());
        if self.owner != focus {
            *self = Self::default();
        }
        let Some(id) = focus else { return };
        ctx.input_mut(|input| {
            if !input.focused {
                *self = Self::default();
                return;
            }
            let mut native_text = false;
            input.events.retain(|event| {
                match event {
                    egui::Event::Key { key, modifiers, pressed: true, .. }
                        if modifiers.alt && !modifiers.ctrl && !modifiers.command && !modifiers.shift =>
                    {
                        // egui merges the top row and numeric keypad. A physical poll can miss
                        // a short press, so reserve both while the text field owns the keyboard.
                        if let Some(vk @ 0x60..=0x69) = virtual_key(*key) {
                            let digit = (vk - 0x60) as u8;
                            if self.owner.is_none() {
                                self.owner = Some(id);
                                self.leading_zero = digit == 0;
                            }
                            self.value = self.value.wrapping_mul(10).wrapping_add(digit);
                            return false;
                        }
                        *self = Self::default();
                    }
                    egui::Event::Text(text) if self.owner.is_some() => {
                        if text.len() == 1 && text.as_bytes()[0].is_ascii_digit() && input.modifiers.alt {
                            return false;
                        }
                        native_text = true;
                    }
                    egui::Event::Key { pressed: true, .. } | egui::Event::WindowFocused(false) => {
                        *self = Self::default();
                    }
                    _ => {}
                }
                true
            });
            if self.owner.is_some() && (!input.modifiers.alt || native_text) {
                let code = std::mem::take(self);
                if !native_text && let Some(c) = code.character().filter(|c| !c.is_control()) {
                    input.events.push(egui::Event::Text(c.to_string()));
                }
            }
        });
    }

    #[cfg(windows)]
    fn character(&self) -> Option<char> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
        }
        // A leading zero selects the Windows ANSI code page, otherwise use the OEM page.
        let mut unit = 0u16;
        let page = if self.leading_zero { 0 } else { 1 };
        // SAFETY: exactly one input byte and one writable UTF-16 code unit.
        let written = unsafe { MultiByteToWideChar(page, 0, &self.value, 1, &mut unit, 1) };
        (written == 1).then(|| char::from_u32(unit.into())).flatten()
    }

    #[cfg(not(windows))]
    fn character(&self) -> Option<char> {
        // Other platforms own character composition.
        None
    }
}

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
    #[cfg(test)]
    let was_down = false;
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

#[cfg(test)]
thread_local! {
    /// Tests set here which keypad keys are "pressed".
    pub static FAKE_DOWN: std::cell::RefCell<Vec<egui::Key>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `true` if the keypad key equivalent to `key` is pressed right now.
pub fn numpad_pressed(key: egui::Key) -> bool {
    #[cfg(test)]
    {
        return FAKE_DOWN.with(|down| down.borrow().contains(&key));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_digits_and_operators_can_come_from_the_numpad() {
        assert!(numpad_capable(egui::Key::Num7) && numpad_capable(egui::Key::Plus) && numpad_capable(egui::Key::Slash));
        assert!(!numpad_capable(egui::Key::A) && !numpad_capable(egui::Key::Space) && !numpad_capable(egui::Key::Enter));
    }

    #[test]
    fn the_fake_state_drives_numpad_pressed_in_tests() {
        FAKE_DOWN.with(|down| down.borrow_mut().clear());
        assert!(!numpad_pressed(egui::Key::Num1));
        FAKE_DOWN.with(|down| down.borrow_mut().push(egui::Key::Num1));
        assert!(numpad_pressed(egui::Key::Num1) && !numpad_pressed(egui::Key::Num2));
        FAKE_DOWN.with(|down| down.borrow_mut().clear());
    }
}
