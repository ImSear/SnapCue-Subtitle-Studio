//! Shift times, in full: by time or by frames, advancing or delaying, or
//! "up to a reference" (move so that a line matches the video position, with
//! another line or with a time); over all lines, the selected ones, from or up to the
//! selected one; start only, end only or both; and with a style and comments filter.
//! It also supports **scaling** (stretching or compressing the times around an anchor, e.g. 23.976 → 25 fps)
//! and **two-point sync** (two lines with their new times set the offset and scale).
//! Everything is pure logic (no UI), so that it can be tested.

use searsub_contracts::{SubtitleLine, Time};
use std::collections::BTreeSet;

/// Unit of the amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Time,
    Frames,
}

/// Which lines are shifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Selected,
    /// From the first selected line (in document order) to the end.
    FromSelected,
    /// From the beginning up to the last selected line.
    UpToSelected,
}

/// Which times of each line are moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Both,
    Start,
    End,
}

/// Full description of the shift.
#[derive(Debug, Clone, PartialEq)]
pub struct ShiftSpec {
    pub unit: Unit,
    /// Microseconds (signed) if `unit` is `Time`.
    pub micros: i64,
    /// Frames (signed) if `unit` is `Frames`.
    pub frames: i64,
    pub which: Which,
    pub scope: Scope,
    /// Only lines with this style (`None` = all).
    pub style: Option<String>,
    pub skip_comments: bool,
    /// Scale factor of the times relative to `anchor` (1.0 = not scaled; only with `Unit::Time`).
    pub scale: f64,
    /// Point that does not move when scaling.
    pub anchor: Time,
}

impl Default for ShiftSpec {
    fn default() -> Self {
        Self {
            unit: Unit::Time,
            micros: 0,
            frames: 0,
            which: Which::Both,
            scope: Scope::All,
            style: None,
            skip_comments: false,
            scale: 1.0,
            anchor: Time(0),
        }
    }
}

/// Frame ↔ time mapping based on the video's timecodes.
pub struct FrameMap<'a> {
    pub timecodes: &'a [Time],
}

impl FrameMap<'_> {
    /// Typical frame duration (last interval; 40 ms if there is no data).
    fn frame_duration(&self) -> i64 {
        let n = self.timecodes.len();
        if n >= 2 {
            (self.timecodes[n - 1].0 - self.timecodes[n - 2].0).max(1)
        } else {
            40_000
        }
    }

    /// Frame whose PTS is the last one ≤ `time` (can be negative before the first one).
    pub fn frame_of(&self, time: Time) -> i64 {
        match self.timecodes.binary_search(&time) {
            Ok(i) => i as i64,
            Err(0) => {
                let first = self.timecodes.first().map(|t| t.0).unwrap_or(0);
                // Before the first frame: extrapolated backwards.
                -(((first - time.0) as f64 / self.frame_duration() as f64).ceil() as i64)
            }
            Err(i) => i as i64 - 1,
        }
    }

    /// Time of frame `frame` (extrapolated outside the video's range).
    pub fn time_of(&self, frame: i64) -> Time {
        let n = self.timecodes.len() as i64;
        if n == 0 {
            return Time(frame * 40_000);
        }
        if frame < 0 {
            Time(self.timecodes[0].0 + frame * self.frame_duration())
        } else if frame >= n {
            Time(self.timecodes[(n - 1) as usize].0 + (frame - n + 1) * self.frame_duration())
        } else {
            self.timecodes[frame as usize]
        }
    }
}

/// Moves `time` according to the specification. By frames, the offset within the
/// frame is kept, so a start that does not fall exactly on a frame still does not.
fn moved(time: Time, spec: &ShiftSpec, frames: Option<&FrameMap>) -> Time {
    match (spec.unit, frames) {
        (Unit::Frames, Some(map)) => {
            let n = map.frame_of(time);
            let delta = map.time_of(n + spec.frames).0 - map.time_of(n).0;
            Time(time.0 + delta)
        }
        (Unit::Frames, None) => time,
        (Unit::Time, _) => {
            // new = anchor + (t − anchor) × scale + offset
            let scaled = if (spec.scale - 1.0).abs() > f64::EPSILON {
                spec.anchor.0 + ((time.0 - spec.anchor.0) as f64 * spec.scale).round() as i64
            } else {
                time.0
            };
            Time(scaled + spec.micros)
        }
    }
}

/// Scale and offset that map `a1 → a2` and `b1 → b2` (two-point sync), with
/// `anchor = a1`: `new = a2 + (t − a1) × scale`, i.e. `micros = a2 − a1`. `None` if `a1 == b1`
/// or the resulting scale is not positive.
pub fn sync_two_points(a1: Time, a2: Time, b1: Time, b2: Time) -> Option<(f64, i64)> {
    let span = b1.0 - a1.0;
    if span == 0 {
        return None;
    }
    let scale = (b2.0 - a2.0) as f64 / span as f64;
    (scale > 0.0).then_some((scale, a2.0 - a1.0))
}

/// Signed difference `a − b` in microseconds.
pub fn difference(a: Time, b: Time) -> i64 {
    a.0 - b.0
}

/// Changes `(id, start, end)` produced by the shift (only lines that change).
/// Never produces negative times or an end before the start.
pub fn plan(
    lines: &[SubtitleLine],
    selected: &BTreeSet<u64>,
    spec: &ShiftSpec,
    frames: Option<&FrameMap>,
) -> Vec<(u64, Time, Time)> {
    let first_selected = lines.iter().position(|l| selected.contains(&l.id));
    let last_selected = lines.iter().rposition(|l| selected.contains(&l.id));
    let mut out = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let in_scope = match spec.scope {
            Scope::All => true,
            Scope::Selected => selected.contains(&line.id),
            Scope::FromSelected => first_selected.is_some_and(|first| index >= first),
            Scope::UpToSelected => last_selected.is_some_and(|last| index <= last),
        };
        if !in_scope || (spec.skip_comments && line.comment) {
            continue;
        }
        if let Some(style) = &spec.style {
            if !line.style.eq_ignore_ascii_case(style) {
                continue;
            }
        }
        let start = if spec.which != Which::End {
            Time(moved(line.start, spec, frames).0.max(0))
        } else {
            line.start
        };
        let end = if spec.which != Which::Start {
            Time(moved(line.end, spec, frames).0.max(start.0))
        } else {
            Time(line.end.0.max(start.0))
        };
        if start != line.start || end != line.end {
            out.push((line.id, start, end));
        }
    }
    out
}

/// `+0:00:01.50` / `-0:00:00.20` (explicit sign).
pub fn format_signed(micros: i64) -> String {
    let sign = if micros < 0 { '-' } else { '+' };
    format!("{sign}{}", Time(micros.abs()).ass())
}

