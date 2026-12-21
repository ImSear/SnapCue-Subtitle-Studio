//! CPU-only frame request planning for a decoder with a bounded picture cache.
//! All timestamps and durations are in microseconds, relative to the first PTS.
//! The caller owns the decoder, clocks and pixels. The planner never decodes images.
#![forbid(unsafe_code)]
/// Frames kept behind the current one (stepping back without `seek`).
pub const HISTORY: usize = 6;
/// Upper bound before applying the byte budget. Leave shared slots available
/// for the visible frame, the decoder and frames in flight on the renderer.
pub const REVERSE_WINDOW: usize = 26;
/// A forward jump larger than this is resolved with `seek` instead of decoding everything in between.
pub const JUMP_US: i64 = 1_500_000;
/// Margin when comparing a frame's PTS with the requested instant: the rounding to microseconds of FFmpeg and FFMS2
/// may differ by one, and a frame that starts 1 µs "after" the clock is already the one to show.
pub const TOLERANCE_US: i64 = 1_000;

/// Resident picture allowance. The decoder needs at least the visible picture
/// and its successor even when a single picture exceeds the requested budget.
/// Codec reference frames and surfaces held by the renderer are separate.
pub fn picture_budget(bytes: u64, picture_bytes: u64) -> usize {
    (bytes / picture_bytes.max(1)).clamp(2, (REVERSE_WINDOW + 2) as u64) as usize
}

/// Exact instants of subsequent editing steps, nearest first (from the video's timecodes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepHints {
    pub forward: Vec<i64>,
    pub backward: Vec<i64>,
}

impl StepHints {
    /// Sample actual timecodes. Return None from `at` outside the timeline.
    /// A zero delta represents an arbitrary seek, with large-step shortcuts available.
    pub fn indexed(
        number: usize,
        delta: i64,
        large_step: usize,
        at: impl Fn(usize) -> Option<i64>,
    ) -> Self {
        let step = if delta == 0 {
            large_step.max(1)
        } else {
            usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX)
        };
        let history = match delta {
            ..=-1 => REVERSE_WINDOW,
            0 => 2,
            _ => HISTORY,
        };
        let forward = (1..=2)
            .map_while(|k| at(number.checked_add(step.checked_mul(k)?)?))
            .collect();
        let backward = (1..=history)
            .map_while(|k| at(number.checked_sub(step.checked_mul(k)?)?))
            .collect();
        Self { forward, backward }
    }
}

/// An instant whose frame the player wants at hand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Want {
    pub time_us: i64,
    /// Worth a seek to get it. The others are only kept when decoding goes past them anyway.
    pub seek: bool,
}

/// Playback context. Only approximate adjacency uses the nominal frame duration.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub frame_us: i64,
    pub playing: bool,
    pub backwards: bool,
    pub settled: bool,
    pub budget: usize,
}
/// The instants to keep at hand around `target`, most important first, at most `budget` of them.
///
/// Playing: the current frame and the history behind it (the frames ahead are counted apart, in the decoder).
/// Paused: the current frame, the next one, one large step on each side (the side of the last move first), the history
/// for stepping back one frame, the second large step on each side, then what is kept when decoding goes past it: the
/// frame after the next large step, additional contiguous history and, moving
/// backwards, further steps back (a pass from a keyframe serves all those it crosses). The history, and the next frame
/// while moving back, are only worth a pass of their own once the user stopped (`settled`): a held key would start one
/// such pass per step.
pub fn collect_wants(out: &mut Vec<Want>, target: i64, hints: &StepHints, context: Window) {
    let Window {
        playing,
        backwards,
        settled,
        budget,
        frame_us,
    } = context;
    let frame = frame_us.clamp(1, i64::MAX / 32);
    let target = target.max(0);
    let budget = budget.min(REVERSE_WINDOW + 2);
    out.clear();
    let mut push = |time_us: i64, seek: bool| {
        let time_us = time_us.max(0);
        if out.len() < budget
            && !out
                .iter()
                .any(|w| w.time_us.abs_diff(time_us) <= TOLERANCE_US as u64)
        {
            out.push(Want { time_us, seek });
        }
    };
    push(target, true);
    if playing {
        // Keep the preceding picture for a single backward step. Deeper
        // editing history is filled when paused, not for every frame played.
        push(target - frame, false);
    } else {
        let (first, second) = if backwards {
            (&hints.backward, &hints.forward)
        } else {
            (&hints.forward, &hints.backward)
        };
        // Moving back, the next frame lies past what the passes back reach: it waits until the user stops.
        push(target.saturating_add(frame), settled || !backwards);
        for time in [first.first(), second.first()].into_iter().flatten() {
            push(*time, true);
        }
        for k in 1..=HISTORY as i64 {
            push(target - k * frame, settled);
        }
        for time in [first.get(1), second.get(1)].into_iter().flatten() {
            push(*time, true);
        }
        if backwards {
            // Holding a step back: the pass into the previous keyframe group starts while a few steps are still at hand.
            for (k, time) in hints
                .backward
                .iter()
                .take(REVERSE_WINDOW)
                .enumerate()
                .skip(2)
            {
                push(*time, k < 4);
            }
        }
        if let Some(next) = first.first() {
            push(next.saturating_add(frame), false);
            // Preserve the next sequential picture when returning from a large jump.
            push(target.saturating_add(2 * frame), false);
        }
        // Keep preceding pictures crossed on a reverse pass even without keyboard
        // hints (scrubbing and timeline seeks). Never seek for this extra history.
        let history = match (backwards, first.is_empty()) {
            (true, true) => budget.min(20),
            (false, true) => HISTORY,
            (_, false) => 2 * HISTORY,
        };
        for k in HISTORY + 1..=history {
            push(target - k as i64 * frame, false);
        }
    }
    out.truncate(budget);
}

/// Gather stepped destinations and start at most one additional reverse pass.
/// The callback answers whether a presentation interval is already resident.
pub fn step_wants(
    wanted: &mut Vec<Want>,
    target: i64,
    hints: &StepHints,
    delta: i64,
    keyframe: Option<i64>,
    budget: usize,
    mut present: impl FnMut(i64) -> bool,
) {
    let reverse = delta < 0;
    wanted.clear();
    wanted.push(Want {
        time_us: target,
        seek: true,
    });
    if budget == 0 {
        wanted.clear();
        return;
    }
    if budget > 1
        && (!reverse || budget > 2 || hints.backward.is_empty())
        && let Some(&next) = hints.forward.first()
    {
        wanted.push(Want {
            time_us: next,
            seek: !reverse,
        });
    }
    let depth = (budget - wanted.len())
        .min(REVERSE_WINDOW)
        .min(hints.backward.len());
    // Only refill when the next few targets are running out. Additional
    // frames encountered on the pass are retained without extra seeks.
    let mut refill = reverse;
    for (n, &time_us) in hints.backward.iter().take(depth).enumerate() {
        // Decode the preceding GOP while enough steps are still ready.
        // Aim at its last missing picture, capturing earlier targets on
        // the way. Seeking straight to the oldest would cross more GOPs.
        let seek = if refill && !present(time_us) {
            refill = false;
            let crossing = keyframe.is_some_and(|key| time_us < key);
            let lead = match delta {
                -1 if crossing => depth * 3 / 4,
                // A 10-bit UHD picture takes twice as much space.
                // Allow a full history of steps for the first refill.
                -1 => (depth * 2 / 5).max(HISTORY),
                // A distant step can alternate between the beginning
                // and the end of a GOP. Start the slower pass while the
                // short one is already cached, at most two steps ahead.
                _ if target.saturating_sub(time_us) > 2 * JUMP_US => 2,
                _ if crossing => (depth / 2).min(10),
                _ => 3,
            };
            n < lead.max(1)
        } else {
            false
        };
        wanted.push(Want { time_us, seek });
    }
}

/// Retry strictly earlier if the open GOP skipped the requested picture.
pub fn retry_before(seek: i64, first_pts: i64) -> Option<i64> {
    let late_by = first_pts.saturating_sub(seek);
    (seek > 0 && late_by > TOLERANCE_US).then(|| seek.saturating_sub(late_by.max(500_000)).max(0))
}
