//! One-shot fullscreen and maximize on Windows.
//!
//! winit 0.30 saves the restored placement with `GetWindowPlacement` on a
//! zeroed `WINDOWPLACEMENT` (`length` is 0, so the call fails). Entering
//! borderless fullscreen then strips `WS_OVERLAPPEDWINDOW` with
//! `SetWindowPos(SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED)`, which restores a
//! maximized or not-yet-shown window to the system default: a small window in
//! the centre of the monitor. The follow-up move uses `SWP_ASYNCWINDOWPOS` and
//! is often dropped. winit has already stored the fullscreen flag, so a second
//! `Fullscreen(true)` returns immediately and does nothing.
//!
//! Leaving fullscreen calls `SetWindowPlacement` on that zeroed placement and
//! lands on the same small window.
//!
//! eframe also creates the window hidden and shows it after the first painted
//! frame. A placement applied while it is hidden does not stick, and a one-shot
//! viewport command is not repeated. The first `ShowWindow` can also replace the
//! rectangle, so the caller keeps sending `Visible(false)` until [`ChromeMemory::reveal`]
//! has seen the same final rectangle twice. Only then is the window shown, already
//! painted. Later repairs never hide it again. The resize animation itself is turned
//! off by the caller: a hidden window stops receiving frames, so the animation cannot
//! be waited out, and showing the destination size while it is still growing is the flash.
//!
//! A maximize that arrives while the window is still hidden often sets the flag
//! one frame before the rectangle grows. Placing the restored rectangle in that
//! frame clears the flag (`SetWindowPos` drops `WS_MAXIMIZE`). The state machine
//! waits a few observations before treating that as a failed maximize. A queued
//! fullscreen can also ask [`ChromeMemory::reveal`] to keep the first show waiting
//! until the monitor is covered, so the centered default is never the first thing
//! on screen.
//!
//! This module decides the commands for one frame. It never touches the
//! document. The caller sends the commands and skips saving geometry while a
//! repair is in progress.

/// How many times a placement is repeated before we stop fighting the window manager.
const MAX_PLACES: u8 = 4;

/// Observations to wait before showing a window whose rectangle never settles.
const MAX_HOLD_FRAMES: u8 = 45;

/// Frames a maximize flag may sit on the restored rectangle before it counts as a failure.
/// The operating system sets the flag before it resizes. Placing during that gap clears it.
const MAXIMIZE_WAIT: u8 = 3;

/// Restored or observed rectangle. `x`/`y` are the outer origin; `w`/`h` are the inner size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PxRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// What the native window is doing this frame, in the same point space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ChromeView {
    pub outer: PxRect,
    pub inner_w: f32,
    pub inner_h: f32,
    pub maximized: bool,
    /// winit's flag. It becomes true before the window actually covers the monitor.
    pub fullscreen_flag: bool,
    pub minimized: bool,
    pub monitor: PxRect,
}

/// Viewport changes, in the order they must be sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ChromeCommand {
    Fullscreen(bool),
    Maximized(bool),
    OuterPosition { x: f32, y: f32 },
    InnerSize { w: f32, h: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Prev {
    maximized: bool,
    small: bool,
    area: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    /// Fullscreen was requested and the monitor is not covered yet.
    Covering {
        placed: u8,
    },
    /// `Fullscreen(false)` was sent. The restored rect is written on the next step,
    /// after winit has applied the (often zeroed) placement.
    ExitFullscreen,
    /// The restored rect was written. `maximize` is applied only once that rect is on screen,
    /// because a position command clears the maximized flag.
    Settling {
        placed: u8,
        maximize: bool,
    },
}

/// Memory of the real restored window and of a repair that spans frames.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChromeMemory {
    restored: Option<PxRect>,
    /// The session was saved maximized. Cleared once a real maximized or restored window is seen.
    startup_maximize: bool,
    phase: Phase,
    prev: Option<Prev>,
    /// The first observation is the hidden creation frame.
    seen_frame: bool,
    was_fullscreen: bool,
    /// The window was maximized before fullscreen, so leaving it maximizes again after the rect is committed.
    return_maximized: bool,
    /// Last observation must not replace the saved geometry.
    block_save: bool,
    /// Gave up while the rect was still the broken default. Keep the previous geometry.
    untrusted: bool,
    /// The window has been shown. Later repairs must not hide it.
    revealed: bool,
    /// Observations since startup, including the hidden creation frame.
    hold_frames: u8,
    /// Previous outer rect, so a one-frame jump is not treated as the final one.
    last_outer: Option<PxRect>,
    last_maximized: bool,
    last_fullscreen: bool,
    /// How many observations the maximize flag has spent on the restored rectangle.
    maximize_wait: u8,
}

/// Whether the caller should keep the native window hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reveal {
    /// Send `Visible(false)` again and repaint.
    Hold,
    /// The rectangle is stable. Send `Visible(true)` once.
    Show,
    /// Already shown, or there is no native window. Send nothing.
    Shown,
}

impl ChromeMemory {
    pub(super) fn from_saved(restored: Option<PxRect>, maximized: bool) -> Self {
        Self {
            restored,
            startup_maximize: maximized && restored.is_some(),
            phase: Phase::Idle,
            prev: None,
            seen_frame: false,
            was_fullscreen: false,
            return_maximized: false,
            block_save: false,
            untrusted: false,
            revealed: false,
            hold_frames: 0,
            last_outer: None,
            last_maximized: false,
            last_fullscreen: false,
            maximize_wait: 0,
        }
    }

    /// `true` while the on-screen rect is not the user's window (hidden, fullscreen, or the broken default).
    pub(super) fn defer_geometry_save(&self) -> bool {
        self.block_save
    }

    /// `true` while a placement is still being driven over several frames (entering or leaving fullscreen, a repaired
    /// maximize). The caller keeps drawing then; a settled window, fullscreen included, draws only on demand.
    pub(super) fn settling(&self) -> bool {
        self.phase != Phase::Idle || self.maximize_wait > 0
    }

    /// `true` once the window was allowed to appear. The startup backdrop stops then.
    pub(super) fn revealed(&self) -> bool {
        self.revealed
    }

    /// One line for `SNAPCUE_TRACE_WINDOW`.
    pub(super) fn trace_state(&self) -> String {
        format!(
            "phase={:?} hold={} revealed={} startup_max={} untrusted={}",
            self.phase, self.hold_frames, self.revealed, self.startup_maximize, self.untrusted
        )
    }

    /// Call after [`chrome_step`] for this same view.
    ///
    /// `painted` is true once a frame has been drawn in the theme colour. The creation
    /// frame is never enough: the rectangle has to match the previous observation, and
    /// a maximize or fullscreen request has to have landed. `defer` holds the first show
    /// while a fullscreen request is queued and the video is not open yet, so the window
    /// does not appear restored and then jump. After [`MAX_HOLD_FRAMES`] the window is
    /// shown anyway so it cannot stay invisible. A hidden window stops receiving frames,
    /// so this wait has to finish inside the first burst of move and size events.
    pub(super) fn reveal(
        &mut self,
        fullscreen: bool,
        view: Option<&ChromeView>,
        painted: bool,
        defer: bool,
    ) -> Reveal {
        if self.revealed {
            return Reveal::Shown;
        }
        let Some(view) = view else {
            // No rect yet (or a headless test). Keep the real window hidden until one arrives.
            self.hold_frames = self.hold_frames.saturating_add(1);
            if self.hold_frames >= MAX_HOLD_FRAMES {
                self.revealed = true;
                return Reveal::Show;
            }
            return Reveal::Hold;
        };
        self.hold_frames = self.hold_frames.saturating_add(1);
        let stable = self.last_outer.is_some_and(|prev| {
            outer_stable(prev, view, self.last_maximized, self.last_fullscreen)
        });
        self.last_outer = Some(view.outer);
        self.last_maximized = view.maximized;
        self.last_fullscreen = view.fullscreen_flag;
        let ready = !defer
            && painted
            && stable
            && self.hold_frames >= 2
            && rect_ready(self, fullscreen, view);
        if self.hold_frames >= MAX_HOLD_FRAMES || ready {
            self.revealed = true;
            return Reveal::Show;
        }
        Reveal::Hold
    }
}

/// Commands to send this frame so `fullscreen` (player mode) or a failed maximize settles in one request.
pub(super) fn chrome_step(
    memory: &mut ChromeMemory,
    fullscreen: bool,
    view: Option<&ChromeView>,
) -> Vec<ChromeCommand> {
    let Some(view) = view else {
        // No native rect (the harness). This is not the hidden creation frame.
        memory.block_save = true;
        return Vec::new();
    };

    let small = is_broken_default(view, memory.restored);
    let covered = covers_monitor(view);
    if !memory.seen_frame {
        memory.seen_frame = true;
        memory.prev = Some(Prev::from(view, small));
        memory.block_save = true;
        return Vec::new();
    }

    if !fullscreen
        && memory.phase == Phase::Idle
        && !view.maximized
        && !view.fullscreen_flag
        && !small
        && !covered
    {
        memory.restored = Some(PxRect {
            x: view.outer.x,
            y: view.outer.y,
            w: view.inner_w,
            h: view.inner_h,
        });
        memory.untrusted = false;
    }
    if !fullscreen && memory.phase == Phase::Idle && view.maximized && fills_work_area(view) {
        memory.startup_maximize = false;
        memory.untrusted = false;
    }

    if view.minimized {
        memory.block_save = true;
        memory.prev = Some(Prev::from(view, small));
        return Vec::new();
    }

    let waiting_maximize = !fullscreen && os_maximize_pending(memory, view);
    if !waiting_maximize {
        memory.maximize_wait = 0;
    }

    let commands = if fullscreen {
        enter(memory, view, covered, small)
    } else {
        match memory.phase {
            Phase::Settling { placed, maximize } => settle(memory, view, small, placed, maximize),
            Phase::ExitFullscreen => begin_restore(memory, view, small),
            Phase::Covering { .. } => {
                memory.phase = Phase::Idle;
                begin_exit(memory, view)
            }
            Phase::Idle if memory.was_fullscreen => begin_exit(memory, view),
            Phase::Idle if waiting_maximize && memory.maximize_wait < MAXIMIZE_WAIT => {
                memory.maximize_wait = memory.maximize_wait.saturating_add(1);
                Vec::new()
            }
            Phase::Idle => repair(memory, view, small),
        }
    };

    memory.block_save = fullscreen
        || view.fullscreen_flag
        || memory.phase != Phase::Idle
        || memory.untrusted
        || (small
            && (memory.startup_maximize
                || memory.prev.as_ref().is_some_and(|prev| prev.maximized)));
    memory.prev = Some(Prev::from(view, small));
    commands
}

impl Prev {
    fn from(view: &ChromeView, small: bool) -> Self {
        Self {
            maximized: view.maximized,
            small,
            area: view.outer.w * view.outer.h,
        }
    }
}

fn enter(
    memory: &mut ChromeMemory,
    view: &ChromeView,
    covered: bool,
    small: bool,
) -> Vec<ChromeCommand> {
    if !memory.was_fullscreen {
        memory.return_maximized = (view.maximized && !small)
            || memory
                .prev
                .as_ref()
                .is_some_and(|prev| prev.maximized && !prev.small);
    }
    memory.was_fullscreen = true;
    // A maximized window can already cover the monitor. Still ask for fullscreen once,
    // otherwise the flag stays false and the taskbar is left on top.
    let placed_before = match memory.phase {
        Phase::Covering { placed } => placed,
        _ => 0,
    };
    if covered && (view.fullscreen_flag || placed_before > 0) {
        memory.phase = Phase::Idle;
        return Vec::new();
    }
    if placed_before >= MAX_PLACES {
        // Stay in Covering so the counter is not reset on the next frame.
        memory.untrusted = true;
        return Vec::new();
    }
    memory.phase = Phase::Covering {
        placed: placed_before + 1,
    };
    let mut commands = Vec::new();
    // A second Fullscreen(true) is a no-op once winit has latched the flag.
    if !view.fullscreen_flag {
        commands.push(ChromeCommand::Fullscreen(true));
        // The first request goes alone. A position sent with it un-maximizes the window on its way (winit restores
        // a maximized window before moving it), which is a restored frame on screen and a lost maximized state for
        // the way back. Only a request that did not cover the monitor is placed by hand on the next steps.
        if placed_before == 0 {
            return commands;
        }
    }
    commands.push(ChromeCommand::OuterPosition {
        x: view.monitor.x,
        y: view.monitor.y,
    });
    commands.push(ChromeCommand::InnerSize {
        w: view.monitor.w,
        h: view.monitor.h,
    });
    commands
}

fn begin_exit(memory: &mut ChromeMemory, view: &ChromeView) -> Vec<ChromeCommand> {
    memory.was_fullscreen = false;
    if view.fullscreen_flag {
        memory.phase = Phase::ExitFullscreen;
        return vec![ChromeCommand::Fullscreen(false)];
    }
    begin_restore(memory, view, is_broken_default(view, memory.restored))
}

fn begin_restore(memory: &mut ChromeMemory, view: &ChromeView, small: bool) -> Vec<ChromeCommand> {
    let maximize = memory.return_maximized;
    // Already back as it was (the saved placement was written before leaving full screen): nothing to repair.
    // Placing the restored rectangle here un-maximized a window that had come back right, and maximized it again.
    if maximize && view.maximized && fills_work_area(view) {
        memory.phase = Phase::Idle;
        memory.return_maximized = false;
        return Vec::new();
    }
    let Some(rest) = memory.restored else {
        memory.phase = Phase::Idle;
        memory.return_maximized = false;
        return Vec::new();
    };
    if !small && near(view, rest) {
        if maximize && !view.maximized {
            memory.phase = Phase::Settling {
                placed: 0,
                maximize: true,
            };
            return vec![ChromeCommand::Maximized(true)];
        }
        // The flag is set, but the window never left the restored rectangle.
        // A position command clears that flag so the next step can maximize for real.
        if maximize && view.maximized && !fills_work_area(view) {
            memory.phase = Phase::Settling {
                placed: 1,
                maximize: true,
            };
            return place(rest);
        }
        memory.phase = Phase::Idle;
        memory.return_maximized = false;
        return Vec::new();
    }
    memory.phase = Phase::Settling {
        placed: 1,
        maximize,
    };
    place(rest)
}

fn settle(
    memory: &mut ChromeMemory,
    view: &ChromeView,
    small: bool,
    placed: u8,
    maximize: bool,
) -> Vec<ChromeCommand> {
    let Some(rest) = memory.restored else {
        memory.phase = Phase::Idle;
        memory.return_maximized = false;
        return Vec::new();
    };
    let arrived = !small && near(view, rest);
    // A maximized window no longer sits on the restored rect. That is success only
    // when it actually fills the work area. A lying flag on a short window is not.
    let maximized_ok = maximize && view.maximized && fills_work_area(view);
    if maximized_ok || (arrived && !maximize) {
        memory.phase = Phase::Idle;
        memory.return_maximized = false;
        memory.startup_maximize = false;
        memory.untrusted = false;
        return Vec::new();
    }
    if placed >= MAX_PLACES {
        memory.phase = Phase::Idle;
        memory.startup_maximize = false;
        memory.return_maximized = false;
        memory.untrusted = small;
        return Vec::new();
    }
    if !arrived {
        memory.phase = Phase::Settling {
            placed: placed + 1,
            maximize,
        };
        return place(rest);
    }
    memory.phase = Phase::Settling {
        placed: placed + 1,
        maximize: true,
    };
    vec![ChromeCommand::Maximized(true)]
}

fn repair(memory: &mut ChromeMemory, view: &ChromeView, small: bool) -> Vec<ChromeCommand> {
    let prev = memory.prev;
    let collapsed = prev
        .is_some_and(|prev| !prev.small && small && prev.area > view.outer.w * view.outer.h * 1.8);
    let failed_restore = collapsed && prev.is_some_and(|prev| prev.maximized) && !view.maximized;
    let failed_maximize = memory.restored.is_some()
        && ((view.maximized && !fills_work_area(view))
            || (memory.startup_maximize && !view.maximized && !covers_monitor(view))
            || (collapsed && prev.is_some_and(|prev| !prev.maximized)));
    if failed_restore {
        memory.return_maximized = false;
        return begin_restore(memory, view, small);
    }
    if failed_maximize {
        memory.return_maximized = true;
        return begin_restore(memory, view, small);
    }
    Vec::new()
}

fn place(rect: PxRect) -> Vec<ChromeCommand> {
    vec![
        ChromeCommand::OuterPosition {
            x: rect.x,
            y: rect.y,
        },
        ChromeCommand::InnerSize {
            w: rect.w,
            h: rect.h,
        },
    ]
}

fn near(view: &ChromeView, rect: PxRect) -> bool {
    (view.outer.x - rect.x).abs() < 8.0
        && (view.outer.y - rect.y).abs() < 8.0
        && (view.inner_w - rect.w).abs() < 8.0
        && (view.inner_h - rect.h).abs() < 8.0
}

/// The window covers the monitor (borderless fullscreen), with a few points of slack.
fn covers_monitor(view: &ChromeView) -> bool {
    let outer = view.outer;
    let monitor = view.monitor;
    outer.x <= monitor.x + 12.0
        && outer.y <= monitor.y + 12.0
        && outer.x + outer.w >= monitor.x + monitor.w - 12.0
        && outer.y + outer.h >= monitor.y + monitor.h - 12.0
}

/// Windows' fallback when a placement is missing: a window smaller than the one we
/// saved, sitting in the centre of the monitor. A restored window the user actually
/// chose is not this, even when it does not fill the screen.
fn is_broken_default(view: &ChromeView, restored: Option<PxRect>) -> bool {
    let outer = view.outer;
    let monitor = view.monitor;
    if monitor.w < 200.0 || monitor.h < 200.0 || outer.w < 40.0 || outer.h < 40.0 {
        return false;
    }
    if covers_monitor(view) || outer.w >= monitor.w * 0.92 || outer.h >= monitor.h * 0.92 {
        return false;
    }
    if !centered(view) {
        return false;
    }
    match restored {
        Some(rest) => {
            let width_ratio = view.inner_w / rest.w.max(1.0);
            let height_ratio = view.inner_h / rest.h.max(1.0);
            let shrunk = (width_ratio < 0.8 && height_ratio < 0.95)
                || (height_ratio < 0.8 && width_ratio < 0.95);
            let moved = (outer.x - rest.x).abs() > 24.0 || (outer.y - rest.y).abs() > 24.0;
            shrunk && moved
        }
        None => outer.w < monitor.w * 0.65 && outer.h < monitor.h * 0.65,
    }
}

fn centered(view: &ChromeView) -> bool {
    let outer = view.outer;
    let monitor = view.monitor;
    let cx = outer.x + outer.w * 0.5;
    let cy = outer.y + outer.h * 0.5;
    let mx = monitor.x + monitor.w * 0.5;
    let my = monitor.y + monitor.h * 0.5;
    (cx - mx).abs() <= monitor.w * 0.12 && (cy - my).abs() <= monitor.h * 0.12
}

/// The rectangle chrome will leave on screen. A repair still in progress is not ready.
fn rect_ready(memory: &ChromeMemory, fullscreen: bool, view: &ChromeView) -> bool {
    if view.minimized || memory.phase != Phase::Idle {
        return false;
    }
    if memory.untrusted {
        return true;
    }
    if fullscreen || view.fullscreen_flag {
        return covers_monitor(view);
    }
    // The flag can be true while the rectangle is still the restored one. That is not
    // the maximize the user asked for, and showing it is the small window they reported.
    if view.maximized && !fills_work_area(view) {
        return false;
    }
    if memory.startup_maximize || memory.return_maximized {
        return view.maximized && fills_work_area(view);
    }
    true
}

/// Maximize was requested, but the outer rectangle has not left the restored one yet.
fn os_maximize_pending(memory: &ChromeMemory, view: &ChromeView) -> bool {
    // A session that was saved maximized already has a repair path. Waiting here
    // lets that window paint the restored size before the maximize lands.
    !memory.startup_maximize
        && memory.phase == Phase::Idle
        && view.maximized
        && !view.fullscreen_flag
        && !fills_work_area(view)
        && memory.restored.is_some_and(|rest| near(view, rest))
}

/// A maximized window covers the monitor width and the work area below a taskbar.
fn fills_work_area(view: &ChromeView) -> bool {
    let outer = view.outer;
    let monitor = view.monitor;
    outer.w >= monitor.w * 0.92
        && outer.h >= monitor.h * 0.75
        && outer.x <= monitor.x + 16.0
        && outer.y <= monitor.y + 16.0
}

fn outer_stable(prev: PxRect, view: &ChromeView, prev_maximized: bool, prev_fullscreen: bool) -> bool {
    (prev.x - view.outer.x).abs() < 8.0
        && (prev.y - view.outer.y).abs() < 8.0
        && (prev.w - view.outer.w).abs() < 8.0
        && (prev.h - view.outer.h).abs() < 8.0
        && prev_maximized == view.maximized
        && prev_fullscreen == view.fullscreen_flag
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> PxRect {
        PxRect {
            x: 0.0,
            y: 0.0,
            w: 1600.0,
            h: 900.0,
        }
    }

    fn restored() -> PxRect {
        PxRect {
            x: 80.0,
            y: 60.0,
            w: 1200.0,
            h: 760.0,
        }
    }

    /// The broken placement: minimum-sized window in the centre.
    fn small_default() -> PxRect {
        PxRect {
            x: 350.0,
            y: 150.0,
            w: 900.0,
            h: 600.0,
        }
    }

    fn view_at(
        outer: PxRect,
        inner_w: f32,
        inner_h: f32,
        maximized: bool,
        fullscreen_flag: bool,
    ) -> ChromeView {
        ChromeView {
            outer,
            inner_w,
            inner_h,
            maximized,
            fullscreen_flag,
            minimized: false,
            monitor: monitor(),
        }
    }

    fn normal() -> ChromeView {
        let rect = restored();
        view_at(rect, rect.w, rect.h, false, false)
    }

    fn show(memory: &mut ChromeMemory, view: &ChromeView) {
        let commands = chrome_step(memory, false, Some(view));
        assert!(
            commands.is_empty(),
            "the hidden creation frame sends nothing"
        );
    }

    #[test]
    fn fullscreen_is_placed_again_when_the_first_request_centers_a_small_window() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        show(&mut memory, &normal());
        let first = chrome_step(&mut memory, true, Some(&normal()));
        assert_eq!(
            first,
            vec![ChromeCommand::Fullscreen(true)],
            "the first request goes alone: a position with it un-maximizes the window on its way"
        );
        // winit latched the flag, but the window is the small centered default.
        let stuck = view_at(small_default(), 900.0, 600.0, false, true);
        let second = chrome_step(&mut memory, true, Some(&stuck));
        assert!(
            !second.contains(&ChromeCommand::Fullscreen(true)),
            "Fullscreen(true) would be ignored while the flag is already set"
        );
        assert_eq!(
            second,
            vec![
                ChromeCommand::OuterPosition { x: 0.0, y: 0.0 },
                ChromeCommand::InnerSize {
                    w: 1600.0,
                    h: 900.0
                },
            ]
        );
        let covered = view_at(monitor(), 1600.0, 900.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());
        assert!(memory.defer_geometry_save());
    }

    #[test]
    fn leaving_fullscreen_restores_the_rect_after_the_zeroed_placement() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        show(&mut memory, &normal());
        let _ = chrome_step(&mut memory, true, Some(&normal()));
        let covered = view_at(monitor(), 1600.0, 900.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());

        let leaving = chrome_step(&mut memory, false, Some(&covered));
        assert_eq!(leaving, vec![ChromeCommand::Fullscreen(false)]);
        assert!(
            !leaving
                .iter()
                .any(|command| matches!(command, ChromeCommand::OuterPosition { .. })),
            "the position is applied after winit restores the zeroed placement"
        );

        let stuck = view_at(small_default(), 900.0, 600.0, false, false);
        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert_eq!(
            placed,
            vec![
                ChromeCommand::OuterPosition { x: 80.0, y: 60.0 },
                ChromeCommand::InnerSize {
                    w: 1200.0,
                    h: 760.0
                },
            ]
        );
        assert!(!placed.contains(&ChromeCommand::Maximized(true)));

        let back = normal();
        assert!(chrome_step(&mut memory, false, Some(&back)).is_empty());
        assert!(!memory.defer_geometry_save());
    }

    #[test]
    fn leaving_fullscreen_maximizes_only_after_the_restored_rect_is_committed() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        show(&mut memory, &maximized);
        let entering = chrome_step(&mut memory, true, Some(&maximized));
        assert!(entering.contains(&ChromeCommand::Fullscreen(true)));
        let covered = view_at(monitor(), 1600.0, 900.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());

        assert_eq!(
            chrome_step(&mut memory, false, Some(&covered)),
            vec![ChromeCommand::Fullscreen(false)]
        );
        let stuck = view_at(small_default(), 900.0, 600.0, false, false);
        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert_eq!(
            placed,
            vec![
                ChromeCommand::OuterPosition { x: 80.0, y: 60.0 },
                ChromeCommand::InnerSize {
                    w: 1200.0,
                    h: 760.0
                },
            ]
        );
        assert!(!placed.contains(&ChromeCommand::Maximized(true)));

        let committed = normal();
        assert_eq!(
            chrome_step(&mut memory, false, Some(&committed)),
            vec![ChromeCommand::Maximized(true)]
        );
    }

    #[test]
    fn leaving_fullscreen_onto_the_maximized_window_is_left_alone() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        show(&mut memory, &maximized);
        assert_eq!(
            chrome_step(&mut memory, true, Some(&maximized)),
            vec![ChromeCommand::Fullscreen(true)],
            "no position with the request: it would un-maximize the window on its way"
        );
        let covered = view_at(monitor(), 1600.0, 900.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());
        assert!(!memory.settling(), "a settled full screen draws only on demand");
        assert_eq!(
            chrome_step(&mut memory, false, Some(&covered)),
            vec![ChromeCommand::Fullscreen(false)]
        );
        assert!(memory.settling());
        // The saved placement put the window back maximized before winit left full screen.
        assert!(
            chrome_step(&mut memory, false, Some(&maximized)).is_empty(),
            "a window that is already back maximized is not restored and maximized again"
        );
        assert!(!memory.settling());
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
    }

    #[test]
    fn a_maximized_window_that_opens_small_and_centered_is_placed_then_maximized() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let stuck = view_at(small_default(), 900.0, 600.0, true, false);
        show(&mut memory, &stuck);
        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert_eq!(
            placed,
            vec![
                ChromeCommand::OuterPosition { x: 80.0, y: 60.0 },
                ChromeCommand::InnerSize {
                    w: 1200.0,
                    h: 760.0
                },
            ]
        );
        assert!(
            memory.defer_geometry_save(),
            "the default rect must not be saved"
        );
        let committed = normal();
        assert_eq!(
            chrome_step(&mut memory, false, Some(&committed)),
            vec![ChromeCommand::Maximized(true)]
        );
        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        assert!(!memory.defer_geometry_save());
    }

    #[test]
    fn a_healthy_window_is_not_moved_and_a_maximized_one_does_not_replace_its_restored_rect() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        show(&mut memory, &normal());
        assert!(chrome_step(&mut memory, false, Some(&normal())).is_empty());
        assert!(!memory.defer_geometry_save());
        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        // Dropping back to the real restored rect is not a repair.
        assert!(chrome_step(&mut memory, false, Some(&normal())).is_empty());
        let elsewhere = view_at(
            PxRect {
                x: 400.0,
                y: 200.0,
                w: 1100.0,
                h: 700.0,
            },
            1100.0,
            700.0,
            false,
            false,
        );
        assert!(chrome_step(&mut memory, false, Some(&elsewhere)).is_empty());
        assert!(!memory.defer_geometry_save());
    }

    #[test]
    fn restoring_onto_the_default_rect_puts_the_saved_window_back() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        show(&mut memory, &maximized);
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        let stuck = view_at(small_default(), 900.0, 600.0, false, false);
        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert_eq!(
            placed,
            vec![
                ChromeCommand::OuterPosition { x: 80.0, y: 60.0 },
                ChromeCommand::InnerSize {
                    w: 1200.0,
                    h: 760.0
                },
            ]
        );
        assert!(!placed.contains(&ChromeCommand::Maximized(true)));
    }

    #[test]
    fn the_window_stays_hidden_until_a_maximized_startup_has_settled() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let stuck = view_at(small_default(), 900.0, 600.0, true, false);
        assert!(chrome_step(&mut memory, false, Some(&stuck)).is_empty());
        assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Hold);

        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert!(placed.iter().any(|command| matches!(command, ChromeCommand::OuterPosition { .. })));
        assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Hold, "the centered default is not shown");

        let committed = normal();
        assert_eq!(
            chrome_step(&mut memory, false, Some(&committed)),
            vec![ChromeCommand::Maximized(true)]
        );
        assert_eq!(memory.reveal(false, Some(&committed), true, false), Reveal::Hold, "the restored rect is only a step");

        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        assert_eq!(
            memory.reveal(false, Some(&maximized), true, false),
            Reveal::Hold,
            "one observation of the final rect is not enough"
        );
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        assert_eq!(memory.reveal(false, Some(&maximized), true, false), Reveal::Show);
        assert_eq!(memory.reveal(false, Some(&maximized), true, false), Reveal::Shown);
        assert!(memory.revealed());
    }

    #[test]
    fn a_maximized_flag_on_a_short_top_left_window_is_not_treated_as_settled() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let stuck = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1000.0,
                h: 700.0,
            },
            980.0,
            680.0,
            true,
            false,
        );
        show(&mut memory, &stuck);
        let placed = chrome_step(&mut memory, false, Some(&stuck));
        assert_eq!(
            placed,
            vec![
                ChromeCommand::OuterPosition { x: 80.0, y: 60.0 },
                ChromeCommand::InnerSize {
                    w: 1200.0,
                    h: 760.0
                },
            ]
        );
        assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Hold);
    }

    #[test]
    fn a_healthy_window_is_shown_once_its_rect_repeats_and_not_before_it_is_painted() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let view = normal();
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(memory.reveal(false, Some(&view), true, false), Reveal::Hold);
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(memory.reveal(false, Some(&view), false, false), Reveal::Hold, "the theme frame is not ready");
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(memory.reveal(false, Some(&view), true, false), Reveal::Show);
        assert_eq!(memory.reveal(false, Some(&view), true, false), Reveal::Shown);
    }

    #[test]
    fn fullscreen_stays_hidden_until_the_monitor_is_covered() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let view = normal();
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(memory.reveal(false, Some(&view), true, false), Reveal::Hold);
        let entering = chrome_step(&mut memory, true, Some(&view));
        assert!(entering.contains(&ChromeCommand::Fullscreen(true)));
        assert_eq!(memory.reveal(true, Some(&view), true, false), Reveal::Hold);

        let stuck = view_at(small_default(), 900.0, 600.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&stuck)).iter().any(|command| {
            matches!(command, ChromeCommand::OuterPosition { .. })
        }));
        assert_eq!(memory.reveal(true, Some(&stuck), true, false), Reveal::Hold, "the small centered fullscreen is not shown");

        let covered = view_at(monitor(), 1600.0, 900.0, false, true);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());
        assert_eq!(memory.reveal(true, Some(&covered), true, false), Reveal::Hold);
        assert!(chrome_step(&mut memory, true, Some(&covered)).is_empty());
        assert_eq!(memory.reveal(true, Some(&covered), true, false), Reveal::Show);
    }

    #[test]
    fn a_window_that_never_settles_is_shown_after_the_hold_expires() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), true);
        let stuck = view_at(small_default(), 900.0, 600.0, true, false);
        for _ in 0..44 {
            assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Hold);
        }
        assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Show);
        assert_eq!(memory.reveal(false, Some(&stuck), true, false), Reveal::Shown);
    }

    #[test]
    fn a_missing_native_rect_keeps_the_window_hidden() {
        let mut memory = ChromeMemory::from_saved(None, false);
        assert_eq!(memory.reveal(false, None, true, false), Reveal::Hold);
        assert!(!memory.revealed());
    }

    #[test]
    fn the_first_observation_keeps_a_fullscreen_request_for_the_next_frame() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let view = normal();
        // The hidden creation frame returns nothing, but the request is not cleared.
        assert!(chrome_step(&mut memory, true, Some(&view)).is_empty());
        let entering = chrome_step(&mut memory, true, Some(&view));
        assert!(
            entering.contains(&ChromeCommand::Fullscreen(true)),
            "the next frame still enters fullscreen: {entering:?}"
        );
        assert_eq!(memory.reveal(true, Some(&view), true, false), Reveal::Hold);
    }

    #[test]
    fn an_early_maximize_is_kept_when_it_arrives_before_show() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let restored_view = normal();
        show(&mut memory, &restored_view);
        // The flag is already set; the rectangle has not grown. A place here would clear it.
        let mut flagged = restored_view;
        flagged.maximized = true;
        assert!(
            chrome_step(&mut memory, false, Some(&flagged)).is_empty(),
            "the in-flight maximize must not be placed back"
        );
        assert_eq!(
            memory.reveal(false, Some(&flagged), true, false),
            Reveal::Hold,
            "a maximize that has not filled the work area stays hidden"
        );

        let maximized = view_at(
            PxRect {
                x: -8.0,
                y: -8.0,
                w: 1616.0,
                h: 860.0,
            },
            1600.0,
            840.0,
            true,
            false,
        );
        assert!(
            !chrome_step(&mut memory, false, Some(&maximized))
                .iter()
                .any(|command| matches!(command, ChromeCommand::OuterPosition { .. })),
            "the grown maximize is not placed"
        );
        assert_eq!(memory.reveal(false, Some(&maximized), true, false), Reveal::Hold);
        assert!(chrome_step(&mut memory, false, Some(&maximized)).is_empty());
        assert_eq!(memory.reveal(false, Some(&maximized), true, false), Reveal::Show);

        // No saved rectangle either: a maximize that is already the work area is left alone.
        let mut unsaved = ChromeMemory::from_saved(None, false);
        show(&mut unsaved, &maximized);
        assert!(chrome_step(&mut unsaved, false, Some(&maximized)).is_empty());
        assert_eq!(unsaved.reveal(false, Some(&maximized), true, false), Reveal::Hold);
        assert!(chrome_step(&mut unsaved, false, Some(&maximized)).is_empty());
        assert_eq!(unsaved.reveal(false, Some(&maximized), true, false), Reveal::Show);
    }

    #[test]
    fn a_maximize_that_never_grows_is_repaired_after_a_short_wait() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let mut flagged = normal();
        flagged.maximized = true;
        show(&mut memory, &flagged);
        for _ in 0..3 {
            assert!(
                chrome_step(&mut memory, false, Some(&flagged)).is_empty(),
                "the flag is given a few frames to resize"
            );
        }
        let repaired = chrome_step(&mut memory, false, Some(&flagged));
        assert!(
            repaired
                .iter()
                .any(|command| matches!(command, ChromeCommand::OuterPosition { .. })),
            "a maximize that never leaves the restored rect is repaired: {repaired:?}"
        );
        assert_eq!(memory.reveal(false, Some(&flagged), true, false), Reveal::Hold);
    }

    #[test]
    fn a_deferred_show_waits_for_the_queued_fullscreen() {
        let mut memory = ChromeMemory::from_saved(Some(restored()), false);
        let view = normal();
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(memory.reveal(false, Some(&view), true, true), Reveal::Hold);
        assert!(chrome_step(&mut memory, false, Some(&view)).is_empty());
        assert_eq!(
            memory.reveal(false, Some(&view), true, true),
            Reveal::Hold,
            "a stable restored rect stays hidden while fullscreen is queued"
        );
        assert_eq!(memory.reveal(false, Some(&view), true, false), Reveal::Show);
        assert_eq!(memory.reveal(false, Some(&view), true, true), Reveal::Shown);
    }
}
