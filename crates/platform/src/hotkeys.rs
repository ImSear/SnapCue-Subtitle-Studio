//! System-wide global hotkeys (`RegisterHotKey`) on a dedicated thread.
//!
//! - [`Hotkey::parse`] turns texts like `"Ctrl+Alt+Shift+C"`, `"F9"` or
//!   `"Ctrl+PrintScreen"` into modifiers + virtual key (no UI involved).
//! - [`HotkeyManager`] registers/unregisters combinations on a dedicated thread with
//!   its own message queue (`WM_HOTKEY` arrives at the thread that registered) and
//!   publishes [`HotkeyEvent`] over a channel; the UI collects them with `try_recv` in its
//!   loop, without blocking.
//! - With no hotkeys registered the thread sleeps blocked on the channel (zero cost);
//!   with hotkeys, it pumps the message queue every 5 ms.
//! - `MOD_NOREPEAT` is always set: holding the key down does not repeat.

use searsub_contracts::{error, t, tf, Result};
use std::{
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::Win32::{
    UI::{
        Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
            MOD_SHIFT, MOD_WIN, VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
            VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SNAPSHOT, VK_SPACE,
            VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY},
    },
};

/// Maximum hotkey identifier for applications (Win32 limit).
pub const MAX_HOTKEY_ID: i32 = 0xBFFF;

/// Hotkey combination: modifiers (`MOD_*` bits) + virtual key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub virtual_key: u32,
}

impl Hotkey {
    /// Parses `"Ctrl+Alt+Shift+C"`, `"F9"`, `"Win+PrintScreen"`…
    pub fn parse(text: &str) -> Result<Self> {
        let mut modifiers = MOD_NOREPEAT.0;
        let mut key: Option<u32> = None;
        for part in text.split('+') {
            let name = part.trim();
            if name.is_empty() {
                return Err(error(tf!("atajo '{text}': parte vacía", text = text)));
            }
            match name.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => add_modifier(&mut modifiers, MOD_CONTROL.0, text)?,
                "alt" => add_modifier(&mut modifiers, MOD_ALT.0, text)?,
                "shift" => add_modifier(&mut modifiers, MOD_SHIFT.0, text)?,
                "win" | "windows" => add_modifier(&mut modifiers, MOD_WIN.0, text)?,
                other => {
                    if key.is_some() {
                        return Err(error(tf!("atajo '{text}': sobra '{other}'", text = text, other = other)));
                    }
                    key = Some(virtual_key(other).ok_or_else(|| {
                        error(tf!("atajo '{text}': tecla desconocida '{other}'", text = text, other = other))
                    })?);
                }
            }
        }
        let virtual_key = key.ok_or_else(|| error(tf!("atajo '{text}': falta la tecla", text = text)))?;
        Ok(Self {
            modifiers,
            virtual_key,
        })
    }
}

fn add_modifier(modifiers: &mut u32, bit: u32, text: &str) -> Result<()> {
    if *modifiers & bit != 0 {
        return Err(error(tf!("atajo '{text}': modificador repetido", text = text)));
    }
    *modifiers |= bit;
    Ok(())
}

fn virtual_key(name: &str) -> Option<u32> {
    let upper = name.to_ascii_uppercase();
    let mut chars = upper.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphanumeric() {
            return Some(c as u32); // VK for A-Z/0-9 matches ASCII
        }
    }
    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(VK_F1.0 as u32 + (n - 1));
            }
        }
    }
    Some(match upper.as_str() {
        "SPACE" => VK_SPACE.0 as u32,
        "TAB" => VK_TAB.0 as u32,
        "ENTER" | "RETURN" => VK_RETURN.0 as u32,
        "ESCAPE" | "ESC" => VK_ESCAPE.0 as u32,
        "BACKSPACE" => VK_BACK.0 as u32,
        "DELETE" | "DEL" => VK_DELETE.0 as u32,
        "INSERT" | "INS" => VK_INSERT.0 as u32,
        "HOME" => VK_HOME.0 as u32,
        "END" => VK_END.0 as u32,
        "PAGEUP" | "PGUP" => VK_PRIOR.0 as u32,
        "PAGEDOWN" | "PGDN" => VK_NEXT.0 as u32,
        "LEFT" => VK_LEFT.0 as u32,
        "RIGHT" => VK_RIGHT.0 as u32,
        "UP" => VK_UP.0 as u32,
        "DOWN" => VK_DOWN.0 as u32,
        "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => VK_SNAPSHOT.0 as u32,
        _ => return None,
    })
}

/// Notice that a registered hotkey was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub id: i32,
}

enum Command {
    Register {
        id: i32,
        hotkey: Hotkey,
        reply: Sender<Result<()>>,
    },
    Unregister {
        id: i32,
        reply: Sender<Result<()>>,
    },
    Shutdown,
}

/// Registers global hotkeys and publishes their presses.
pub struct HotkeyManager {
    commands: Sender<Command>,
    events: Receiver<HotkeyEvent>,
    join: Option<JoinHandle<()>>,
}

impl HotkeyManager {
    pub fn new() -> Result<Self> {
        let (commands, command_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let join = thread::Builder::new()
            .name("searsub-hotkeys".to_owned())
            .spawn(move || run(command_rx, event_tx))
            .map_err(|e| error(tf!("no se pudo lanzar el hilo de atajos: {e}", e = e)))?;
        Ok(Self {
            commands,
            events,
            join: Some(join),
        })
    }

    /// Registers the hotkey `hotkey` with the identifier `id` (1..=0xBFFF).
    pub fn register(&self, id: i32, hotkey: Hotkey) -> Result<()> {
        if !(1..=MAX_HOTKEY_ID).contains(&id) {
            return Err(error(tf!(
                "atajo: id {id} fuera de 1..={max}",
                id = id,
                max = MAX_HOTKEY_ID
            )));
        }
        self.call(|reply| Command::Register { id, hotkey, reply })
    }

    /// Unregisters the hotkey `id`.
    pub fn unregister(&self, id: i32) -> Result<()> {
        self.call(|reply| Command::Unregister { id, reply })
    }

    /// Next pending press (non-blocking).
    pub fn try_recv(&self) -> Option<HotkeyEvent> {
        self.events.try_recv().ok()
    }

    fn call(&self, make: impl FnOnce(Sender<Result<()>>) -> Command) -> Result<()> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(make(reply))
            .map_err(|_| error(t!("gestor de atajos detenido")))?;
        response
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| error(t!("el gestor de atajos no respondió")))?
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn run(rx: Receiver<Command>, events: Sender<HotkeyEvent>) {
    let mut registered: Vec<i32> = Vec::new();
    loop {
        if registered.is_empty() {
            // With no hotkeys there is no need to pump messages: real blocking.
            match rx.recv() {
                Ok(command) => {
                    if !handle(command, &mut registered) {
                        return;
                    }
                }
                Err(_) => return,
            }
            continue;
        }
        pump(&events);
        loop {
            match rx.try_recv() {
                Ok(command) => {
                    if !handle(command, &mut registered) {
                        return;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    unregister_all(&registered);
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn pump(events: &Sender<HotkeyEvent>) {
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_HOTKEY {
                let _ = events.send(HotkeyEvent {
                    id: message.wParam.0 as i32,
                });
            }
        }
    }
}

/// `false` = the thread must terminate.
fn handle(command: Command, registered: &mut Vec<i32>) -> bool {
    match command {
        Command::Register { id, hotkey, reply } => {
            let result = if registered.contains(&id) {
                Err(error(tf!("atajo {id}: ya está registrado", id = id)))
            } else {
                match unsafe {
                    RegisterHotKey(
                        None,
                        id,
                        HOT_KEY_MODIFIERS(hotkey.modifiers),
                        hotkey.virtual_key,
                    )
                } {
                    Ok(()) => {
                        registered.push(id);
                        Ok(())
                    }
                    Err(e) => Err(error(tf!(
                        "atajo {id}: no se pudo registrar (¿lo usa otra aplicación?): {e}",
                        id = id,
                        e = e
                    ))),
                }
            };
            let _ = reply.send(result);
            true
        }
        Command::Unregister { id, reply } => {
            let result = match unsafe { UnregisterHotKey(None, id) } {
                Ok(()) => {
                    registered.retain(|r| *r != id);
                    Ok(())
                }
                Err(e) => Err(error(tf!("atajo {id}: no se pudo anular: {e}", id = id, e = e))),
            };
            let _ = reply.send(result);
            true
        }
        Command::Shutdown => {
            unregister_all(registered);
            false
        }
    }
}

fn unregister_all(registered: &[i32]) {
    for id in registered {
        unsafe {
            let _ = UnregisterHotKey(None, *id);
        }
    }
}

