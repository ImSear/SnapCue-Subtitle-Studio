//! Direct-decoding player: a thread with an [`HwDecoder`] (D3D11VA or software) that delivers YUV frames
//! ([`YuvFrame`]) already ready for the GPU to convert. It replaces the FFMS2 → RGBA → texture path when the video is
//! SDR, not rotated and 4:2:0; the interface keeps asking for "the frame at instant T" and this thread serves it:
//!
//! - **While playing** it decodes in order and keeps a pair of frames ahead of the clock.
//! - **Paused** or after a jump, it does `seek` to the previous keyframe and decodes up to the exact frame.
//! - It keeps a history of a few frames: stepping back one frame (very common when editing) costs no `seek`.
//!
//! Times are the video's own PTS minus the first one, like those of FFMS2 (checked in the tests).

use crate::gpu_video::{YuvFormat, YuvFrame, YuvMatrix};
use searsub_hwdec::{ColorMatrix, HwDecoder, HwFrame, HwInfo, PixelFormat};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Frames kept behind the current one (stepping back without `seek`).
const HISTORY: usize = 6;
/// Frames ahead of the current one that are decoded while playing.
const LOOKAHEAD: usize = 2;
/// A forward jump larger than this is resolved with `seek` instead of decoding everything in between.
const JUMP_US: i64 = 1_500_000;
/// Margin when comparing a frame's PTS with the requested instant: the rounding to microseconds of FFmpeg and FFMS2
/// may differ by one, and a frame that starts 1 µs "after" the clock is already the one to show.
pub(crate) const TOLERANCE_US: i64 = 1_000;

struct Shared {
    target_us: AtomicI64,
    playing: AtomicBool,
    stop: AtomicBool,
    out: Mutex<Out>,
}

#[derive(Default)]
struct Out {
    frame: Option<Arc<YuvFrame>>,
    pts_us: i64,
    error: Option<String>,
}

/// YUV frame with its PTS.
#[derive(Clone)]
struct Held {
    pts_us: i64,
    frame: Arc<YuvFrame>,
}

pub struct HwPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    info: HwInfo,
}

impl HwPlayer {
    /// Is this video suitable for the direct player? Today: 4:2:0 at 8 or 10 bits without rotation (the caller decides about HDR).
    pub fn supports(info: &HwInfo) -> bool {
        info.rotation == 0 && matches!(info.pix_fmt.as_str(), "nv12" | "p010le" | "yuv420p" | "yuv420p10le")
    }

    pub fn open(path: &Path, prefer_hw: bool) -> Result<Self, String> {
        Self::open_at(path, prefer_hw, 0)
    }

    /// Opens with `start_us` as the first wanted instant: a decoder opened for a video that is paused somewhere in the
    /// middle must not publish frame 0 on its way there.
    pub fn open_at(path: &Path, prefer_hw: bool, start_us: i64) -> Result<Self, String> {
        let decoder = HwDecoder::open(path, prefer_hw).map_err(|e| e.to_string())?;
        let info = decoder.info();
        let shared = Arc::new(Shared {
            target_us: AtomicI64::new(start_us.max(0)),
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            out: Mutex::new(Out::default()),
        });
        let worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("searsub-hwplay".to_owned())
            .spawn(move || run(decoder, worker))
            .map_err(|e| e.to_string())?;
        Ok(Self { shared, thread: Some(thread), info })
    }

    pub fn info(&self) -> &HwInfo {
        &self.info
    }

    /// Instant whose frame is wanted (microseconds).
    pub fn set_target(&self, time_us: i64) {
        let previous = self.shared.target_us.swap(time_us.max(0), Ordering::AcqRel);
        if previous != time_us.max(0) {
            self.wake();
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if self.shared.playing.swap(playing, Ordering::AcqRel) != playing {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    /// Frame that matches the target if there is a new one compared with the last requested (`last_pts`), with its PTS.
    pub fn take_frame(&self, last_pts: Option<i64>) -> Option<(i64, Arc<YuvFrame>)> {
        let out = self.shared.out.try_lock().ok()?;
        let frame = out.frame.as_ref()?;
        (last_pts != Some(out.pts_us)).then(|| (out.pts_us, Arc::clone(frame)))
    }

    /// Last decoder error (consumed by the caller). On an error the interface goes back to the FFMS2 path.
    pub fn take_error(&self) -> Option<String> {
        self.shared.out.try_lock().ok().and_then(|mut out| out.error.take())
    }
}

impl Drop for HwPlayer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn to_yuv(frame: HwFrame) -> Held {
    let pts_us = frame.pts_us;
    Held {
        pts_us,
        frame: Arc::new(YuvFrame {
            format: match frame.format {
                PixelFormat::Nv12 => YuvFormat::Nv12,
                PixelFormat::P010 => YuvFormat::P010,
            },
            width: frame.width,
            height: frame.height,
            y: Arc::new(frame.y_plane),
            y_stride: frame.y_stride,
            uv: Arc::new(frame.uv_plane),
            uv_stride: frame.uv_stride,
            matrix: match frame.matrix {
                ColorMatrix::Bt601 => YuvMatrix::Bt601,
                ColorMatrix::Bt709 => YuvMatrix::Bt709,
                ColorMatrix::Bt2020 => YuvMatrix::Bt2020,
            },
            full_range: frame.full_range,
        }),
    }
}

/// Drops the oldest frames while more than [`HISTORY`] of them are before `pts_us`.
fn trim_before<T: HasPts>(history: &mut VecDeque<T>, pts_us: i64) {
    let mut behind = history.iter().filter(|h| h.pts() < pts_us).count();
    while behind > HISTORY {
        history.pop_front();
        behind -= 1;
    }
}

/// While decoding towards `target`: the frames that are at or before it (the target frame can only be known once a later
/// one arrives) are limited to the history plus the one being shown.
fn trim_history<T: HasPts>(history: &mut VecDeque<T>, target_us: i64) {
    let mut upto = history.iter().filter(|h| h.pts() <= target_us + TOLERANCE_US).count();
    while upto > HISTORY + 1 {
        history.pop_front();
        upto -= 1;
    }
}

trait HasPts {
    fn pts(&self) -> i64;
}

impl HasPts for Held {
    fn pts(&self) -> i64 {
        self.pts_us
    }
}

fn run(mut decoder: HwDecoder, shared: Arc<Shared>) {
    let mut history: VecDeque<Held> = VecDeque::new();
    let mut ended = false;
    let mut published: Option<i64> = None;
    let fail = |message: String| {
        if let Ok(mut out) = shared.out.lock() {
            out.error = Some(message);
        }
    };
    while !shared.stop.load(Ordering::Acquire) {
        let target = shared.target_us.load(Ordering::Acquire);
        let playing = shared.playing.load(Ordering::Acquire);

        // Does it need to jump? Backwards beyond the history, or forwards by more than `JUMP_US`.
        let reposition = match (history.front(), history.back()) {
            (Some(first), Some(last)) => target < first.pts_us || (!ended && target > last.pts_us + JUMP_US),
            _ => true,
        };
        if reposition {
            if let Err(e) = decoder.seek(target) {
                fail(format!("seek: {e}"));
                thread::park_timeout(Duration::from_millis(50));
                continue;
            }
            history.clear();
            ended = false;
        }

        // Decode until there is a frame AFTER the target (so that the current one is known) and, while playing,
        // one more pair ahead.
        let mut progressed = false;
        loop {
            let ahead = history.iter().filter(|h| h.pts_us > target + TOLERANCE_US).count();
            let wanted = if playing { 1 + LOOKAHEAD } else { 1 };
            if ahead >= wanted || ended || shared.stop.load(Ordering::Acquire) {
                break;
            }
            // A change of target midway is served before continuing to decode.
            if ahead >= 1 && shared.target_us.load(Ordering::Acquire) != target {
                break;
            }
            match decoder.next_frame() {
                Ok(Some(frame)) => {
                    history.push_back(to_yuv(frame));
                    // After a jump the decoder runs from the previous keyframe up to the target: the frames on the way
                    // are never shown, and in 4K each one is 12–25 MB. Only the history that stepping back can use stays.
                    trim_history(&mut history, target);
                    progressed = true;
                }
                Ok(None) => ended = true,
                Err(e) => {
                    fail(e.to_string());
                    ended = true;
                }
            }
        }
        let current = history.iter().rev().find(|h| h.pts_us <= target + TOLERANCE_US).or_else(|| history.front());
        if let Some(current) = current {
            if published != Some(current.pts_us) {
                if let Ok(mut out) = shared.out.lock() {
                    out.frame = Some(Arc::clone(&current.frame));
                    out.pts_us = current.pts_us;
                }
                published = Some(current.pts_us);
            }
        }
        // Bounded history: never more than HISTORY frames before the current one.
        let current_pts = published.unwrap_or(0);
        trim_before(&mut history, current_pts);
        if !progressed {
            thread::park_timeout(Duration::from_millis(if playing { 2 } else { 20 }));
        }
    }
}

