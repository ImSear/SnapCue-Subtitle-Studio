//! Shift times, in full: by time or by frames, advancing or delaying, or
//! "up to a reference" (move so that a line matches the video position, with
//! another line or with a time); over all lines, the selected ones, from or up to the
//! selected one; start only, end only or both; and with a style and comments filter.
//! It also supports **scaling** (stretching or compressing the times around an anchor, e.g. 23.976 → 25 fps)
//! and **two-point sync** (two lines with their new times set the offset and scale).
//! Everything is pure logic (no UI), so that it can be tested.

use snapcue_contracts::{SubtitleLine, Time};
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

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: u64, start_ms: i64, end_ms: i64, style: &str, comment: bool) -> SubtitleLine {
        SubtitleLine {
            id,
            start: Time::from_ms(start_ms),
            end: Time::from_ms(end_ms),
            style: style.to_owned(),
            comment,
            ..SubtitleLine::default()
        }
    }

    fn doc() -> Vec<SubtitleLine> {
        vec![
            line(1, 1000, 2000, "A", false),
            line(2, 3000, 4000, "B", false),
            line(3, 5000, 6000, "A", true),
            line(4, 7000, 8000, "A", false),
        ]
    }

    fn spec_ms(ms: i64) -> ShiftSpec {
        ShiftSpec {
            micros: ms * 1000,
            ..ShiftSpec::default()
        }
    }

    #[test]
    fn shifts_start_end_or_both_and_never_goes_negative_or_inverted() {
        let lines = doc();
        let none = BTreeSet::new();
        let both = plan(&lines, &none, &spec_ms(500), None);
        assert_eq!(both.len(), 4);
        assert_eq!(both[0], (1, Time::from_ms(1500), Time::from_ms(2500)));
        let only_start = plan(&lines, &none, &ShiftSpec { which: Which::Start, ..spec_ms(500) }, None);
        assert_eq!(only_start[0], (1, Time::from_ms(1500), Time::from_ms(2000)));
        let only_end = plan(&lines, &none, &ShiftSpec { which: Which::End, ..spec_ms(-500) }, None);
        assert_eq!(only_end[0], (1, Time::from_ms(1000), Time::from_ms(1500)));
        // Delaying too much: the start stays at 0 and the end does not go below the start.
        let back = plan(&lines, &none, &spec_ms(-1500), None);
        assert_eq!(back[0], (1, Time::from_ms(0), Time::from_ms(500)));
        let crush = plan(&lines, &none, &ShiftSpec { which: Which::End, ..spec_ms(-5000) }, None);
        assert_eq!(crush[0].2, crush[0].1, "el fin no puede quedar antes del inicio");
    }

    #[test]
    fn scope_selection_and_filters_pick_the_right_lines() {
        let lines = doc();
        let sel: BTreeSet<u64> = [2].into_iter().collect();
        let ids = |scope| {
            plan(&lines, &sel, &ShiftSpec { scope, ..spec_ms(100) }, None)
                .into_iter()
                .map(|c| c.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Scope::All), vec![1, 2, 3, 4]);
        assert_eq!(ids(Scope::Selected), vec![2]);
        assert_eq!(ids(Scope::FromSelected), vec![2, 3, 4]);
        assert_eq!(ids(Scope::UpToSelected), vec![1, 2]);
        let none = BTreeSet::new();
        let styled = plan(
            &lines,
            &none,
            &ShiftSpec { style: Some("a".to_owned()), skip_comments: true, ..spec_ms(100) },
            None,
        );
        assert_eq!(styled.iter().map(|c| c.0).collect::<Vec<_>>(), vec![1, 4]);
        // Without a selection, «from/up to the selected line» changes nothing.
        assert!(plan(&lines, &none, &ShiftSpec { scope: Scope::FromSelected, ..spec_ms(100) }, None).is_empty());
    }

    #[test]
    fn frame_shifts_follow_the_real_timecodes_and_keep_the_sub_frame_offset() {
        // 25 fps except for a gap (VFR): frames at 0, 40, 80, 120 and then 200, 240.
        let tc: Vec<Time> = [0, 40, 80, 120, 200, 240].iter().map(|ms| Time::from_ms(*ms)).collect();
        let map = FrameMap { timecodes: &tc };
        assert_eq!(map.frame_of(Time::from_ms(85)), 2);
        assert_eq!(map.time_of(4), Time::from_ms(200));
        assert_eq!(map.time_of(6), Time::from_ms(280), "se extrapola con el último intervalo");
        assert_eq!(map.frame_of(Time::from_ms(-30)), -1);
        let spec = ShiftSpec { unit: Unit::Frames, frames: 2, ..ShiftSpec::default() };
        let lines = vec![line(1, 85, 130, "A", false)];
        let out = plan(&lines, &BTreeSet::new(), &spec, Some(&map));
        // 85 ms is in frame 2 (80); +2 → frame 4 (200): +120 ms, and the 5 ms offset is kept.
        assert_eq!(out[0].1, Time::from_ms(205));
        // Without video, the frame-based shift does nothing.
        assert!(plan(&lines, &BTreeSet::new(), &spec, None).is_empty());
    }

    #[test]
    fn scale_stretches_around_the_anchor_and_composes_with_an_offset() {
        let lines = vec![line(1, 1000, 2000, "A", false), line(2, 3000, 4000, "A", false)];
        let none = BTreeSet::new();
        // Scale ×2 with the anchor at 1 s: line 1 stays (the anchor does not move), line 2 moves away.
        let spec = ShiftSpec { scale: 2.0, anchor: Time::from_ms(1000), ..ShiftSpec::default() };
        let out = plan(&lines, &none, &spec, None);
        assert_eq!(out, vec![(1, Time::from_ms(1000), Time::from_ms(3000)), (2, Time::from_ms(5000), Time::from_ms(7000))]);
        // Scale + offset: it scales first and then shifts.
        let spec = ShiftSpec { scale: 0.5, anchor: Time(0), micros: 100_000, ..ShiftSpec::default() };
        let out = plan(&lines, &none, &spec, None);
        assert_eq!(out[0], (1, Time::from_ms(600), Time::from_ms(1100)));
        // The 23.976 → 25 fps step (×0.95904) shortens a 24 min episode by ≈ 59 s.
        let spec = ShiftSpec { scale: 23.976 / 25.0, ..ShiftSpec::default() };
        let long = vec![line(1, 1_440_000, 1_441_000, "A", false)];
        let moved = plan(&long, &none, &spec, None)[0].1;
        assert!((moved.0 - 1_381_017_600).abs() < 1_000, "{moved:?}");
    }

    #[test]
    fn two_point_sync_maps_both_references_exactly() {
        let (a1, a2) = (Time::from_ms(10_000), Time::from_ms(12_000));
        let (b1, b2) = (Time::from_ms(110_000), Time::from_ms(113_000));
        let (scale, micros) = sync_two_points(a1, a2, b1, b2).unwrap();
        assert!((scale - 1.01).abs() < 1e-9);
        let spec = ShiftSpec { scale, micros, anchor: a1, ..ShiftSpec::default() };
        let lines = vec![line(1, 10_000, 10_500, "A", false), line(2, 110_000, 110_500, "A", false)];
        let out = plan(&lines, &BTreeSet::new(), &spec, None);
        assert_eq!(out[0].1, a2);
        assert_eq!(out[1].1, b2);
        assert!(sync_two_points(a1, a2, a1, b2).is_none(), "dos puntos iguales no definen una recta");
        assert!(sync_two_points(a1, b2, b1, a2).is_none(), "una escala negativa no es válida");
    }

    #[test]
    fn difference_is_signed() {
        assert_eq!(difference(Time::from_ms(1500), Time::from_ms(1000)), 500_000);
        assert_eq!(difference(Time::from_ms(1000), Time::from_ms(1500)), -500_000);
    }

    #[test]
    fn signed_labels_are_explicit() {
        assert_eq!(format_signed(1_500_000), "+0:00:01.50");
        assert_eq!(format_signed(-200_000), "-0:00:00.20");
        assert_eq!(format_signed(0), "+0:00:00.00");
    }
}
