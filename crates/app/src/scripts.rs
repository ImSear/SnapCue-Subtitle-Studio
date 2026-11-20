//! Automation script library (phase 4): scans a directory of
//! `*.lua` and `*.moon` scripts, loads them with [`LuaAutomationHost`] and exposes
//! the declared entries so the UI manager can choose which one to run.
//!
//! - One level of depth, sorted by file name (case-insensitive);
//!   `include` from a script looks in the same directory.
//! - Scripts with errors do **not** bring the library down: they are kept in
//!   [`ScriptLibrary::errors`] with the host's message.
//! - As in Automation 4, loading a script runs its top-level code
//!   (where macros and filters are registered).
//! - `.moon` files are compiled with MoonScript (`load_moonscript`); background
//!   execution is requested with [`ScriptLibrary::run_request`] and run by
//!   [`crate::AutomationQueue`].

use crate::automation::RunRequest;
use searsub_automation::LuaAutomationHost;
use searsub_contracts::{error, AutomationEntry, AutomationHost, Cancellation, Document, Result};
use std::path::{Path, PathBuf};

/// A loaded script with its declared entries.
pub struct Script {
    path: PathBuf,
    /// Source code exactly as it was loaded: the automation thread compiles it
    /// again without touching the disk or this library.
    source: String,
    moonscript: bool,
    host: LuaAutomationHost,
    entries: Vec<AutomationEntry>,
}

impl Script {
    /// Path of the script file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Declared macros and filters, in registration order.
    pub fn entries(&self) -> &[AutomationEntry] {
        &self.entries
    }

    /// `true` if the script is MoonScript (`.moon`).
    pub fn is_moonscript(&self) -> bool {
        self.moonscript
    }
}

/// Script directory, ready for the macro manager.
pub struct ScriptLibrary {
    dir: PathBuf,
    scripts: Vec<Script>,
    errors: Vec<(PathBuf, String)>,
}

impl ScriptLibrary {
    /// Scans `dir` and loads each `*.lua`. A missing or empty directory
    /// produces an empty library (it is not an error).
    pub fn scan(dir: &Path, cancel: &Cancellation) -> Result<Self> {
        let mut library = Self {
            dir: dir.to_path_buf(),
            scripts: Vec::new(),
            errors: Vec::new(),
        };
        library.reload(cancel)?;
        Ok(library)
    }

    /// Scanned directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Loaded scripts, sorted by file name.
    pub fn scripts(&self) -> &[Script] {
        &self.scripts
    }

    /// Scripts that could not be loaded: (path, message).
    pub fn errors(&self) -> &[(PathBuf, String)] {
        &self.errors
    }

    /// Re-reads the directory from disk (the user may have
    /// edited or added scripts).
    pub fn reload(&mut self, cancel: &Cancellation) -> Result<()> {
        self.scripts.clear();
        self.errors.clear();
        let read = match std::fs::read_dir(&self.dir) {
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in read {
            let entry = entry?;
            let path = entry.path();
            let is_script = path.is_file()
                && path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("moon")
                });
            if is_script {
                paths.push(path);
            }
        }
        paths.sort_by_key(|path| path.file_name().map(|name| name.to_ascii_lowercase()));

        for path in paths {
            cancel.check()?;
            let moonscript = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("moon"));
            let source = match std::fs::read_to_string(&path) {
                Ok(source) => source,
                Err(e) => {
                    self.errors.push((path, format!("no se pudo leer: {e}")));
                    continue;
                }
            };
            let mut host = match LuaAutomationHost::new() {
                Ok(host) => host,
                Err(e) => {
                    self.errors.push((path, e.to_string()));
                    continue;
                }
            };
            host.set_include_dirs([self.dir.clone()]);
            let loaded = if moonscript {
                host.load_moonscript(&source, cancel)
            } else {
                host.load(&source, cancel)
            };
            match loaded {
                Ok(entries) => self.scripts.push(Script {
                    path,
                    source,
                    moonscript,
                    host,
                    entries,
                }),
                Err(e) => self.errors.push((path, e.to_string())),
            }
        }
        Ok(())
    }

    /// Builds the request to run `entry` of the `script` script on the
    /// [`crate::AutomationQueue`] thread (copies the code and the document).
    pub fn run_request(
        &self,
        script: usize,
        entry: &str,
        document: &Document,
        selection: &[usize],
    ) -> Result<RunRequest> {
        let script = self.scripts.get(script).ok_or_else(|| {
            error(format!("guiones: índice {script} fuera de rango"))
        })?;
        let file = script
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "guion".to_owned());
        Ok(RunRequest {
            name: format!("{file} → {entry}"),
            source: script.source.clone(),
            moonscript: script.moonscript,
            include_dirs: vec![self.dir.clone()],
            entry: entry.to_owned(),
            document: document.clone(),
            selection: selection.to_vec(),
            trace_level: 3,
        })
    }

    /// Runs the entry `entry` of the `script` script (index into `scripts()`)
    /// over `document` with the selection (0-based indices into `document.lines`).
    pub fn run_entry(
        &mut self,
        script: usize,
        entry: &str,
        document: &Document,
        selected: &[usize],
        cancel: &Cancellation,
    ) -> Result<Document> {
        let script = self.script_mut(script)?;
        script.host.run_entry(entry, document, selected, cancel)
    }

    /// Messages from `aegisub.log`/`debug.out` of the script since the last call.
    pub fn take_log(&mut self, script: usize) -> Result<Vec<String>> {
        let script = self.script_mut(script)?;
        Ok(script.host.take_log())
    }

    /// Selection returned by the script's last `run_entry` (0-based), if it
    /// requested a change; it is cleared when taken.
    pub fn take_selection(&mut self, script: usize) -> Result<Option<Vec<usize>>> {
        let script = self.script_mut(script)?;
        Ok(script.host.take_selection())
    }

    fn script_mut(&mut self, index: usize) -> Result<&mut Script> {
        self.scripts
            .get_mut(index)
            .ok_or_else(|| error(format!("guiones: índice {index} fuera de rango")))
    }
}
