//! Automation host (phase 4): runs Automation 4 scripts over
//! ASS documents.
//!
//! - `LuaAutomationHost` implements the `AutomationHost` contract with embedded LuaJIT
//!   (`mlua`, Lua 5.1: the Automation 4 API).
//! - Restricted environment: no `io`/`os`/`package`/`debug`; the script only sees
//!   the document's lines (`subs` table, 1-based) and its selection.
//! - `aegisub.register_macro` / `aegisub.register_filter` declare entries;
//!   `aegisub.log`/`aegisub.debug.out` collect messages; `aegisub.cancel`
//!   aborts as a cancellation; a hook cuts long loops.
//! - `include(name)` loads files from the host's directories (only once);
//!   the selection returned by a macro is collected with `take_selection`.

mod host;
mod prelude;

pub use host::LuaAutomationHost;
