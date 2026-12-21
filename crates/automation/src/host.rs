//! Automation 4 LuaJIT host (`mlua`, Lua 5.1, like Automation 4).
//!
//! Model: `load` runs the script (declares macros/filters with
//! `aegisub.register_macro`), `run_entry` calls the chosen function with
//! `(subs, sel)`. `subs` is the Automation 4 object (`n`, `#subs`, indices
//! negative/zero to insert, `append`/`insert`/`delete`/`deleterange`) and
//! each line carries the Automation 4 fields (`layer`, `start_time`/
//! `end_time` in ms, `style`, `name` —alias `actor`—, `margin_l/r/v`,
//! `effect`, `text`, `comment`, `class`, `section`, `extra`). After the call
//! the lines are read back and the `Document` is rebuilt.
//!
//! Sandbox: no `io`/`os`/`debug`/`dofile`/`loadfile`/`module`; `package` and
//! `require` are minimal and only serve already preloaded modules (the MoonScript
//! compiler), never files or C libraries.
//!
//! Dialogs: `aegisub.dialog.display`/`input` call the
//! installed [`AutomationDialogProvider`] (the UI implements it); the script
//! runs on its own thread and stays blocked while the user responds.
//!
//! MoonScript: `load_moonscript` compiles `.moon` with the pure-Lua compiler
//! copied from an Automation 4 tree (MIT) and runs the resulting Lua just like `load`.
//!
//! Cancellation: hook every 100,000 instructions (JIT off in the
//! prelude) that throws `__snapcue_cancel__`; also `aegisub.cancel()` and
//! `aegisub.progress.is_cancelled()` cooperate with the same state.

use crate::prelude::PRELUDE;
use mlua::{Function, HookTriggers, Lua, RegistryKey, Table, Value, VmState};
use snapcue_contracts::{
    error, t, tf, AssSection, AutomationControl, AutomationDialog, AutomationDialogProvider,
    AutomationDialogResult, AutomationEntry, AutomationHost, AutomationKind, Cancellation, Document,
    Error, Result, SubtitleLine, Time,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

/// Instructions between cancellation checks (the check is a
/// call into Rust and the value only decides how long Cancel takes to be noticed).
pub const CANCEL_HOOK_INTERVAL: u32 = 10_000;
/// Upper bound on the lines a script can return (memory protection).
const MAX_LINES: i64 = 1_000_000;

/// MoonScript 0.7.0 compiler in pure Lua (MIT, see `assets/`).
const MOONSCRIPT_LUA: &str = include_str!("../assets/moonscript.lua");

// LPeg compiled against the embedded LuaJIT (see `build.rs`): the MoonScript
// compiler needs it.
unsafe extern "C-unwind" {
    fn luaopen_lpeg(state: *mut mlua::lua_State) -> std::ffi::c_int;
}

struct Shared {
    log: Vec<String>,
    cancelled: Option<Arc<AtomicBool>>,
    dialog: Option<Box<dyn AutomationDialogProvider>>,
    /// Trace level for `aegisub.log`/`debug.out` (3 = "Hint", the default
    /// value of the homonymous Automation 4 preference).
    trace_level: i32,
}

impl Shared {
    fn new() -> Self {
        Self {
            log: Vec::new(),
            cancelled: None,
            dialog: None,
            trace_level: 3,
        }
    }
}

/// State of `include(name)`: searched directories and files already loaded.
#[derive(Default)]
struct IncludeState {
    dirs: Vec<PathBuf>,
    loaded: BTreeSet<String>,
}

/// Automation host on embedded LuaJIT.
pub struct LuaAutomationHost {
    lua: Lua,
    shared: Arc<Mutex<Shared>>,
    includes: Arc<Mutex<IncludeState>>,
    entries: Vec<AutomationEntry>,
    functions: Option<RegistryKey>,
    last_selection: Option<Vec<usize>>,
}

impl LuaAutomationHost {
    /// Creates the host with a restricted environment (no `io`/`os`/`debug`/`package`
    /// of the system) and the preloaded MoonScript compiler.
    pub fn new() -> Result<Self> {
        let lua = Lua::new();
        let shared = Arc::new(Mutex::new(Shared::new()));
        let includes = Arc::new(Mutex::new(IncludeState::default()));

        {
            let globals = lua.globals();
            for forbidden in [
                "io", "os", "debug", "dofile", "loadfile", "module", "package", "require",
            ] {
                globals.set(forbidden, Value::Nil).map_err(|e| {
                    error(tf!(
                        "automatización: no se pudo limitar '{forbidden}': {e}",
                        forbidden = forbidden,
                        e = e
                    ))
                })?;
            }
        }

        // Minimal read-only `os`: the MoonScript compiler queries
        // `os.getenv` and scripts often use clocks; nothing that touches the
        // system (`execute`, `remove`, `exit`…) is available.
        let os = lua.create_table().map_err(lua_error)?;
        let started = std::time::Instant::now();
        os.set(
            "getenv",
            lua.create_function(|_, _name: String| Ok(Value::Nil))
                .map_err(lua_error)?,
        )
        .map_err(lua_error)?;
        os.set(
            "clock",
            lua.create_function(move |_, ()| Ok(started.elapsed().as_secs_f64()))
                .map_err(lua_error)?,
        )
        .map_err(lua_error)?;
        os.set(
            "time",
            lua.create_function(|_, ()| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_secs() as i64)
                    .unwrap_or(0);
                Ok(now)
            })
            .map_err(lua_error)?,
        )
        .map_err(lua_error)?;
        lua.globals().set("os", os).map_err(lua_error)?;

        // Minimal `package`/`require`: only already preloaded modules (MoonScript).
        let package = lua.create_table().map_err(lua_error)?;
        package
            .set("preload", lua.create_table().map_err(lua_error)?)
            .map_err(lua_error)?;
        package
            .set("loaded", lua.create_table().map_err(lua_error)?)
            .map_err(lua_error)?;
        package.set("path", "").map_err(lua_error)?;
        package.set("cpath", "").map_err(lua_error)?;
        lua.globals()
            .set("__snapcue_package", package.clone())
            .map_err(lua_error)?;
        lua.globals()
            .set(
                "require",
                lua.create_function({
                    let module_dirs = includes.clone();
                    move |lua, name: String| {
                        let package: Table = lua.globals().get("__snapcue_package")?;
                        let loaded: Table = package.get("loaded")?;
                        let cached: Value = loaded.get(name.as_str())?;
                        if !cached.is_nil() {
                            return Ok(cached);
                        }
                        let preload: Table = package.get("preload")?;
                        let loader: Value = preload.get(name.as_str())?;
                        let module = match loader {
                            Value::Function(function) => {
                                let produced: Value = function.call(())?;
                                if produced.is_nil() {
                                    Value::Boolean(true)
                                } else {
                                    produced
                                }
                            }
                            // Module not preloaded: it is searched in the `include` directories
                            // as in Automation 4
                            // (`requires "aegisub.unicode"` → `aegisub/unicode.moon`,
                            // compiled on the fly with MoonScript).
                            _ => {
                                let path = {
                                    let state = module_dirs.lock().expect("include mutex");
                                    find_module(&state.dirs, &name)
                                };
                                let Some(path) = path else {
                                    return Err(mlua::Error::RuntimeError(tf!(
                                        "require: el módulo '{name}' no está disponible (sandbox sin rutas del sistema)",
                                        name = name
                                    )));
                                };
                                let source = std::fs::read_to_string(&path).map_err(|e| {
                                    mlua::Error::RuntimeError(tf!(
                                        "require: no se pudo leer '{path}': {e}",
                                        path = path.display(),
                                        e = e
                                    ))
                                })?;
                                if path.extension().is_some_and(|ext| ext == "moon") {
                                    let require: Function = lua.globals().get("require")?;
                                    let moonscript: Table = require.call("moonscript")?;
                                    let compile: Function = moonscript.get("loadstring")?;
                                    let (chunk, detail): (Option<Function>, Value) = compile
                                        .call((source, format!("@{}", path.display())))?;
                                    match chunk {
                                        Some(chunk) => chunk.call(())?,
                                        None => {
                                            return Err(mlua::Error::RuntimeError(tf!(
                                                "require: '{path}' no compila: {detail}",
                                                path = path.display(),
                                                detail = value_to_text(detail)
                                            )))
                                        }
                                    }
                                } else {
                                    lua.load(&source)
                                        .set_name(path.to_string_lossy().to_string())
                                        .eval::<Value>()?
                                }
                            }
                        };
                        let module = if module.is_nil() {
                            Value::Boolean(true)
                        } else {
                            module
                        };
                        loaded.set(name.as_str(), module.clone())?;
                        Ok(module)
                    }
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        lua.globals().set("package", package.clone()).map_err(lua_error)?;

        // LPeg is available as `require "lpeg"` (preloaded, as in
        // Automation 4) without opening the file system.
        let lpeg_loader = unsafe { lua.create_c_function(luaopen_lpeg) }.map_err(lua_error)?;
        let preload: Table = package.get("preload").map_err(lua_error)?;
        preload.set("lpeg", lpeg_loader).map_err(lua_error)?;

        // MoonScript compiler preloaded (as in Automation 4): it leaves
        // `require "moonscript"` available for any script.
        lua.load(MOONSCRIPT_LUA)
            .set_name("moonscript.lua")
            .exec()
            .map_err(|e| {
                error(tf!(
                    "automatización: no se pudo cargar el compilador de MoonScript: {e}",
                    e = e
                ))
            })?;

        lua.globals()
            .set("__snapcue_moonscript", true)
            .map_err(lua_error)?;

        let log_sink = shared.clone();
        lua.globals()
            .set(
                "__snapcue_log",
                lua.create_function(
                    move |_, (message, level): (String, Option<i64>)| {
                        let mut shared = log_sink.lock().expect("log mutex");
                        // As in Automation 4: a message with a level above the
                        // configured one is not logged.
                        if level.is_some_and(|level| level > i64::from(shared.trace_level)) {
                            return Ok(());
                        }
                        shared.log.push(message);
                        Ok(())
                    },
                )
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;

        let cancel_probe = shared.clone();
        lua.globals()
            .set(
                "__snapcue_cancelled",
                lua.create_function(move |_, ()| {
                    let shared = cancel_probe.lock().expect("cancel mutex");
                    Ok(shared
                        .cancelled
                        .as_ref()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed)))
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;

        let include_state = includes.clone();
        lua.globals()
            .set(
                "__snapcue_include",
                lua.create_function(move |lua, name: String| {
                    let code = {
                        let mut state = include_state.lock().expect("include mutex");
                        if state.loaded.contains(&name) {
                            return Ok(());
                        }
                        let mut found = None;
                        for dir in &state.dirs {
                            let candidate = dir.join(&name);
                            if candidate.is_file() {
                                found = Some(candidate);
                                break;
                            }
                        }
                        let Some(path) = found else {
                            return Err(mlua::Error::RuntimeError(tf!(
                                "automatización: no se encontró el include '{name}'",
                                name = name
                            )));
                        };
                        let code = std::fs::read_to_string(&path).map_err(|e| {
                            mlua::Error::RuntimeError(tf!(
                                "automatización: include '{name}': {e}",
                                name = name,
                                e = e
                            ))
                        })?;
                        state.loaded.insert(name.clone());
                        (path, code)
                    };
                    lua.load(&code.1)
                        .set_name(code.0.to_string_lossy().to_string())
                        .exec()
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;

        let dialog_sink = shared.clone();
        lua.globals()
            .set(
                "__snapcue_dialog",
                lua.create_function(move |lua, (config, buttons, names): (Table, Option<Table>, Option<Table>)| {
                    let dialog = dialog_from_lua(&config, buttons, names)?;
                    let classes = dialog
                        .controls
                        .iter()
                        .map(|control| (control.name.clone(), control.class.clone()))
                        .collect::<Vec<_>>();
                    let custom_buttons = !dialog.buttons.is_empty();
                    let outcome = {
                        let mut shared = dialog_sink.lock().expect("dialog mutex");
                        match shared.dialog.as_mut() {
                            Some(provider) => provider
                                .display(dialog)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?,
                            None => {
                                return Err(mlua::Error::RuntimeError(
                                    t!("automatización: los formularios de Automation 4 necesitan el gestor de la GUI")
                                ))
                            }
                        }
                    };
                    dialog_result_to_lua(lua, outcome, &classes, custom_buttons)
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;

        // Approximate text measurement (without libass): width proportional to the
        // font size, scale and spacing of the style.
        lua.globals()
            .set(
                "__snapcue_text_extents",
                lua.create_function(|_, (style, text): (Value, String)| {
                    let fontsize = table_number(&style, "fontsize").unwrap_or(20.0);
                    let scale_x = table_number(&style, "scale_x").unwrap_or(100.0);
                    let spacing = table_number(&style, "spacing").unwrap_or(0.0);
                    let chars = text.chars().count() as f64;
                    let width = (chars * fontsize * 0.5 * (scale_x / 100.0)
                        + (chars - 1.0).max(0.0) * spacing)
                        .max(0.0);
                    Ok((width, fontsize, fontsize * 0.2, 0.0f64))
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;

        // Native `aegisub.unicode` (UTF-8) preloaded: scripts request it with
        // `require 'aegisub.unicode'` or `include("unicode.lua")` without needing
        // `ffi` or an auxiliary C module.
        let unicode = lua.create_table().map_err(lua_error)?;
        unicode
            .set(
                "charwidth",
                lua.create_function(|_, (text, index): (mlua::String, Option<usize>)| {
                    let bytes = text.as_bytes();
                    let position = index.unwrap_or(1).saturating_sub(1);
                    Ok(bytes.get(position).map(|byte| utf8_width(*byte)).unwrap_or(1))
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        unicode
            .set(
                "len",
                lua.create_function(|_, text: mlua::String| {
                    Ok(text.to_string_lossy().chars().count() as i64)
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        unicode
            .set(
                "codepoint",
                lua.create_function(|_, text: mlua::String| {
                    Ok(text
                        .to_string_lossy()
                        .chars()
                        .next()
                        .map(|character| character as u32 as i64)
                        .unwrap_or(0))
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        unicode
            .set(
                "chars",
                lua.create_function(|lua, text: mlua::String| {
                    let bytes: Vec<u8> = text.as_bytes().to_vec();
                    let position = Arc::new(AtomicUsize::new(0));
                    let counter = Arc::new(AtomicUsize::new(0));
                    lua.create_function(
                        move |lua, _: mlua::MultiValue| -> mlua::Result<(Value, Value)> {
                            let start = position.load(Ordering::Relaxed);
                            if start >= bytes.len() {
                                return Ok((Value::Nil, Value::Nil));
                            }
                            let end = (start + utf8_width(bytes[start])).min(bytes.len());
                            position.store(end, Ordering::Relaxed);
                            let number = counter.fetch_add(1, Ordering::Relaxed) as i64 + 1;
                            let text = String::from_utf8_lossy(&bytes[start..end]).into_owned();
                            Ok((
                                Value::String(lua.create_string(&text)?),
                                Value::Integer(number),
                            ))
                        },
                    )
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        unicode
            .set(
                "to_upper_case",
                lua.create_function(|_, text: mlua::String| {
                    Ok(text.to_string_lossy().to_uppercase())
                })
                .map_err(lua_error)?,
            )
            .map_err(lua_error)?;
        let to_lower = lua
            .create_function(|_, text: mlua::String| Ok(text.to_string_lossy().to_lowercase()))
            .map_err(lua_error)?;
        unicode
            .set("to_lower_case", to_lower.clone())
            .map_err(lua_error)?;
        unicode.set("to_fold_case", to_lower).map_err(lua_error)?;
        package
            .get::<Table>("loaded")
            .map_err(lua_error)?
            .set("aegisub.unicode", unicode)
            .map_err(lua_error)?;

        // Native `aegisub.re` on the `regex` crate (Automation 4 API:
        // match tables with `str`/`first`/`last` at 1-based byte indices).
        install_re_module(&lua, &package).map_err(lua_error)?;

        lua.load(PRELUDE)
            .set_name("snapcue-automation-prelude")
            .exec()
            .map_err(lua_error)?;

        Ok(Self {
            lua,
            shared,
            includes,
            entries: Vec::new(),
            functions: None,
            last_selection: None,
        })
    }

    /// Messages collected by `aegisub.log` since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.shared.lock().expect("log mutex").log)
    }

    /// Trace level of `aegisub.log`/`debug.out` (default 3, "Hint",
    /// same as the Automation 4 preference).
    pub fn set_trace_level(&mut self, level: i32) {
        self.shared.lock().expect("log mutex").trace_level = level;
    }

    /// Declarations from the last `load`, without running anything.
    pub fn entries(&self) -> &[AutomationEntry] {
        &self.entries
    }

    /// Directories where `include(name)` searches for files (in order).
    pub fn set_include_dirs(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        self.includes.lock().expect("include mutex").dirs = dirs.into_iter().collect();
    }

    /// Selection returned by the last `run_entry` (0-based indices), if the
    /// script asked to change it; `take_selection` clears it.
    pub fn take_selection(&mut self) -> Option<Vec<usize>> {
        self.last_selection.take()
    }

    /// Loads the MoonScript compiler if it is not loaded yet (registers the
    /// `moonscript.*` modules in `package.preload`). It is normally already loaded in
    /// `new`; this is the lazy path in case it was removed from the state.
    fn ensure_moonscript(&mut self) -> Result<()> {
        let ready: bool = self
            .lua
            .globals()
            .get::<Option<bool>>("__snapcue_moonscript")
            .map_err(lua_error)?
            .unwrap_or(false);
        if ready {
            return Ok(());
        }
        self.lua
            .load(MOONSCRIPT_LUA)
            .set_name("moonscript.lua")
            .exec()
            .map_err(|e| {
                error(tf!(
                    "automatización: no se pudo cargar el compilador de MoonScript: {e}",
                    e = e
                ))
            })?;
        self.lua
            .globals()
            .set("__snapcue_moonscript", true)
            .map_err(lua_error)?;
        Ok(())
    }

    /// Runs `body` with the cancellation hook installed.
    fn with_cancel<T>(
        &mut self,
        cancel: &Cancellation,
        body: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        cancel.check()?;
        let flag = cancel.0.clone();
        self.lua
            .set_hook(
                HookTriggers::new().every_nth_instruction(CANCEL_HOOK_INTERVAL),
                move |_, _| {
                    if flag.load(Ordering::Relaxed) {
                        Err(mlua::Error::RuntimeError("__snapcue_cancel__".into()))
                    } else {
                        Ok(VmState::Continue)
                    }
                },
            )
            .map_err(lua_error)?;
        self.shared.lock().expect("cancel mutex").cancelled = Some(cancel.0.clone());

        let outcome = body(self);

        let _ = self.lua.remove_hook();
        self.shared.lock().expect("cancel mutex").cancelled = None;
        outcome.and_then(|value| {
            cancel.check()?;
            Ok(value)
        })
    }

    fn reset_entries(&mut self) -> Result<()> {
        let fresh = self.lua.create_table().map_err(lua_error)?;
        self.lua
            .globals()
            .set("__snapcue_entries", fresh)
            .map_err(lua_error)?;
        self.functions = None;
        self.entries.clear();
        Ok(())
    }

    fn read_entries(&mut self) -> Result<Vec<AutomationEntry>> {
        let table: Table = self
            .lua
            .globals()
            .get("__snapcue_entries")
            .map_err(lua_error)?;
        let mut entries = Vec::new();
        for pair in table.pairs::<Value, Table>() {
            let (_, entry) = pair.map_err(lua_error)?;
            let name: String = entry.get("name").map_err(lua_error)?;
            let description: String = entry
                .get::<Option<String>>("description")
                .map_err(lua_error)?
                .unwrap_or_default();
            let kind: String = entry.get("kind").map_err(lua_error)?;
            entries.push(AutomationEntry {
                name,
                description,
                kind: if kind == "Filter" {
                    AutomationKind::Filter
                } else {
                    AutomationKind::Macro
                },
            });
        }
        self.functions = Some(self.lua.create_registry_value(table).map_err(lua_error)?);
        self.entries = entries.clone();
        Ok(entries)
    }

    /// Builds the line table (1-based) as the script sees it, with the
    /// full Automation 4 model: headers (`head`), `Script Info`
    /// (`info`), `Format:` (`format`), styles (`style`) and events
    /// (`dialogue`), in file order.
    fn build_lines(&self, document: &Document) -> Result<Table> {
        let mut entries: Vec<Table> = Vec::new();
        for section in &document.sections {
            let label = section_label(&section.name);
            let kind = section_kind(&section.name);
            entries.push(self.meta_line("head", &label, &label, &label)?);
            let mut format: Vec<String> = Vec::new();
            for raw in &section.lines {
                if let Some(rest) = raw.strip_prefix("Format:") {
                    let text = rest.trim().to_owned();
                    format = text.split(',').map(|part| part.trim().to_owned()).collect();
                    entries.push(self.meta_line("format", &label, raw, &text)?);
                } else if kind == "info" {
                    if let Some((key, value)) = raw.split_once(':') {
                        entries.push(self.info_line(&label, raw, key.trim(), value.trim())?);
                    } else {
                        entries.push(self.meta_line("unknown", &label, raw, raw)?);
                    }
                } else if kind == "style" && raw.trim_start().starts_with("Style:") {
                    entries.push(self.style_line(&label, raw, &format)?);
                } else {
                    entries.push(self.meta_line("unknown", &label, raw, raw)?);
                }
            }
        }
        let events_label = "[Events]";
        entries.push(self.meta_line("head", events_label, events_label, events_label)?);
        let format_text = document.event_format.join(", ");
        entries.push(self.meta_line(
            "format",
            events_label,
            &format!("Format: {format_text}"),
            &format_text,
        )?);
        for line in &document.lines {
            entries.push(self.event_line(line)?);
        }

        let lines = self.lua.create_table().map_err(lua_error)?;
        for (position, entry) in entries.into_iter().enumerate() {
            lines.set(position + 1, entry).map_err(lua_error)?;
        }
        Ok(lines)
    }

    /// Metadata line (`head`/`format`/`unknown`): class, section, `raw` and
    /// `text`.
    fn meta_line(&self, class: &str, section: &str, raw: &str, text: &str) -> Result<Table> {
        let table = self.lua.create_table().map_err(lua_error)?;
        table.set("class", class).map_err(lua_error)?;
        table.set("section", section).map_err(lua_error)?;
        table.set("raw", raw).map_err(lua_error)?;
        table.set("text", text).map_err(lua_error)?;
        Ok(table)
    }

    /// `Script Info` line (`key`/`value`).
    fn info_line(&self, section: &str, raw: &str, key: &str, value: &str) -> Result<Table> {
        let table = self.meta_line("info", section, raw, raw)?;
        table.set("key", key).map_err(lua_error)?;
        table.set("value", value).map_err(lua_error)?;
        Ok(table)
    }

    /// `Style:` line with the fields of its section's format.
    fn style_line(&self, section: &str, raw: &str, format: &[String]) -> Result<Table> {
        let table = self.lua.create_table().map_err(lua_error)?;
        table.set("class", "style").map_err(lua_error)?;
        table.set("section", section).map_err(lua_error)?;
        table.set("raw", raw).map_err(lua_error)?;
        let body = raw.trim_start().strip_prefix("Style:").unwrap_or(raw).trim();
        let columns: Vec<&str> = body.split(',').collect();
        for (position, column) in format.iter().enumerate() {
            let value = columns.get(position).map(|value| value.trim()).unwrap_or("");
            set_style_field(&table, column, value).map_err(lua_error)?;
        }
        if format.is_empty() {
            if let Some(name) = columns.first() {
                table.set("name", name.trim()).map_err(lua_error)?;
            }
        }
        Ok(table)
    }

    /// Event line (`dialogue`).
    fn event_line(&self, line: &SubtitleLine) -> Result<Table> {
        let t = self.lua.create_table().map_err(lua_error)?;
        t.set("id", line.id as i64).map_err(lua_error)?;
        // As in Automation 4: Events lines have class "dialogue"
        // even when they are comments (`comment` tells them apart).
        t.set("class", "dialogue").map_err(lua_error)?;
        t.set("section", "[Events]").map_err(lua_error)?;
        t.set("raw", format_ass_raw(line)).map_err(lua_error)?;
        t.set("layer", line.layer).map_err(lua_error)?;
        t.set("start_time", line.start.ms()).map_err(lua_error)?;
        t.set("end_time", line.end.ms()).map_err(lua_error)?;
        t.set("style", line.style.as_str()).map_err(lua_error)?;
        t.set("name", line.actor.as_str()).map_err(lua_error)?;
        t.set("margin_l", margin_to_lua(&self.lua, &line.margin_l)?)
            .map_err(lua_error)?;
        t.set("margin_r", margin_to_lua(&self.lua, &line.margin_r)?)
            .map_err(lua_error)?;
        let margin_v = margin_to_lua(&self.lua, &line.margin_v)?;
        // Automation 4 exposes the vertical margin as `margin_t` and `margin_b`.
        t.set("margin_t", margin_v.clone()).map_err(lua_error)?;
        t.set("margin_b", margin_v.clone()).map_err(lua_error)?;
        t.set("margin_v", margin_v).map_err(lua_error)?;
        t.set("effect", line.effect.as_str()).map_err(lua_error)?;
        t.set("text", line.text.as_str()).map_err(lua_error)?;
        t.set("comment", line.comment).map_err(lua_error)?;
        let extra = self.lua.create_table().map_err(lua_error)?;
        for (key, value) in &line.extra {
            extra.set(key.as_str(), value.as_str()).map_err(lua_error)?;
        }
        t.set("extra", extra).map_err(lua_error)?;
        Ok(t)
    }

    /// Wraps the line table in the Automation 4 `subs` object.
    fn make_subs(&self, lines: &Table) -> Result<Table> {
        let make: Function = self
            .lua
            .globals()
            .get("__snapcue_make_subs")
            .map_err(lua_error)?;
        make.call::<Table>(lines.clone()).map_err(lua_error)
    }

    /// Rebuilds the document by reading the line table after the call.
    ///
    /// The full Automation 4 model includes headers (`head`), `Script Info`
    /// lines (`info`), `Format:` (`format`), styles (`style`) and events
    /// (`dialogue`). If the script does not touch the headers (there is no `head`),
    /// the original sections of the document are kept.
    fn read_lines(&self, document: &Document, lines: &Table) -> Result<Document> {
        let count = lines.raw_len() as i64;
        if !(0..=MAX_LINES).contains(&count) {
            return Err(error(tf!(
                "automatización: número de líneas inválido ({count})",
                count = count
            )));
        }

        let mut parsed_sections: Vec<AssSection> = Vec::new();
        let mut current_section: Option<usize> = None;
        let mut saw_head = false;
        let mut in_events = false;
        let mut format: Vec<String> = Vec::new();
        let mut event_format = document.event_format.clone();

        let mut used: BTreeSet<u64> = BTreeSet::new();
        let mut next_id = document
            .lines
            .iter()
            .map(|line| line.id)
            .max()
            .unwrap_or(0)
            + 1;
        let mut result = Vec::with_capacity(count as usize);

        for index in 1..=count {
            let t: Table = lines
                .raw_get(index)
                .map_err(|_| error(tf!("automatización: `subs[{index}]` no es una línea", index = index)))?;
            let class: String = t
                .get::<Option<String>>("class")
                .map_err(lua_error)?
                .unwrap_or_else(|| "dialogue".to_owned());

            match class.as_str() {
                "head" => {
                    saw_head = true;
                    let label = t
                        .get::<Option<String>>("section")
                        .map_err(lua_error)?
                        .unwrap_or_default();
                    let name = strip_brackets(&label);
                    if name.eq_ignore_ascii_case("events") {
                        in_events = true;
                        current_section = None;
                    } else {
                        in_events = false;
                        parsed_sections.push(AssSection {
                            name,
                            lines: Vec::new(),
                        });
                        current_section = Some(parsed_sections.len() - 1);
                    }
                    format.clear();
                }
                "format" => {
                    let text = t
                        .get::<Option<String>>("text")
                        .map_err(lua_error)?
                        .or_else(|| {
                            t.get::<Option<String>>("raw")
                                .ok()
                                .flatten()
                                .and_then(|raw| {
                                    raw.strip_prefix("Format:").map(|rest| rest.trim().to_owned())
                                })
                        })
                        .unwrap_or_default();
                    format = text
                        .split(',')
                        .map(|part| part.trim().to_owned())
                        .collect();
                    if in_events {
                        event_format = format.clone();
                    } else if let Some(section) = current_section {
                        parsed_sections[section].lines.push(format!("Format: {text}"));
                    }
                }
                "info" | "style" | "unknown" => {
                    if in_events {
                        continue;
                    }
                    let rendered = match class.as_str() {
                        "info" => {
                            let key = t
                                .get::<Option<String>>("key")
                                .map_err(lua_error)?
                                .unwrap_or_default();
                            let value = t
                                .get::<Option<String>>("value")
                                .map_err(lua_error)?
                                .unwrap_or_default();
                            if key.is_empty() {
                                t.get::<Option<String>>("raw")
                                    .map_err(lua_error)?
                                    .unwrap_or_default()
                            } else {
                                format!("{key}: {value}")
                            }
                        }
                        "style" => render_style(&t, &format)?,
                        _ => t
                            .get::<Option<String>>("raw")
                            .map_err(lua_error)?
                            .unwrap_or_default(),
                    };
                    if let Some(section) = current_section {
                        parsed_sections[section].lines.push(rendered);
                    }
                }
                _ => {
                    // Event (`dialogue`/`comment`).
                    let mut line = SubtitleLine::default();
                    line.layer = t.get::<Option<i32>>("layer").map_err(lua_error)?.unwrap_or(0);
                    let start_ms: i64 = t
                        .get::<Option<i64>>("start_time")
                        .map_err(lua_error)?
                        .unwrap_or(0);
                    let end_ms: i64 = t
                        .get::<Option<i64>>("end_time")
                        .map_err(lua_error)?
                        .unwrap_or(0);
                    line.start = Time(start_ms.saturating_mul(1000));
                    line.end = Time(end_ms.saturating_mul(1000));
                    line.style = match t.get::<Option<String>>("style").map_err(lua_error)? {
                        Some(style) => style,
                        None => "Default".to_string(),
                    };
                    line.actor = t
                        .get::<Option<String>>("name")
                        .map_err(lua_error)?
                        .or(t.get::<Option<String>>("actor").map_err(lua_error)?)
                        .unwrap_or_default();
                    line.margin_l =
                        margin_from_lua(t.get::<Value>("margin_l").map_err(lua_error)?);
                    line.margin_r =
                        margin_from_lua(t.get::<Value>("margin_r").map_err(lua_error)?);
                    line.margin_v =
                        margin_from_lua(t.get::<Value>("margin_v").map_err(lua_error)?);
                    line.effect = t
                        .get::<Option<String>>("effect")
                        .map_err(lua_error)?
                        .unwrap_or_default();
                    line.text = t
                        .get::<Option<String>>("text")
                        .map_err(lua_error)?
                        .unwrap_or_default();
                    line.comment = t
                        .get::<Option<bool>>("comment")
                        .map_err(lua_error)?
                        .unwrap_or(false);
                    line.extra = read_extra(&t)?;

                    let id = t
                        .get::<Option<i64>>("id")
                        .map_err(lua_error)?
                        .map(|raw| raw.max(0) as u64)
                        .filter(|candidate| !used.contains(candidate))
                        .unwrap_or_else(|| {
                            while used.contains(&next_id) {
                                next_id += 1;
                            }
                            let fresh = next_id;
                            next_id += 1;
                            fresh
                        });
                    used.insert(id);
                    line.id = id;
                    result.push(line);
                }
            }
        }

        let sections = if saw_head {
            parsed_sections
        } else {
            document.sections.clone()
        };
        let revision = if result == document.lines && sections == document.sections {
            document.revision
        } else {
            document.revision + 1
        };
        Ok(Document {
            lines: result,
            sections,
            event_format,
            revision,
            ..document.clone()
        })
    }
}

/// Removes the brackets from a section (`[Script Info]` → `Script Info`).
fn strip_brackets(label: &str) -> String {
    let trimmed = label.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(trimmed)
        .to_owned()
}

/// Section header with brackets (`Script Info` → `[Script Info]`).
fn section_label(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.starts_with('[') {
        trimmed.to_owned()
    } else {
        format!("[{trimmed}]")
    }
}

/// Content type of an ASS section (`Script Info`, styles or other).
fn section_kind(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.contains("script info") {
        "info"
    } else if lower.contains("styles") {
        "style"
    } else {
        "unknown"
    }
}

/// Writes a style field into the Lua table with the Automation 4 type
/// (booleans, numbers or text; `MarginV` also as `margin_t`/`margin_b`).
fn set_style_field(table: &Table, column: &str, value: &str) -> mlua::Result<()> {
    let Some(field) = style_field_for(column) else {
        return Ok(());
    };
    if matches!(field, "bold" | "italic" | "underline" | "strikeout") {
        let flag = value
            .trim()
            .parse::<f64>()
            .map(|number| number != 0.0)
            .unwrap_or_else(|_| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "true" | "yes" | "on"
                )
            });
        return table.set(field, flag);
    }
    if field == "margin_v" {
        return match value.trim().parse::<f64>() {
            Ok(number) => {
                table.set("margin_v", number)?;
                table.set("margin_t", number)?;
                table.set("margin_b", number)
            }
            Err(_) => {
                table.set("margin_v", value)?;
                table.set("margin_t", value)?;
                table.set("margin_b", value)
            }
        };
    }
    let numeric = matches!(
        field,
        "fontsize"
            | "scale_x"
            | "scale_y"
            | "spacing"
            | "angle"
            | "borderstyle"
            | "outline"
            | "shadow"
            | "align"
            | "margin_l"
            | "margin_r"
            | "encoding"
    );
    if numeric {
        match value.trim().parse::<f64>() {
            Ok(number) => table.set(field, number),
            Err(_) => table.set(field, value),
        }
    } else {
        table.set(field, value)
    }
}

/// Lua field of a style for each column of the format (`Style:` of ASS).
fn style_field_for(column: &str) -> Option<&'static str> {
    Some(match column.to_ascii_lowercase().as_str() {
        "name" => "name",
        "fontname" => "fontname",
        "fontsize" => "fontsize",
        "primarycolour" => "color1",
        "secondarycolour" => "color2",
        "outlinecolour" => "color3",
        "backcolour" => "color4",
        "bold" => "bold",
        "italic" => "italic",
        "underline" => "underline",
        "strikeout" => "strikeout",
        "scalex" => "scale_x",
        "scaley" => "scale_y",
        "spacing" => "spacing",
        "angle" => "angle",
        "borderstyle" => "borderstyle",
        "outline" => "outline",
        "shadow" => "shadow",
        "alignment" => "align",
        "marginl" => "margin_l",
        "marginr" => "margin_r",
        "marginv" => "margin_v",
        "encoding" => "encoding",
        _ => return None,
    })
}

/// Renders a `Style:` line from the Lua table fields, in the
/// order of its section's `Format:`.
fn render_style(table: &Table, format: &[String]) -> Result<String> {
    if format.is_empty() {
        let name = table
            .get::<Option<String>>("name")
            .map_err(lua_error)?
            .unwrap_or_default();
        return Ok(format!("Style: {name}"));
    }
    let mut parts = Vec::with_capacity(format.len());
    for column in format {
        parts.push(render_style_field(table, column).map_err(lua_error)?);
    }
    Ok(format!("Style: {}", parts.join(",")))
}

/// ASS value (text) of a style field.
fn render_style_field(table: &Table, column: &str) -> mlua::Result<String> {
    let lower = column.to_ascii_lowercase();
    let value: Option<Value> = if lower == "marginv" {
        // Exposed styles use `margin_v` or, if missing, `margin_t`.
        let direct: Option<Value> = table.get("margin_v")?;
        if direct.is_some() {
            direct
        } else {
            table.get("margin_t")?
        }
    } else if let Some(field) = style_field_for(&lower) {
        table.get(field)?
    } else {
        None
    };
    Ok(match value {
        None | Some(Value::Nil) => String::new(),
        Some(Value::Boolean(flag)) => {
            if flag {
                "-1".to_owned()
            } else {
                "0".to_owned()
            }
        }
        Some(Value::Integer(number)) => number.to_string(),
        Some(Value::Number(number)) => {
            if number.fract() == 0.0 {
                (number as i64).to_string()
            } else {
                number.to_string()
            }
        }
        Some(Value::String(text)) => text.to_string_lossy().to_string(),
        _ => String::new(),
    })
}

impl AutomationHost for LuaAutomationHost {
    fn run(
        &mut self,
        source: &str,
        document: &Document,
        selected: &[usize],
        cancel: &Cancellation,
    ) -> Result<Document> {
        let entries = self.load(source, cancel)?;
        let first = entries
            .first()
            .ok_or_else(|| error(t!("automatización: el guion no declara macros ni filtros")))?;
        let name = first.name.clone();
        self.run_entry(&name, document, selected, cancel)
    }

    fn load(&mut self, source: &str, cancel: &Cancellation) -> Result<Vec<AutomationEntry>> {
        self.reset_entries()?;
        self.with_cancel(cancel, |host| {
            host.lua
                .load(source)
                .set_name("automation")
                .exec()
                .map_err(lua_error)
        })?;
        self.read_entries()
    }

    fn load_moonscript(
        &mut self,
        source: &str,
        cancel: &Cancellation,
    ) -> Result<Vec<AutomationEntry>> {
        self.reset_entries()?;
        let code = self.with_cancel(cancel, |host| {
            host.ensure_moonscript()?;
            let require: Function = host.lua.globals().get("require").map_err(lua_error)?;
            let moonscript: Table = require.call("moonscript").map_err(lua_error)?;
            let to_lua: Function = moonscript.get("to_lua").map_err(lua_error)?;
            let (code, detail): (Option<String>, Value) = to_lua.call(source).map_err(lua_error)?;
            match code {
                Some(code) => Ok(code),
                None => {
                    let message = match detail {
                        Value::String(text) => text.to_string_lossy().to_string(),
                        Value::Table(table) => table
                            .get::<Option<String>>("msg")
                            .map_err(lua_error)?
                            .unwrap_or_else(|| t!("error de compilación")),
                        _ => t!("error de compilación"),
                    };
                    Err(error(tf!("automatización (MoonScript): {message}", message = message)))
                }
            }
        })?;
        self.with_cancel(cancel, |host| {
            host.lua
                .load(&code)
                .set_name("automation.moon")
                .exec()
                .map_err(lua_error)
        })?;
        self.read_entries()
    }

    fn run_entry(
        &mut self,
        name: &str,
        document: &Document,
        selected: &[usize],
        cancel: &Cancellation,
    ) -> Result<Document> {
        let functions = self.functions.as_ref().ok_or_else(|| {
            error(t!("automatización: no hay guion cargado (llama a `load` antes que a `run_entry`)"))
        })?;
        let table: Table = self.lua.registry_value(functions).map_err(lua_error)?;
        let mut chosen: Option<(Function, String, Option<Function>)> = None;
        for pair in table.pairs::<Value, Table>() {
            let (_, entry) = pair.map_err(lua_error)?;
            let entry_name: String = entry.get("name").map_err(lua_error)?;
            if entry_name == name {
                let func: Function = entry.get("func").map_err(lua_error)?;
                let kind: String = entry.get("kind").map_err(lua_error)?;
                let conf: Option<Function> = entry.get("conf").map_err(lua_error)?;
                chosen = Some((func, kind, conf));
                break;
            }
        }
        let (function, kind, conf_fn) = chosen
            .ok_or_else(|| error(tf!("automatización: el guion no declara '{name}'", name = name)))?;

        let original = document.clone();
        self.with_cancel(cancel, |host| {
            let lines = host.build_lines(&original)?;
            // Indices (1-based) occupied by the dialogue lines in `subs`; the
            // selection the script receives is made of dialogue indices (0-based).
            let dialogue_subs = collect_dialogue_indices(&lines)?;
            let subs = host.make_subs(&lines)?;
            let sel = host.lua.create_table().map_err(lua_error)?;
            for (position, index) in selected.iter().enumerate() {
                if let Some(subs_index) = dialogue_subs.get(*index) {
                    sel.set(position + 1, *subs_index).map_err(lua_error)?;
                }
            }
            let second_arg: Value = if kind == "Filter" {
                let mut config_table = host.lua.create_table().map_err(lua_error)?;
                if let Some(conf_fn) = conf_fn {
                    let stored = host.lua.create_table().map_err(lua_error)?;
                    if let Value::Table(controls) =
                        conf_fn.call::<Value>((subs.clone(), stored)).map_err(lua_error)?
                    {
                        let has_provider = host.shared.lock().expect("dialog mutex").dialog.is_some();
                        if has_provider && controls.raw_len() > 0 {
                            let aegisub: Table = host.lua.globals().get("aegisub").map_err(lua_error)?;
                            let dialog: Table = aegisub.get("dialog").map_err(lua_error)?;
                            let input: Function = dialog.get("input").map_err(lua_error)?;
                            match input.call::<Value>(controls).map_err(lua_error)? {
                                Value::Table(res) => config_table = res,
                                _ => return Err(Error::Cancelled),
                            }
                        } else {
                            // No interactive provider: fills in the panel's default values.
                            for ctrl in controls.sequence_values::<Table>() {
                                let ctrl = ctrl.map_err(lua_error)?;
                                if let Some(ctrl_name) = ctrl.get::<Option<String>>("name").map_err(lua_error)? {
                                    if !ctrl_name.is_empty() {
                                        let val: Value = ctrl.get("value").map_err(lua_error)?;
                                        config_table.set(ctrl_name, val).map_err(lua_error)?;
                                    }
                                }
                            }
                        }
                    }
                }
                Value::Table(config_table)
            } else {
                Value::Table(sel)
            };
            let returned: Value = function
                .call((subs, second_arg, Value::Nil))
                .map_err(lua_error)?;
            host.last_selection =
                selection_from_lua(returned, &dialogue_subs).map_err(lua_error)?;
            host.read_lines(&original, &lines)
        })
    }

    fn set_dialog_provider(&mut self, provider: Box<dyn AutomationDialogProvider>) {
        self.shared.lock().expect("dialog mutex").dialog = Some(provider);
    }
}

/// Converts the Lua controls table into the typed request.
fn dialog_from_lua(
    config: &Table,
    buttons: Option<Table>,
    button_names: Option<Table>,
) -> mlua::Result<AutomationDialog> {
    let mut controls = Vec::new();
    for control in config.clone().sequence_values::<Table>() {
        let control = control?;
        let class: String = control.get("class")?;
        let items = match control.get::<Option<Table>>("items")? {
            Some(list) => {
                let mut items = Vec::new();
                for item in list.sequence_values::<Value>() {
                    items.push(match item? {
                        Value::Table(entry) => entry
                            .get::<Option<String>>("label")?
                            .unwrap_or_default(),
                        other => value_to_text(other),
                    });
                }
                items
            }
            None => Vec::new(),
        };
        controls.push(AutomationControl {
            class,
            name: control.get::<Option<String>>("name")?.unwrap_or_default(),
            label: control.get::<Option<String>>("label")?.unwrap_or_default(),
            hint: control.get::<Option<String>>("hint")?.unwrap_or_default(),
            text: control.get::<Option<String>>("text")?.unwrap_or_default(),
            value: control
                .get::<Option<Value>>("value")?
                .map(value_to_text)
                .unwrap_or_default(),
            items,
            min: control.get::<Option<f64>>("min")?,
            max: control.get::<Option<f64>>("max")?,
            step: control.get::<Option<f64>>("step")?,
            x: control.get::<Option<i32>>("x")?.unwrap_or(0),
            y: control.get::<Option<i32>>("y")?.unwrap_or(0),
            width: control.get::<Option<i32>>("width")?.unwrap_or(1),
            height: control.get::<Option<i32>>("height")?.unwrap_or(1),
        });
    }

    let mut button_list = Vec::new();
    if let Some(list) = buttons {
        for button in list.sequence_values::<String>() {
            button_list.push(button?);
        }
    }
    let mut name_list = Vec::new();
    if let Some(list) = button_names {
        for name in list.sequence_values::<String>() {
            name_list.push(name?);
        }
    }

    Ok(AutomationDialog {
        controls,
        buttons: button_list,
        button_names: name_list,
    })
}

/// Translates the provider's result into the two values the script returns:
/// the button (boolean for the standard ones, text for custom ones) and the table of
/// values, typed according to each control's class.
fn dialog_result_to_lua(
    lua: &Lua,
    outcome: AutomationDialogResult,
    classes: &[(String, String)],
    custom_buttons: bool,
) -> mlua::Result<(Value, Table)> {
    let button = match outcome.button.as_deref() {
        None => Value::Boolean(false),
        Some(name) if custom_buttons => Value::String(lua.create_string(name)?),
        Some("OK") => Value::Boolean(true),
        Some(_) => Value::Boolean(false),
    };

    let class_of = |name: &str| {
        classes
            .iter()
            .find(|(control, _)| control == name)
            .map(|(_, class)| class.as_str())
    };
    let results = lua.create_table()?;
    for (name, raw) in outcome.values {
        let class = class_of(&name).unwrap_or("edit");
        let value = match class {
            "intedit" => {
                let number: f64 = raw.trim().parse().map_err(|_| {
                    mlua::Error::RuntimeError(tf!(
                        "automatización: '{name}' esperaba un número entero (recibido '{raw}')",
                        name = name,
                        raw = raw
                    ))
                })?;
                Value::Integer(number.round() as i64)
            }
            "floatedit" => {
                let number: f64 = raw.trim().parse().map_err(|_| {
                    mlua::Error::RuntimeError(tf!(
                        "automatización: '{name}' esperaba un número (recibido '{raw}')",
                        name = name,
                        raw = raw
                    ))
                })?;
                Value::Number(number)
            }
            "checkbox" => {
                Value::Boolean(matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"))
            }
            _ => Value::String(lua.create_string(&raw)?),
        };
        results.set(name, value)?;
    }
    Ok((button, results))
}

/// Synthesized ASS line (`raw`) with the same fields that
/// Automation 4 stores: `Dialogue:`/`Comment:` prefix and `H:MM:SS.CC` times.
fn format_ass_raw(line: &SubtitleLine) -> String {
    format!(
        "{}{},{},{},{},{},{},{},{},{},{}",
        if line.comment { "Comment: " } else { "Dialogue: " },
        line.layer,
        format_ass_time(line.start.ms()),
        format_ass_time(line.end.ms()),
        line.style,
        line.actor,
        line.margin_l,
        line.margin_r,
        line.margin_v,
        line.effect,
        line.text,
    )
}

/// ASS time (`0:00:01.23`), truncated to centiseconds like Automation 4.
fn format_ass_time(milliseconds: i64) -> String {
    let total = milliseconds.max(0);
    let hours = total / 3_600_000;
    let minutes = (total / 60_000) % 60;
    let seconds = (total / 1_000) % 60;
    let centiseconds = (total % 1_000) / 10;
    format!("{hours}:{minutes:02}:{seconds:02}.{centiseconds:02}")
}

/// Relative path of a module (`aegisub.unicode` → `aegisub/unicode`); names
/// with empty components or unusual characters are rejected so that
/// `require` cannot leave the configured directories.
fn module_relative_path(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split('.') {
        if part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// Looks for `<name>.moon` and then `<name>.lua` in the directories of
/// `include` (Automation 4's order for user modules).
fn find_module(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    let relative = module_relative_path(name)?;
    for dir in dirs {
        for extension in ["moon", "lua"] {
            let candidate = dir.join(&relative).with_extension(extension);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ---------------------------------------------------------- aegisub.re ----

const FLAG_ICASE: i64 = 1;
const FLAG_NOSUB: i64 = 2;
const FLAG_NEWLINE_ALT: i64 = 4;
const FLAG_NO_MOD_M: i64 = 8;
const FLAG_MOD_S: i64 = 16;
const FLAG_MOD_X: i64 = 32;
const FLAG_NO_EMPTY: i64 = 64;

/// OR of the flags passed as trailing arguments.
fn or_flags(flags: &mlua::Variadic<i64>) -> i64 {
    flags.iter().fold(0, |acc, flag| acc | *flag)
}

/// Compiles a pattern applying the supported flags.
fn build_regex(pattern: &str, flags: i64) -> Result<regex::Regex> {
    let pattern = if flags & FLAG_NEWLINE_ALT != 0 {
        pattern.replace('\n', "|")
    } else {
        pattern.to_owned()
    };
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(flags & FLAG_ICASE != 0)
        .dot_matches_new_line(flags & FLAG_MOD_S != 0)
        .ignore_whitespace(flags & FLAG_MOD_X != 0)
        .multi_line(false)
        .build()
        .map_err(|e| error(tf!("automatización (re): {e}", e = e)))
}

/// Byte ranges `(start, end)` of a match and its groups (1-based bytes are
/// computed when building the table).
type MatchSpans = Vec<Option<(usize, usize)>>;

/// All matches (with groups) of `re` over `text`.
fn collect_matches(re: &regex::Regex, text: &str) -> Vec<MatchSpans> {
    re.captures_iter(text)
        .map(|captures| {
            captures
                .iter()
                .map(|matched| matched.map(|m| (m.start(), m.end())))
                .collect()
        })
        .collect()
}

/// Table of a match (`str`, `first`, `last`; 1-based byte indices).
fn match_span_table(lua: &Lua, text: &str, span: (usize, usize)) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("str", &text[span.0..span.1])?;
    table.set("first", span.0 as i64 + 1)?;
    table.set("last", span.1 as i64)?;
    Ok(table)
}

/// Table of a match with its groups (`[1]` = whole match, `[2..]` = groups).
fn match_group_table(lua: &Lua, text: &str, spans: &MatchSpans) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (index, span) in spans.iter().enumerate() {
        match span {
            Some(span) => table.set(index + 1, match_span_table(lua, text, *span)?)?,
            None => table.set(index + 1, Value::Nil)?,
        }
    }
    Ok(table)
}

/// Installs `aegisub.re` into `package.loaded`.
fn install_re_module(lua: &Lua, package: &Table) -> mlua::Result<()> {
    let module = lua.create_table()?;
    for (name, value) in [
        ("ICASE", FLAG_ICASE),
        ("NOSUB", FLAG_NOSUB),
        ("NEWLINE_ALT", FLAG_NEWLINE_ALT),
        ("NO_MOD_M", FLAG_NO_MOD_M),
        ("MOD_S", FLAG_MOD_S),
        ("MOD_X", FLAG_MOD_X),
        ("NO_EMPTY_SUBEXPRESSIONS", FLAG_NO_EMPTY),
    ] {
        module.set(name, value)?;
    }

    module.set(
        "match",
        lua.create_function(
            |lua, (text, pattern, flags): (mlua::String, mlua::String, mlua::Variadic<i64>)| {
                static_match(lua, &text.to_string_lossy(), &pattern.to_string_lossy(), or_flags(&flags))
            },
        )?,
    )?;
    module.set(
        "find",
        lua.create_function(
            |lua, (text, pattern, flags): (mlua::String, mlua::String, mlua::Variadic<i64>)| {
                static_find(lua, &text.to_string_lossy(), &pattern.to_string_lossy(), or_flags(&flags))
            },
        )?,
    )?;
    module.set(
        "sub",
        lua.create_function(
            |_lua,
             (text, pattern, replace, max_count, flags): (
                mlua::String,
                mlua::String,
                String,
                Option<u32>,
                mlua::Variadic<i64>,
            )| {
                let re = build_regex(&pattern.to_string_lossy(), or_flags(&flags)).map_err(to_lua_error)?;
                let replacement = translate_replacement(&replace);
                let count = max_count.unwrap_or(0) as usize;
                Ok(re.replacen(&text.to_string_lossy(), count, replacement.as_str()).to_string())
            },
        )?,
    )?;
    module.set(
        "split",
        lua.create_function(
            |lua,
             (text, pattern, skip_empty, max_splits, flags): (
                mlua::String,
                mlua::String,
                Option<bool>,
                Option<usize>,
                mlua::Variadic<i64>,
            )| {
                let re = build_regex(&pattern.to_string_lossy(), or_flags(&flags)).map_err(to_lua_error)?;
                static_split(lua, &re, &text.to_string_lossy(), skip_empty.unwrap_or(false), max_splits.unwrap_or(0))
            },
        )?,
    )?;
    module.set(
        "gmatch",
        lua.create_function(
            |lua, (text, pattern, flags): (mlua::String, mlua::String, mlua::Variadic<i64>)| {
                static_gmatch(lua, &text.to_string_lossy(), &pattern.to_string_lossy(), or_flags(&flags))
            },
        )?,
    )?;
    module.set("gfind", module.get::<Value>("find")?)?;
    module.set("gsplit", module.get::<Value>("split")?)?;

    module.set(
        "compile",
        lua.create_function(
            |lua, (pattern, flags): (mlua::String, mlua::Variadic<i64>)| {
                let re = std::sync::Arc::new(build_regex(&pattern.to_string_lossy(), or_flags(&flags)).map_err(to_lua_error)?);
                let object = lua.create_table()?;
                let r = re.clone();
                object.set(
                    "match",
                    lua.create_function(move |lua, (_this, text): (Value, mlua::String)| {
                        compiled_match(lua, &r, &text.to_string_lossy())
                    })?,
                )?;
                let r = re.clone();
                object.set(
                    "find",
                    lua.create_function(move |lua, (_this, text): (Value, mlua::String)| {
                        compiled_find(lua, &r, &text.to_string_lossy())
                    })?,
                )?;
                let r = re.clone();
                object.set(
                    "gmatch",
                    lua.create_function(move |lua, (_this, text): (Value, mlua::String)| {
                        iterator_for(lua, r.clone(), text.to_string_lossy().to_string())
                    })?,
                )?;
                let r = re.clone();
                object.set(
                    "sub",
                    lua.create_function(
                        move |_lua, (_this, text, replace, max_count): (Value, mlua::String, String, Option<u32>)| {
                            let replacement = translate_replacement(&replace);
                            Ok(r.replacen(&text.to_string_lossy(), max_count.unwrap_or(0) as usize, replacement.as_str()).to_string())
                        },
                    )?,
                )?;
                let r = re;
                object.set(
                    "split",
                    lua.create_function(
                        move |lua, (_this, text, skip_empty, max_splits): (Value, mlua::String, Option<bool>, Option<usize>)| {
                            static_split(lua, &r, &text.to_string_lossy(), skip_empty.unwrap_or(false), max_splits.unwrap_or(0))
                        },
                    )?,
                )?;
                Ok(object)
            },
        )?,
    )?;

    package
        .get::<Table>("loaded")?
        .set("aegisub.re", module)?;
    Ok(())
}

fn static_match(lua: &Lua, text: &str, pattern: &str, flags: i64) -> mlua::Result<Value> {
    let re = build_regex(pattern, flags).map_err(to_lua_error)?;
    compiled_match(lua, &re, text)
}

fn compiled_match(lua: &Lua, re: &regex::Regex, text: &str) -> mlua::Result<Value> {
    let matches = collect_matches(re, text);
    match matches.first() {
        Some(spans) => Ok(Value::Table(match_group_table(lua, text, spans)?)),
        None => Ok(Value::Nil),
    }
}

fn static_find(lua: &Lua, text: &str, pattern: &str, flags: i64) -> mlua::Result<Value> {
    let re = build_regex(pattern, flags).map_err(to_lua_error)?;
    compiled_find(lua, &re, text)
}

fn compiled_find(lua: &Lua, re: &regex::Regex, text: &str) -> mlua::Result<Value> {
    let matches = collect_matches(re, text);
    if matches.is_empty() {
        return Ok(Value::Nil);
    }
    let table = lua.create_table()?;
    for (index, spans) in matches.iter().enumerate() {
        if let Some(full) = spans.first().and_then(|span| *span) {
            table.set(index + 1, match_span_table(lua, text, full)?)?;
        }
    }
    Ok(Value::Table(table))
}

fn static_gmatch(
    lua: &Lua,
    text: &str,
    pattern: &str,
    flags: i64,
) -> mlua::Result<Value> {
    let re = build_regex(pattern, flags).map_err(to_lua_error)?;
    iterator_for(lua, std::sync::Arc::new(re), text.to_owned())
}

/// `gmatch` iterator: each call returns the table of the next match.
fn iterator_for(lua: &Lua, re: std::sync::Arc<regex::Regex>, text: String) -> mlua::Result<Value> {
    let matches = collect_matches(&re, &text);
    let position = Arc::new(AtomicUsize::new(0));
    let function = lua.create_function(
        move |lua, _: mlua::MultiValue| -> mlua::Result<Value> {
            let index = position.fetch_add(1, Ordering::Relaxed);
            match matches.get(index) {
                Some(spans) => Ok(Value::Table(match_group_table(lua, &text, spans)?)),
                None => Ok(Value::Nil),
            }
        },
    )?;
    Ok(Value::Function(function))
}

fn static_split(
    lua: &Lua,
    re: &regex::Regex,
    text: &str,
    skip_empty: bool,
    max_splits: usize,
) -> mlua::Result<Value> {
    let limit = if max_splits == 0 { usize::MAX } else { max_splits };
    let mut parts: Vec<String> = Vec::new();
    let mut last = 0usize;
    let mut splits = 0usize;
    for matched in re.find_iter(text) {
        if splits >= limit {
            break;
        }
        parts.push(text[last..matched.start()].to_owned());
        last = matched.end();
        splits += 1;
    }
    parts.push(text[last..].to_owned());
    let table = lua.create_table()?;
    let mut index = 0;
    for part in parts {
        if skip_empty && part.is_empty() {
            continue;
        }
        index += 1;
        table.set(index, part)?;
    }
    Ok(Value::Table(table))
}

/// Translates the replacement to the `regex` format (`$&`→`${0}`, `\1`..`\9`→`${n}`).
fn translate_replacement(replacement: &str) -> String {
    let characters: Vec<char> = replacement.chars().collect();
    let mut out = String::with_capacity(replacement.len());
    let mut index = 0;
    while index < characters.len() {
        let current = characters[index];
        if current == '\\'
            && characters
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_digit())
        {
            out.push_str("${");
            out.push(characters[index + 1]);
            out.push('}');
            index += 2;
        } else if current == '\\'
            && characters.get(index + 1).is_some_and(|next| *next == '\\')
        {
            // `\\` is a literal backslash in the Automation 4 replacement.
            out.push('\\');
            index += 2;
        } else if current == '$'
            && characters.get(index + 1).is_some_and(|next| *next == '&')
        {
            out.push_str("${0}");
            index += 2;
        } else {
            out.push(current);
            index += 1;
        }
    }
    out
}

fn to_lua_error(error: Error) -> mlua::Error {
    mlua::Error::RuntimeError(error.to_string())
}

/// Number of bytes of the UTF-8 character that starts with `byte` (1..4).
fn utf8_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte < 0xE0 {
        2
    } else if byte < 0xF0 {
        3
    } else {
        4
    }
}

/// Numeric field of a Lua table (`fontsize`, `scale_x`, …), if it exists.
fn table_number(value: &Value, key: &str) -> Option<f64> {
    let Value::Table(table) = value else {
        return None;
    };
    match table.get::<Option<Value>>(key).ok().flatten()? {
        Value::Integer(number) => Some(number as f64),
        Value::Number(number) => Some(number),
        _ => None,
    }
}

fn value_to_text(value: Value) -> String {
    match value {
        Value::Nil => String::new(),
        Value::Boolean(flag) => flag.to_string(),
        Value::Integer(number) => number.to_string(),
        Value::Number(number) => {
            if number.fract() == 0.0 {
                (number as i64).to_string()
            } else {
                number.to_string()
            }
        }
        Value::String(text) => text.to_string_lossy().to_string(),
        _ => String::new(),
    }
}

fn margin_to_lua(lua: &Lua, margin: &str) -> Result<Value> {
    match margin.trim().parse::<i64>() {
        Ok(number) => Ok(Value::Integer(number)),
        Err(_) => Ok(Value::String(lua.create_string(margin).map_err(lua_error)?)),
    }
}

fn margin_from_lua(value: Value) -> String {
    match value {
        Value::Integer(number) => number.to_string(),
        Value::Number(number) => (number.round() as i64).to_string(),
        Value::String(text) => text.to_string_lossy().to_string(),
        _ => "0".to_string(),
    }
}

/// New selection returned by a macro: 1-based indices into `subs` → 0-based
/// index of the dialogue line (non-dialogue entries are ignored).
fn selection_from_lua(
    value: Value,
    dialogue_subs: &[i64],
) -> mlua::Result<Option<Vec<usize>>> {
    let Value::Table(table) = value else {
        return Ok(None);
    };
    let mut selection = Vec::new();
    for item in table.sequence_values::<i64>() {
        let index = item?;
        if let Some(position) = dialogue_subs.iter().position(|subs| *subs == index) {
            selection.push(position);
        }
    }
    Ok(Some(selection))
}

/// Indices (1-based) of the dialogue lines within the `subs` table.
fn collect_dialogue_indices(lines: &Table) -> Result<Vec<i64>> {
    let count = lines.raw_len() as i64;
    let mut result = Vec::new();
    for index in 1..=count {
        let table: Table = lines.raw_get(index).map_err(lua_error)?;
        let class: String = table
            .get::<Option<String>>("class")
            .map_err(lua_error)?
            .unwrap_or_default();
        if class == "dialogue" || class == "comment" {
            result.push(index);
        }
    }
    Ok(result)
}

fn read_extra(table: &Table) -> Result<BTreeMap<String, String>> {
    let mut extra = BTreeMap::new();
    let Ok(raw) = table.get::<Table>("extra") else {
        return Ok(extra);
    };
    for pair in raw.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(lua_error)?;
        let Value::String(key) = key else { continue };
        let text = match value {
            Value::String(text) => text.to_string_lossy().to_string(),
            Value::Integer(number) => number.to_string(),
            Value::Number(number) => number.to_string(),
            Value::Boolean(flag) => flag.to_string(),
            _ => continue,
        };
        extra.insert(key.to_string_lossy().to_string(), text);
    }
    Ok(extra)
}

fn lua_error(e: mlua::Error) -> Error {
    let text = e.to_string();
    if text.contains("__snapcue_cancel__") {
        Error::Cancelled
    } else {
        error(tf!("automatización: {text}", text = text))
    }
}
