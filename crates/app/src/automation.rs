//! Background execution of Automation 4 macros and filters.
//!
//! The script runs on its own thread, and its dialogs
//! are served by the UI: [`UiDialogProvider`] sends the request through a channel and
//! **blocks** until the window responds, so the script sees the same
//! blocking behaviour that Automation 4 expects.
//!
//! - Only one script at a time; `submit` fails if an execution is already running.
//! - Cancelling marks the host's [`Cancellation`] (the hook aborts when
//!   control returns to Lua) and answers "Cancel" to the pending dialog so
//!   the thread is unblocked.
//! - The result (document + selection + log) comes back through the channel and the UI
//!   picks it up with [`AutomationQueue::poll`].

use searsub_automation::LuaAutomationHost;
use searsub_contracts::{
    error, t, tf, AutomationDialog, AutomationDialogProvider, AutomationDialogResult, AutomationHost,
    Cancellation, Document, Result,
};
use std::{path::PathBuf, sync::mpsc};

/// Execution request: it is sent by copy to the script thread (the UI's script library
/// is not touched from the other thread).
#[derive(Clone)]
pub struct RunRequest {
    /// Visible name (file + entry) for the log.
    pub name: String,
    /// Script source code (Lua or MoonScript).
    pub source: String,
    /// `true` if `source` is MoonScript (compiled with `moonscript.lua`).
    pub moonscript: bool,
    /// `include`/`require` directories (the script's and the standard ones).
    pub include_dirs: Vec<PathBuf>,
    /// Declared entry to execute.
    pub entry: String,
    /// Starting document (a copy is sent).
    pub document: Document,
    /// Initial selection, 0-based indices into `document.lines`.
    pub selection: Vec<usize>,
    /// Trace level of `aegisub.log`/`debug.out` (3 = "Hint", the default
    /// value of Automation 4).
    pub trace_level: i32,
}

/// Document returned by the execution.
pub struct RunResult {
    pub document: Document,
    /// New selection requested by the script (0-based indices), if it requested one.
    pub selection: Option<Vec<usize>>,
}

/// Result of a finished execution.
pub struct RunOutcome {
    /// Visible name of the execution.
    pub name: String,
    /// Messages from `aegisub.log`/`debug.out`.
    pub log: Vec<String>,
    pub result: Result<RunResult>,
}

/// Form provider that lives on the script's thread.
struct UiDialogProvider {
    requests: mpsc::Sender<AutomationDialog>,
    answers: mpsc::Receiver<AutomationDialogResult>,
}

impl AutomationDialogProvider for UiDialogProvider {
    fn display(&mut self, dialog: AutomationDialog) -> Result<AutomationDialogResult> {
        self.requests
            .send(dialog)
            .map_err(|_| error(t!("automatización: la ventana ya no atiende formularios")))?;
        self.answers
            .recv()
            .map_err(|_| error(t!("automatización: la ventana se cerró sin responder el formulario")))
    }
}

/// Automation 4 execution queue (one script at a time).
pub struct AutomationQueue {
    running: bool,
    cancel_requested: bool,
    cancel: Option<Cancellation>,
    name: Option<String>,
    requests: mpsc::Receiver<AutomationDialog>,
    request_tx: mpsc::Sender<AutomationDialog>,
    answer: Option<mpsc::Sender<AutomationDialogResult>>,
    outcomes: mpsc::Receiver<RunOutcome>,
    outcome_tx: mpsc::Sender<RunOutcome>,
}

impl Default for AutomationQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl AutomationQueue {
    pub fn new() -> Self {
        let (request_tx, requests) = mpsc::channel();
        let (outcome_tx, outcomes) = mpsc::channel();
        Self {
            running: false,
            cancel_requested: false,
            cancel: None,
            name: None,
            requests,
            request_tx,
            answer: None,
            outcomes,
            outcome_tx,
        }
    }

    /// Is an execution running?
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Was cancellation of the running execution requested?
    pub fn cancel_requested(&self) -> bool {
        self.cancel_requested
    }

    /// Name of the running execution, if there is one.
    pub fn active_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Launches `request` on its own thread.
    pub fn submit(&mut self, request: RunRequest) -> Result<()> {
        if self.running {
            return Err(error(tf!(
                "automatización: ya hay una macro en ejecución ({name})",
                name = self.name.as_deref().unwrap_or("?")
            )));
        }
        let cancel = Cancellation::default();
        let (answer_tx, answer_rx) = mpsc::channel();
        let requests = self.request_tx.clone();
        let outcomes = self.outcome_tx.clone();
        let worker_cancel = cancel.clone();
        let name = request.name.clone();
        std::thread::Builder::new()
            .name("searsub-automation".to_owned())
            .spawn(move || {
                let outcome = run_script(request, &worker_cancel, requests, answer_rx);
                let _ = outcomes.send(outcome);
            })
            .map_err(|e| error(tf!("automatización: no se pudo lanzar el hilo: {e}", e = e)))?;
        self.running = true;
        self.cancel_requested = false;
        self.cancel = Some(cancel);
        self.answer = Some(answer_tx);
        self.name = Some(name);
        Ok(())
    }

    /// Pending dialog of the script (if any).
    pub fn poll_dialog(&self) -> Option<AutomationDialog> {
        self.requests.try_recv().ok()
    }

    /// Answers the pending dialog; `false` if there was none.
    pub fn answer(&mut self, result: AutomationDialogResult) -> bool {
        match &self.answer {
            Some(answer) => answer.send(result).is_ok(),
            None => false,
        }
    }

    /// Requests cancellation of the running execution and unblocks an open dialog.
    pub fn cancel(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        self.cancel_requested = true;
        let _ = self.answer(AutomationDialogResult {
            button: Some("Cancel".to_owned()),
            values: Vec::new(),
        });
    }

    /// Collects a finished execution and leaves the queue free.
    pub fn poll(&mut self) -> Option<RunOutcome> {
        let outcome = self.outcomes.try_recv().ok()?;
        self.running = false;
        self.cancel_requested = false;
        self.cancel = None;
        self.answer = None;
        self.name = None;
        Some(outcome)
    }
}

/// Thread body: loads the script and runs the requested entry.
fn run_script(
    request: RunRequest,
    cancel: &Cancellation,
    dialog_requests: mpsc::Sender<AutomationDialog>,
    dialog_answers: mpsc::Receiver<AutomationDialogResult>,
) -> RunOutcome {
    let name = request.name.clone();
    let mut host = match LuaAutomationHost::new() {
        Ok(host) => host,
        Err(e) => {
            return RunOutcome {
                name,
                log: Vec::new(),
                result: Err(e),
            }
        }
    };
    host.set_include_dirs(request.include_dirs.clone());
    host.set_trace_level(request.trace_level);
    host.set_dialog_provider(Box::new(UiDialogProvider {
        requests: dialog_requests,
        answers: dialog_answers,
    }));
    let loaded = if request.moonscript {
        host.load_moonscript(&request.source, cancel)
    } else {
        host.load(&request.source, cancel)
    };
    let result = loaded.and_then(|_| {
        host.run_entry(&request.entry, &request.document, &request.selection, cancel)
            .map(|document| RunResult {
                document,
                selection: host.take_selection(),
            })
    });
    let log = host.take_log();
    RunOutcome { name, log, result }
}
