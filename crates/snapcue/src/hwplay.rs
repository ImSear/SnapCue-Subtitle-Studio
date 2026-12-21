//! Direct-decoding player: a thread with an [`HwDecoder`] (D3D11VA or software) that delivers YUV frames
//! ([`YuvFrame`]) already ready for the GPU to convert. It replaces the FFMS2 → RGBA → texture path when the video is
//! SDR, not rotated and 4:2:0; the interface keeps asking for "the frame at instant T" and this thread serves it:
//!
//! - **While playing** it decodes in order and keeps a pair of frames ahead of the clock.
//! - **Paused** or after a jump, it does `seek` to the previous keyframe and decodes up to the exact frame.
//! - It keeps a few frames behind the current one: stepping back one frame (very common when editing) costs no `seek`.
//! - **Paused**, a normal seek prepares both directions. Stepping uses the real stride and direction of the
//!   command. A backward pass gathers more than one target while crossing the same group of pictures.
//!
//! Times are the video's own PTS minus the first one, like those of FFMS2 (checked in the tests).
//!
//! With a GPU decoder on the renderer's adapter the frames never go through RAM (zero copy, see
//! [`crate::gpu_share`]): each one is copied on the GPU into a shared slot texture that the renderer draws directly.
//! Software decoding, a renderer that cannot import, or any failure on the way keeps the RAM path.

use crate::gpu_share::{self, ShareTarget, SlotPool, SlotTextures, Verdict};
use crate::gpu_video::{YuvFormat, YuvFrame, YuvMatrix};
use snapcue_hwdec::{ColorMatrix, Decoded, HwDecoder, HwFrame, HwInfo, PixelFormat};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use snapcue_frame::{HISTORY, JUMP_US, Want, Window, collect_wants, step_wants};
#[cfg(test)]
use snapcue_frame::REVERSE_WINDOW;
pub use snapcue_frame::{StepHints, TOLERANCE_US};
/// Frames ahead of the current one that are decoded while playing.
const LOOKAHEAD: usize = 2;
/// Fourteen UHD 10-bit frames cover nearby steps, history and both large jumps.
const CACHE_BYTES: u64 = 336 << 20;
/// After this long without a new target the user has stopped moving: the background work may include passes that a
/// held key would abandon at every step.
const SETTLE: Duration = Duration::from_millis(250);
/// After this long without moving, the decoder goes back to just after the current frame, ready to play.
const IDLE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Edit {
    delta: i64,
    keyframe: Option<i64>,
    hints: StepHints,
}

struct Shared {
    target_us: AtomicI64,
    playing: AtomicBool,
    stop: AtomicBool,
    /// Frames still stay on the GPU (a failure turns it off while playing).
    zero_copy: AtomicBool,
    cache_mib: AtomicUsize,
    host_bytes: AtomicUsize,
    texture_bytes: AtomicUsize,
    steps: Mutex<Arc<Edit>>,
    out: Mutex<Out>,
}

#[derive(Default)]
struct Out {
    frame: Option<Arc<YuvFrame>>,
    pts_us: i64,
    error: Option<String>,
    ready: Vec<(i64, Weak<YuvFrame>)>,
}

impl Out {
    // The driver may block in a seek or a texture copy while the requested
    // picture is already in the cache. Index it without pinning any slots.
    fn index(&mut self, cache: &Cache) {
        self.ready.clear();
        self.ready.extend(cache.frames.iter()
            .filter(|h| h.covers(h.pts_us))
            .map(|h| (h.pts_us, Arc::downgrade(&h.frame))));
    }

    fn select_step(&mut self, target: i64) {
        // Only exact editor timecodes can take this shortcut. Unresolved
        // intervals and arbitrary seeks still go through the planner.
        let hit = self.ready.iter().rev()
            .find(|(pts, _)| pts.abs_diff(target) <= TOLERANCE_US as u64)
            .and_then(|(pts, frame)| frame.upgrade().map(|image| (*pts, image)));
        if let Some((pts, frame)) = hit {
            self.pts_us = pts;
            self.frame = Some(frame);
        } else if self.pts_us.abs_diff(target) > TOLERANCE_US as u64 {
            self.frame = None;
        }
    }
}

/// A decoded frame the player keeps. It is the frame shown at any instant of `[from_us, next_us)`: `next_us` is the PTS
/// of the frame after it, known once that one has been decoded (`last`: nothing comes after it).
#[derive(Clone)]
struct Held {
    pts_us: i64,
    /// Start of the span it is shown for: its PTS, or an earlier instant when no frame exists before it.
    from_us: i64,
    next_us: Option<i64>,
    last: bool,
    frame: Arc<YuvFrame>,
}

impl Held {
    fn new(pts_us: i64, frame: Arc<YuvFrame>) -> Self {
        Self { pts_us, from_us: pts_us, next_us: None, last: false, frame }
    }

    /// `true` when this is the frame on screen at `time_us`.
    fn covers(&self, time_us: i64) -> bool {
        self.from_us <= time_us + TOLERANCE_US && (self.last || self.next_us.is_some_and(|next| time_us + TOLERANCE_US < next))
    }
}

pub struct HwPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    info: HwInfo,
    progress: DecoderProgress,
}

/// Observe the decoder's own output against successive requested timestamps.
/// A low display refresh rate alone is not a reason to abandon acceleration.
#[derive(Default)]
struct DecoderProgress {
    last_request: Option<i64>,
    late_since: Option<i64>,
}

impl DecoderProgress {
    fn behind(&mut self, playing: bool, target: i64, delivered: Option<i64>) -> bool {
        let delta = self.last_request.replace(target).map(|prev| target.saturating_sub(prev));
        if !playing || !matches!(delta, Some(0..=250_000))
            || delivered.is_some_and(|pts| target.saturating_sub(pts) < 150_000)
        {
            self.late_since = None;
            return false;
        }
        // Require 1.5 s of advancing playback, ignoring a brief delay after opening or seeking.
        target.saturating_sub(*self.late_since.get_or_insert(target)) >= 1_500_000
    }
}

/// Zero copy of one player: where its frames are imported, and their format.
struct Sharing {
    textures: SlotTextures,
    format: YuvFormat,
}

/// Whether this decoder can hand its frames to `target` without copies (`None`, with the reason traced, if not).
fn sharing_for(decoder: &HwDecoder, info: &HwInfo, target: Option<Arc<ShareTarget>>) -> Option<Sharing> {
    let target = target?;
    let format = match info.pix_fmt.as_str() {
        "nv12" => Some(YuvFormat::Nv12),
        "p010le" => Some(YuvFormat::P010),
        _ => None,
    };
    let refused = if !info.hardware {
        Some("software decoding".to_owned())
    } else if decoder.adapter_luid() != Some(target.luid) {
        Some(format!("the decoder runs on another adapter ({:?})", decoder.adapter_luid()))
    } else if !format.is_some_and(|format| target.supports(format)) {
        Some(format!("the renderer cannot import {} frames", info.pix_fmt))
    } else if format.is_some_and(|format| gpu_share::verdict(format) == Verdict::Broken) {
        Some("an earlier check of shared frames failed".to_owned())
    } else {
        None
    };
    if std::env::var_os("SNAPCUE_TRACE").is_some() {
        match &refused {
            None => eprintln!("[video] zero copy on ({} {})", info.codec, info.pix_fmt),
            Some(reason) => eprintln!("[video] zero copy off: {reason}"),
        }
    }
    if refused.is_some() {
        return None;
    }
    Some(Sharing {
        textures: SlotTextures::new(target, SlotPool::new(snapcue_hwdec::MAX_SLOTS)),
        format: format?,
    })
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
        Self::open_sharing(path, prefer_hw, start_us, gpu_share::target())
    }

    /// Like [`Self::open_at`], handing frames to `target` without copies when possible (`None`: always through RAM).
    pub fn open_sharing(
        path: &Path,
        prefer_hw: bool,
        start_us: i64,
        target: Option<Arc<ShareTarget>>,
    ) -> Result<Self, String> {
        let luid = target.as_ref().map(|target| target.luid);
        let decoder = HwDecoder::open_on(path, prefer_hw, luid).map_err(|e| e.to_string())?;
        let info = decoder.info();
        let sharing = sharing_for(&decoder, &info, target);
        let shared = Arc::new(Shared {
            target_us: AtomicI64::new(start_us.max(0)),
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            zero_copy: AtomicBool::new(sharing.is_some()),
            cache_mib: AtomicUsize::new(336),
            host_bytes: AtomicUsize::new(0),
            texture_bytes: AtomicUsize::new(0),
            steps: Mutex::new(Arc::default()),
            out: Mutex::new(Out::default()),
        });
        let worker = Arc::clone(&shared);
        let shape = Shape::of(&info);
        let thread = thread::Builder::new()
            .name("snapcue-hwplay".to_owned())
            .spawn(move || run(decoder, worker, sharing, shape))
            .map_err(|e| e.to_string())?;
        Ok(Self { shared, thread: Some(thread), info, progress: DecoderProgress::default() })
    }

    pub fn info(&self) -> &HwInfo {
        &self.info
    }

    /// The frames stay on the GPU (zero copy).
    pub(crate) fn set_memory_budget(&self, mib: usize) {
        if self.shared.cache_mib.swap(mib, Ordering::Relaxed) != mib {
            self.wake();
        }
    }

    pub(crate) fn cache_usage(&self) -> (usize, usize) {
        (self.shared.host_bytes.load(Ordering::Relaxed),
         self.shared.texture_bytes.load(Ordering::Relaxed))
    }

    pub fn zero_copy(&self) -> bool {
        self.shared.zero_copy.load(Ordering::Acquire)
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

    /// Publish the destination together with its neighbours. A wake between
    /// the two used to start a seek using the previous target's hints.
    pub(crate) fn set_paused(&self, time_us: i64, delta: i64, keyframe: Option<i64>, hints: StepHints) {
        let mut ready = false;
        if let Ok(mut edit) = self.shared.steps.lock() {
            *edit = Arc::new(Edit { delta, keyframe, hints });
            self.shared.target_us.store(time_us.max(0), Ordering::Release);
            self.shared.playing.store(false, Ordering::Release);
            if delta != 0 && let Ok(mut out) = self.shared.out.lock() {
                out.select_step(time_us.max(0));
                ready = out.frame.is_some();
            }
        }
        self.wake();
        if ready {
            snapcue_contracts::wake::wake();
        }
    }

    /// Where the large steps would land from the current frame.
    pub fn set_steps(&self, hints: StepHints) {
        let changed = match self.shared.steps.lock() {
            Ok(mut steps) if steps.hints != hints || steps.delta != 0 => {
                *steps = Arc::new(Edit { hints, ..Edit::default() });
                true
            }
            _ => false,
        };
        if changed {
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
        let out = self.shared.out.lock().ok()?;
        let frame = out.frame.as_ref()?;
        (last_pts != Some(out.pts_us)).then(|| (out.pts_us, Arc::clone(frame)))
    }

    /// Last decoder error (consumed by the caller). On an error the interface goes back to the FFMS2 path.
    pub fn take_error(&self) -> Option<String> {
        self.shared.out.lock().ok().and_then(|mut out| out.error.take())
    }

    pub(crate) fn falling_behind(&mut self) -> bool {
        let target = self.shared.target_us.load(Ordering::Acquire);
        let playing = self.shared.playing.load(Ordering::Acquire);
        let delivered = self.shared.out.lock().ok().and_then(|out| out.frame.as_ref().map(|_| out.pts_us));
        self.progress.behind(playing, target, delivered)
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
    Held::new(
        pts_us,
        Arc::new(YuvFrame {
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
            matrix: yuv_matrix(frame.matrix),
            full_range: frame.full_range,
            gpu: None,
        }),
    )
}

fn yuv_matrix(matrix: ColorMatrix) -> YuvMatrix {
    match matrix {
        ColorMatrix::Bt601 => YuvMatrix::Bt601,
        ColorMatrix::Bt709 => YuvMatrix::Bt709,
        ColorMatrix::Bt2020 => YuvMatrix::Bt2020,
    }
}

fn trace(message: impl FnOnce() -> String) {
    if std::env::var_os("SNAPCUE_TRACE").is_some() {
        eprintln!("[video] {}", message());
    }
}

/// Next frame of the decoder: left on the GPU when the player shares its frames, else in RAM. Any failure of the
/// shared path turns it off for this player (`sharing` becomes `None`) and the frame still arrives, through RAM.
fn next_held(decoder: &mut HwDecoder, sharing: &mut Option<Sharing>) -> Result<Option<Held>, String> {
    let Some(share) = sharing.as_mut() else {
        return decoder.next_frame().map(|frame| frame.map(to_yuv)).map_err(|e| e.to_string());
    };
    let pool = Arc::clone(share.textures.pool());
    // With every slot busy (frames kept for stepping back, on screen…) this frame goes through RAM.
    let slot = pool.acquire();
    let check = slot.is_some() && gpu_share::verdict(share.format) == Verdict::Unknown;
    let decoded = match decoder.next_frame_to(slot, check) {
        Ok(Some(decoded)) => decoded,
        other => {
            if let Some(slot) = slot {
                pool.release(slot);
            }
            return other.map(|_| None).map_err(|e| e.to_string());
        }
    };
    let Decoded { pts_us, width, height, matrix, full_range, gpu, ram, gpu_error, .. } = decoded;
    let Some(gpu) = gpu else {
        if let Some(slot) = slot {
            pool.release(slot);
        }
        if let Some(reason) = gpu_error {
            trace(|| format!("zero copy off: the copy to the shared slot failed: {reason}"));
            *sharing = None;
        }
        return Ok(ram.map(to_yuv));
    };
    let format = share.format;
    let size = (gpu.texture_width, gpu.texture_height);
    let surface = match share.textures.surface(gpu.slot, gpu.generation, (gpu.handle_y, gpu.handle_uv), format, size) {
        Ok(surface) => surface,
        Err(reason) => {
            pool.release(gpu.slot);
            trace(|| format!("zero copy off: {reason}"));
            *sharing = None;
            // The frame only exists in the slot: decode it again, through RAM.
            return match ram {
                Some(ram) => Ok(Some(to_yuv(ram))),
                None => {
                    decoder.seek(pts_us).map_err(|e| e.to_string())?;
                    decoder.next_frame().map(|frame| frame.map(to_yuv)).map_err(|e| e.to_string())
                }
            };
        }
    };
    let held = Held::new(
        pts_us,
        Arc::new(YuvFrame {
            format,
            width,
            height,
            y: Arc::default(),
            y_stride: 0,
            uv: Arc::default(),
            uv_stride: 0,
            matrix: yuv_matrix(matrix),
            full_range,
            gpu: Some(surface),
        }),
    );
    if check {
        let target = Arc::clone(share.textures.target());
        let ram = ram.map(to_yuv);
        let same = ram.as_ref().and_then(|ram| same_picture(&target, &held.frame, &ram.frame));
        let good = same == Some(true);
        gpu_share::set_verdict(format, if good { Verdict::Good } else { Verdict::Broken });
        trace(|| match same {
            Some(true) => format!("shared {format:?} frames checked: same picture as through RAM"),
            Some(false) => format!("zero copy off: shared {format:?} frames differ from the RAM copy"),
            None => format!("zero copy off: shared {format:?} frames could not be read back"),
        });
        if !good {
            *sharing = None;
            return Ok(ram);
        }
    }
    Ok(Some(held))
}

/// Draws the shared frame and its RAM copy with the renderer and compares them: a driver that imports the texture
/// with another layout shows a scrambled picture. `None` if they could not be drawn.
fn same_picture(target: &ShareTarget, shared: &YuvFrame, ram: &YuvFrame) -> Option<bool> {
    let a = crate::gpu_video::render_rgba(&target.device, &target.queue, shared)?;
    let b = crate::gpu_video::render_rgba(&target.device, &target.queue, ram)?;
    let worst = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max()?;
    Some(a.len() == b.len() && worst <= 2)
}

/// What the player needs to know about the video to plan: the length of a frame and the size of a decoded one.
#[derive(Debug, Clone, Copy)]
struct Shape {
    frame_us: i64,
    frame_bytes: u64,
}

impl Shape {
    fn of(info: &HwInfo) -> Self {
        let frame_us = if info.fps > 0.0 { (1e6 / info.fps).round() as i64 } else { 40_000 };
        let bytes_per_sample = if matches!(info.pix_fmt.as_str(), "p010le" | "yuv420p10le") { 2 } else { 1 };
        let frame_bytes = info.width as u64 * info.height as u64 * 3 / 2 * bytes_per_sample;
        Self { frame_us: frame_us.max(1), frame_bytes: frame_bytes.max(1) }
    }

    /// How many wanted instants fit in [`CACHE_BYTES`] (never fewer than the essential ones).
    fn budget(self) -> usize {
        snapcue_frame::picture_budget(CACHE_BYTES, self.frame_bytes)
    }
}

#[cfg(test)]
fn wants(target: i64, playing: bool, hints: &StepHints, shape: Shape, backwards: bool, settled: bool, budget: usize) -> Vec<Want> {
    let mut wanted = Vec::new();
    collect_wants(&mut wanted, target, hints, Window { frame_us: shape.frame_us, playing, backwards, settled, budget });
    wanted
}

/// The frames the player holds, sorted by PTS.
#[derive(Default)]
struct Cache {
    frames: Vec<Held>,
}

impl Cache {
    fn covering(&self, time_us: i64) -> Option<&Held> {
        self.frames.iter().rev().find(|held| held.covers(time_us))
    }

    fn position(&self, pts_us: i64) -> Result<usize, usize> {
        self.frames.binary_search_by_key(&pts_us, |held| held.pts_us)
    }

    /// Records that the frame after `pts_us` starts at `next_us`.
    fn link(&mut self, pts_us: i64, next_us: i64) {
        if let Ok(index) = self.position(pts_us) {
            self.frames[index].next_us.get_or_insert(next_us);
        }
    }

    fn mark_last(&mut self, pts_us: i64) {
        if let Ok(index) = self.position(pts_us) {
            self.frames[index].last = true;
        }
    }

    /// Adds a decoded frame (a frame decoded again keeps the copy already held).
    fn insert(&mut self, held: Held) {
        match self.position(held.pts_us) {
            Ok(index) => {
                let kept = &mut self.frames[index];
                kept.from_us = kept.from_us.min(held.from_us);
                kept.next_us = kept.next_us.or(held.next_us);
                kept.last |= held.last;
            }
            Err(index) => self.frames.insert(index, held),
        }
    }

    /// PTS and successor of the last frame of the run that starts with the one covering `time_us` and follows it
    /// without gaps.
    fn run_end(&self, time_us: i64) -> Option<(i64, Option<i64>)> {
        let mut index = self.frames.iter().rposition(|held| held.covers(time_us))?;
        while let (Some(next_us), Some(next)) = (self.frames[index].next_us, self.frames.get(index + 1)) {
            if next.pts_us != next_us {
                break;
            }
            index += 1;
        }
        Some((self.frames[index].pts_us, self.frames[index].next_us))
    }

    /// Frames after `time_us` that follow the one covering it without a gap.
    fn ahead_of(&self, time_us: i64) -> usize {
        let Some(mut index) = self.frames.iter().rposition(|held| held.covers(time_us)) else {
            return 0;
        };
        let mut count = 0;
        while let (Some(next_us), Some(next)) = (self.frames[index].next_us, self.frames.get(index + 1)) {
            if next.pts_us != next_us {
                break;
            }
            count += 1;
            index += 1;
        }
        count
    }

    /// Keeps the frames that cover a wanted instant, the first `ahead` ones after the current frame, and `newest` (the
    /// last decoded frame: what follows it is not known yet).
    fn retain(&mut self, wants: &[Want], target: i64, ahead: usize, newest: Option<i64>) {
        let first_ahead = self.frames.iter().position(|held| held.pts_us > target + TOLERANCE_US);
        let mut index = 0;
        self.frames.retain(|held| {
            let position = index;
            index += 1;
            Some(held.pts_us) == newest
                || wants.iter().any(|want| held.covers(want.time_us))
                || first_ahead.is_some_and(|first| position >= first && position < first + ahead)
        });
    }
}

/// What the decoder does next.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Move {
    /// Decode the next frame in order.
    Decode,
    /// Jump to the frame shown at this instant and decode from there, on to `through` however far that is;
    /// `from_keyframe`: the frames from the keyframe before it on are delivered too (a pass backwards keeps those it
    /// wants on the way).
    Seek { time_us: i64, from_keyframe: bool, through: i64 },
    /// Everything wanted is at hand.
    Rest,
}

/// Where the decoder stands: the PTS of the last frame it delivered (`None` right after a seek: the next frame is the
/// one at the seek target, or its keyframe), the target of the pass a seek started (decoding goes on towards it however
/// far the keyframe was) and whether the stream ended.
#[derive(Debug, Clone, Copy, Default)]
struct Cursor {
    pts_us: Option<i64>,
    after_seek: Option<i64>,
    pass_to: Option<i64>,
    ended: bool,
}

/// The next move: towards the most important wanted instant that is not at hand, the frames ahead while playing, or,
/// once everything is at hand and the user stopped, back to just after the current frame (so that pressing play does not
/// start with a seek).
///
/// `gather`: delivering a frame is cheap (it stays on the GPU), so passes backwards start at the keyframe and keep what
/// they cross; through RAM each delivered frame is a 12–25 MB copy and passes only deliver from their target on.
fn next_move(
    cache: &Cache,
    wants: &[Want],
    target: i64,
    ahead: usize,
    cursor: Cursor,
    idle: bool,
    backwards: bool,
    gather: bool,
) -> Move {
    if cursor.after_seek.is_some() {
        return Move::Decode;
    }
    let missing = wants.iter().find(|want| want.seek && cache.covering(want.time_us).is_none());
    let goal = match missing {
        Some(want) => want.time_us,
        None => {
            let run_end = cache.run_end(target);
            if ahead > 0 {
                if cursor.ended || cache.ahead_of(target) >= ahead {
                    return Move::Rest;
                }
                match run_end {
                    Some((pts, next)) => next.unwrap_or(pts + 1),
                    None => target,
                }
            } else {
                let away = match (cursor.pts_us, run_end) {
                    (Some(pts), Some((end, _))) => pts > end || pts < target - JUMP_US,
                    _ => true,
                };
                if idle && away && !cursor.ended {
                    return Move::Seek { time_us: target, from_keyframe: false, through: target };
                }
                return Move::Rest;
            }
        }
    };
    let reachable = match cursor.pts_us {
        // Past the end nothing more comes.
        Some(_) if cursor.ended => false,
        Some(pts) => {
            pts <= goal + TOLERANCE_US && (goal - pts <= JUMP_US || cursor.pass_to.is_some_and(|to| goal <= to + TOLERANCE_US))
        }
        None => false,
    };
    if reachable {
        return Move::Decode;
    }
    if goal < target {
        // Behind: one pass from the earliest missing instant behind the current frame resolves all of them, and keeps
        // what it wants of the frames from the keyframe on.
        let earliest = wants
            .iter()
            .filter(|want| want.seek && want.time_us < target && cache.covering(want.time_us).is_none())
            .map(|want| want.time_us)
            .min()
            .unwrap_or(goal);
        // A distant step can be many GOPs away. Finish the nearest goal
        // first and leave unrelated groups to their own indexed seeks.
        let start = if goal - earliest > JUMP_US { goal } else { earliest };
        Move::Seek { time_us: start, from_keyframe: gather, through: goal }
    } else {
        // The current frame itself while moving back: its keyframe's frames refill the history and the steps back.
        Move::Seek { time_us: goal, from_keyframe: gather && goal == target && backwards, through: goal }
    }
}

/// The player's memory and decisions, apart from the decoder (so they can be tested with a made-up stream).
struct Planner {
    cache: Cache,
    cursor: Cursor,
    last_target: Option<i64>,
    adjacent_reverse: bool,
    backwards: bool,
    step_delta: i64,
    keyframe: Option<i64>,
    step_wants: Vec<Want>,
    sparse: Option<(i64, i64)>,
    paused: bool,
    /// Delivered frames stay on the GPU (see [`next_move`]).
    gather: bool,
    shape: Shape,
    budget: usize,
}

impl Planner {
    fn new(shape: Shape) -> Self {
        Self {
            cache: Cache::default(),
            cursor: Cursor::default(),
            last_target: None,
            adjacent_reverse: false,
            backwards: false,
            step_delta: 0,
            keyframe: None,
            step_wants: Vec::new(),
            sparse: None,
            paused: false,
            gather: true,
            shape,
            budget: shape.budget(),
        }
    }

    /// Notes the wanted instant; `true` when it moved.
    fn aim(&mut self, target: i64) -> bool {
        let moved = self.last_target.is_some_and(|previous| previous != target);
        if let Some(previous) = self.last_target.filter(|_| moved) {
            self.backwards = target < previous;
            self.adjacent_reverse = self.backwards && previous.saturating_sub(target) <= self.shape.frame_us + TOLERANCE_US;
        }
        self.last_target = Some(target);
        moved
    }

    /// Drops what is not wanted any more and decides the next move. `still`: how long the target has not moved.
    fn plan(&mut self, target: i64, playing: bool, hints: &StepHints, still: Duration) -> Move {
        self.paused = !playing;
        if !playing && self.step_delta != 0 {
            return self.plan_step(target, hints);
        }
        let wanted = &mut self.step_wants;
        collect_wants(wanted, target, hints, Window {
            frame_us: self.shape.frame_us, playing, backwards: self.backwards, settled: still >= SETTLE, budget: self.budget,
        });
        // A timeline drag has no fixed stride. Only refill for adjacent
        // reverse movement with a cache hit, never for a random jump.
        if !playing && self.adjacent_reverse && still < SETTLE && hints.backward.is_empty()
            && self.cache.covering(target).is_some()
            && let Some(missing) = wanted.iter_mut().filter(|w| w.time_us < target)
                .take(HISTORY).find(|w| self.cache.covering(w.time_us).is_none()) {
            missing.seek = true;
        }
        // A drag must not copy twenty intermediate UHD surfaces just because
        // the last two arbitrary positions happened to be in reverse order.
        if !playing && self.backwards && !self.adjacent_reverse && hints.backward.is_empty() && still < SETTLE {
            wanted.retain(|w| w.time_us == target || w.time_us.abs_diff(target) <= self.shape.frame_us as u64 * 2);
        }
        let ahead = if playing { (1 + LOOKAHEAD).min(self.budget - 1) } else { 0 };
        if playing && ahead + wanted.len() > self.budget {
            wanted.truncate(1);
        }
        self.cache.retain(wanted, target, ahead, self.cursor.pts_us);
        next_move(&self.cache, wanted, target, ahead, self.cursor, still >= IDLE, self.backwards, self.gather)
    }

    /// Stick to the stride the editor requested. In particular, sliding a
    /// pair of distant jump targets along with every one-frame move would
    /// invalidate both targets and force a whole GOP to be decoded again.
    fn plan_step(&mut self, target: i64, hints: &StepHints) -> Move {
        let reverse = self.step_delta < 0;
        let wanted = &mut self.step_wants;
        step_wants(wanted, target, hints, self.step_delta, self.keyframe, self.budget,
            |time| self.cache.covering(time).is_some());
        self.cache.retain(wanted, target, 0, self.cursor.pts_us);
        // The span filter can gather frames even when the renderer needs
        // RAM. Only the selected pictures cross the device boundary.
        next_move(&self.cache, wanted, target, 0, self.cursor, false, reverse, true)
    }

    fn trim_paused(&mut self, target: i64, hints: &StepHints) {
        let current = self.cache.covering(target).map(|h| h.pts_us);
        let Some(at) = current.and_then(|t| self.cache.position(t).ok()) else { return };
        let mut i = 0usize;
        self.cache.frames.retain(|h| {
            let index = i;
            i += 1;
            index >= at.saturating_sub(1) && index <= at + 1 ||
            self.cursor.pts_us == Some(h.pts_us) ||
            [hints.forward.first(), hints.backward.first()].into_iter().flatten().any(|&t| h.covers(t))
        });
    }

    fn useful_span(&self, pts: i64, next: Option<i64>) -> bool {
        let from = self.cursor.after_seek.map_or(pts, |seek| pts.min(seek));
        self.step_wants.iter().any(|want| {
            let time = want.time_us + TOLERANCE_US;
            time >= from && next.is_none_or(|end| time < end)
                && self.cache.covering(want.time_us).is_none()
        })
    }

    fn current(&self, target: i64) -> Option<&Held> {
        self.cache.covering(target)
    }

    fn seeked(&mut self, time_us: i64, through: i64) {
        self.sparse = None;
        self.cursor = Cursor { pts_us: None, after_seek: Some(time_us), pass_to: Some(through.max(time_us)), ended: false };
    }

    fn decoded(&mut self, mut frame: Held) {
        if let Some(seek_us) = self.cursor.after_seek {
            // No frame before the seek target (the very start): this one is shown from there.
            frame.from_us = frame.from_us.min(seek_us);
        }
        self.advanced(frame.pts_us);
        self.cache.insert(frame);
    }

    fn advanced(&mut self, pts_us: i64) {
        if let Some(previous) = self.cursor.pts_us {
            self.cache.link(previous, pts_us);
        }
        let pass_to = self.cursor.pass_to.filter(|to| pts_us < *to - TOLERANCE_US);
        self.cursor = Cursor { pts_us: Some(pts_us), after_seek: None, pass_to, ended: false };
    }

    /// Resolve at most one picture before checking for a new command.
    /// False means a seek yielded no frames and needs a delayed retry.
    fn decode_one(&mut self, decoder: &mut HwDecoder, sharing: &mut Option<Sharing>) -> Result<bool, String> {
        // A reverse pass can span a whole GOP. Check presentation bounds
        // before a D3D copy or a 12–25 MB readback. Consecutive forward
        // frames already use the cheap sequential path.
        let mut span = None;
        // A timeline seek also needs the open-GOP retry. Otherwise the first
        // decodable image after the requested one can mask the missing PTS.
        if self.paused && (self.step_delta != 1 || self.cursor.pass_to.is_some()) {
            let Some((pts, next)) = decoder.peek_span().map_err(|e| e.to_string())? else {
                return Ok(self.ended());
            };
            // A DTS-based seek can land at an open GOP whose first
            // displayable PTS is too late. Back up until we bracket the
            // target. The retry always moves towards zero.
            if let Some(seek) = self.cursor.after_seek
                && let Some(earlier) = snapcue_frame::retry_before(seek, pts)
            {
                decoder.seek_from_keyframe(earlier).map_err(|e| format!("seek: {e}"))?;
                self.seeked(earlier, self.cursor.pass_to.unwrap_or(seek));
                return Ok(true);
            }
            if let Some((through, _)) = self.sparse {
                // Never let an omitted B picture extend a cached interval.
                // Unusual VFR gaps or a changed goal retry on the ordinary path.
                if let Some(want) = self.step_wants.iter().find(|w| {
                    let time = w.time_us.saturating_add(TOLERANCE_US);
                    time >= pts && next.is_none_or(|end| time < end)
                        && self.cache.covering(w.time_us).is_none()
                        && (pts.abs_diff(w.time_us) > TOLERANCE_US as u64 ||
                            (pts < through && next.is_none_or(|end| end - pts > 2 * self.shape.frame_us)))
                }) {
                    let goal = want.time_us;
                    decoder.seek_from_keyframe(goal).map_err(|e| format!("seek: {e}"))?;
                    self.seeked(goal, through);
                    return Ok(true);
                }
                if pts >= through.saturating_sub(TOLERANCE_US) {
                    self.sparse = None;
                }
            }
            if !self.useful_span(pts, next) {
                decoder.discard_peeked();
                self.advanced(pts);
                return Ok(true);
            }
            span = Some((pts, next));
        }
        let Some(mut frame) = next_held(decoder, sharing)? else {
            return Ok(self.ended());
        };
        if let Some((pts, next)) = span.filter(|(pts, _)| *pts == frame.pts_us) {
            frame.next_us = next.filter(|end| *end > pts);
            frame.last = next.is_none();
        }
        self.decoded(frame);
        Ok(true)
    }

    /// The decoder has nothing more; `false` when not even one frame came after a seek.
    fn ended(&mut self) -> bool {
        if let Some(last) = self.cursor.pts_us {
            self.cache.mark_last(last);
        }
        self.cursor.ended = true;
        !(self.cursor.after_seek.take().is_some() && self.cursor.pts_us.is_none())
    }
}

fn run(mut decoder: HwDecoder, shared: Arc<Shared>, mut sharing: Option<Sharing>, shape: Shape) {
    let mut planner = Planner::new(shape);
    planner.gather = sharing.is_some();
    let mut moved_at = Instant::now();
    let mut last_trim = moved_at;
    let mut was_playing = false;
    let tracing = std::env::var_os("SNAPCUE_TRACE_STEPS").is_some();
    let epoch = moved_at;
    const PAUSED_TRIM: Duration = Duration::from_secs(3);
    let fail = |message: String| {
        if let Ok(mut out) = shared.out.lock() {
            out.error = Some(message);
        }
        snapcue_contracts::wake::wake();
    };
    while !shared.stop.load(Ordering::Acquire) {
        let playing = shared.playing.load(Ordering::Acquire);
        let (target, edit) = if playing {
            (shared.target_us.load(Ordering::Acquire), None)
        } else {
            let steps = shared.steps.lock().unwrap_or_else(|e| e.into_inner());
            (shared.target_us.load(Ordering::Acquire), Some(Arc::clone(&steps)))
        };
        if planner.aim(target) || playing != was_playing {
            moved_at = Instant::now();
        }
        was_playing = playing;
        let still = moved_at.elapsed();
        let limit = (shared.cache_mib.load(Ordering::Relaxed) as u64) << 20;
        planner.budget = snapcue_frame::picture_budget(limit.min(CACHE_BYTES), shape.frame_bytes);
        planner.step_delta = edit.as_ref().map_or(0, |e| e.delta);
        planner.keyframe = edit.as_ref().and_then(|e| e.keyframe);
        let empty = StepHints::default();
        let hints = edit.as_ref().map_or(&empty, |e| &e.hints);
        if planner.sparse.is_some_and(|(_, delta)| playing || planner.step_delta != delta) {
            // A new direction needs a contiguous decoder cursor again.
            planner.sparse = None;
            planner.cursor = Cursor::default();
        }
        let next = planner.plan(target, playing, hints, still);
        if tracing && next != Move::Decode {
            eprintln!("[navigation] t={:.0} target={target} cursor={:?} plan={next:?} cache={}",
                epoch.elapsed().as_secs_f64()*1000., planner.cursor.pts_us, planner.cache.frames.len());
        }

        // Refresh the index only after a retained picture or before waiting
        // or seeking. No pixel copies or decoder calls under the lock.
        let refresh = !playing && (next != Move::Decode
            || planner.cursor.pts_us.is_some_and(|pts| planner.cache.position(pts).is_ok()));
        let current = planner.current(target);
        if (refresh || current.is_some()) && let Ok(mut out) = shared.out.lock() {
            if refresh {
                out.index(&planner.cache);
            }
            // A newer step may already have selected its picture on the UI thread.
            if let Some(current) = current
                && (out.frame.is_none() || out.pts_us != current.pts_us)
                && (shared.target_us.load(Ordering::Acquire) == target
                    || (playing && shared.playing.load(Ordering::Acquire)))
            {
                out.frame = Some(Arc::clone(&current.frame));
                out.pts_us = current.pts_us;
                drop(out);
                snapcue_contracts::wake::wake();
            }
        }

        match next {
            Move::Rest => {
                // Paused: look again when the user has stopped (the history may be worth a pass then) and when the
                // decoder may go back to just after the current frame.
                // Every change to target, playback, hints or stop unparks this thread. Once
                // read-ahead is satisfied there is no clock to poll on the decoder thread.
                // Keep a short contiguous run plus both adjacent editing targets after a pause.
                // Never evict during a sequence of keystrokes or while a seek is in flight.
                let uhd = shape.frame_bytes >= 10 << 20;
                if uhd && !playing && still >= PAUSED_TRIM {
                    planner.trim_paused(target, hints);
                    if let Ok(mut out) = shared.out.lock() { out.index(&planner.cache); }
                }
                // After a burst, free surplus slots as soon as the seek has
                // settled. Keep the actual frames and a spare for the decoder.
                let over_budget = sharing.as_ref().is_some_and(|s| s.textures.allocated() > planner.budget + 1);
                if over_budget || (uhd && ((!playing && still >= SETTLE) || (playing && last_trim.elapsed() >= IDLE))) {
                    if let Some(s) = &mut sharing {
                        let keep = if playing { 8 } else if still >= PAUSED_TRIM { 3 } else { planner.cache.frames.len() + 1 };
                        s.textures.trim_idle(keep.min(planner.budget), &mut decoder);
                    }
                    last_trim = Instant::now();
                }
                let host = planner.cache.frames.iter().map(|h| h.frame.y.len() + h.frame.uv.len()).sum();
                let slots = sharing.as_ref().map_or(0, |s| s.textures.allocated());
                shared.host_bytes.store(host, Ordering::Relaxed);
                shared.texture_bytes.store(slots * shape.frame_bytes as usize, Ordering::Relaxed);
                if uhd && !playing && still < PAUSED_TRIM && (planner.step_delta != 0 || still >= IDLE) {
                    let deadline = if still < SETTLE { SETTLE } else { PAUSED_TRIM };
                    thread::park_timeout(deadline - still);
                    continue;
                }
                if playing || planner.step_delta != 0 || still >= IDLE {
                    thread::park();
                    continue;
                }
                let wait = if still < SETTLE {
                    SETTLE - still + Duration::from_millis(1)
                } else {
                    IDLE - still + Duration::from_millis(1)
                };
                thread::park_timeout(wait);
            }
            Move::Seek { time_us, from_keyframe, through } => match if from_keyframe {
                decoder.seek_from_keyframe(time_us)
            } else {
                decoder.seek(time_us)
            } {
                Ok(()) => {
                    planner.seeked(time_us, through);
                    if from_keyframe && planner.step_delta < 0 && through > 0 {
                        let mut pts = [0i64; 32];
                        let n = planner.step_wants.len().min(pts.len());
                        for (point, want) in pts.iter_mut().zip(&planner.step_wants) {
                            *point = want.time_us;
                        }
                        if decoder.sparse_targets(&pts[..n], through) {
                            planner.sparse = Some((through, planner.step_delta));
                        }
                    }
                }
                Err(e) => {
                    fail(format!("seek: {e}"));
                    thread::park_timeout(Duration::from_millis(50));
                }
            },
            Move::Decode => {
                // A keyframe pass can span hundreds of disposable pictures. Until
                // the next wanted span, avoid rebuilding and pruning the exact
                // same window on every packet. Check for cancellation each time.
                let result = loop {
                    let result = planner.decode_one(&mut decoder, &mut sharing);
                    if playing || planner.cursor.ended || !matches!(result, Ok(true))
                        || planner.cursor.pass_to.is_none()
                        || planner.cursor.pts_us.is_none_or(|pts| planner.cache.position(pts).is_ok())
                        || shared.stop.load(Ordering::Acquire)
                        || shared.playing.load(Ordering::Acquire)
                        || shared.target_us.load(Ordering::Acquire) != target
                    {
                        break result;
                    }
                };
                if sharing.is_none() {
                    shared.zero_copy.store(false, Ordering::Release);
                    planner.gather = false;
                }
                match result {
                    Ok(true) => {}
                    Ok(false) => thread::park_timeout(Duration::from_millis(50)),
                    Err(e) => {
                        fail(e);
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_watchdog_ignores_pauses_and_seeks_and_requires_sustained_lag() {
        let mut progress = DecoderProgress::default();
        for target in (0..2_000_000).step_by(20_000) {
            assert!(!progress.behind(true, target, Some(target - 20_000)));
        }
        assert!(!progress.behind(true, 9_000_000, Some(0)));
        for _ in 0..300 {
            assert!(!progress.behind(true, 9_000_000, None));
        }
        assert!(!progress.behind(false, 9_000_000, None));
        for t in (0..1_500_000).step_by(50_000) {
            assert!(!progress.behind(true, 9_000_000+t, None));
        }
        assert!(progress.behind(true, 10_500_000, None));
        assert!(!progress.behind(true, 10_550_000, Some(10_550_000)));
        assert!(!progress.behind(true, 10_600_000, Some(0)));
        assert!(!progress.behind(true, 1_000_000, Some(0)));
    }

    #[test]
    fn playback_keeps_the_previous_picture_and_rebuilds_edit_history_on_pause() {
        let playing = wants(500 * FRAME, true, &StepHints::default(), shape_4k(), false, true, 14);
        assert_eq!(playing.len(), 2);
        assert_eq!(playing[1].time_us, 499 * FRAME);
        let paused = wants(500 * FRAME, false, &StepHints::default(), shape_4k(), false, true, 14);
        assert!(paused.iter().any(|w| w.time_us == 494 * FRAME));
    }
    use std::time::Instant;

    /// H.264 clip with B frames generated with ffmpeg; `None` if there is no ffmpeg.
    fn clip(dir: &Path) -> Option<std::path::PathBuf> {
        let out = dir.join("clip.mp4");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30:duration=4"])
            .args(["-c:v", "libx264", "-bf", "2", "-g", "24", "-pix_fmt", "yuv420p"])
            .arg(&out)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        ok.then_some(out)
    }

    fn wait_for(player: &HwPlayer, pts: Option<i64>, last: Option<i64>) -> (i64, Arc<YuvFrame>) {
        let start = Instant::now();
        loop {
            if let Some(found) = player.take_frame(last) {
                if pts.is_none_or(|want| (found.0 - want).abs() <= 2) {
                    return found;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(10), "sin fotograma (esperaba {pts:?}); error: {:?}", player.take_error());
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// A made-up stream for the planner: a frame every 40 ms (25 fps, 4K 10-bit sizes), a keyframe every 50 frames.
    struct FakeStream {
        frames: i64,
        next: i64,
        decoded: usize,
    }

    const FRAME: i64 = 40_000;
    const GOP: i64 = 50;

    impl FakeStream {
        fn new(frames: i64) -> Self {
            Self { frames, next: 0, decoded: 0 }
        }

        /// Like the decoder: back to the keyframe, then frames before the target are decoded and dropped, or delivered
        /// (`from_keyframe`).
        fn seek(&mut self, time_us: i64, from_keyframe: bool) {
            let wanted = (time_us + TOLERANCE_US).div_euclid(FRAME).clamp(0, self.frames - 1);
            let keyframe = wanted / GOP * GOP;
            if from_keyframe {
                self.next = keyframe;
            } else {
                self.decoded += (wanted - keyframe) as usize;
                self.next = wanted;
            }
        }

        fn next_frame(&mut self) -> Option<Held> {
            if self.next >= self.frames {
                return None;
            }
            let n = self.next;
            self.next += 1;
            self.decoded += 1;
            Some(Held::new(n * FRAME, Arc::new(tiny_frame())))
        }
    }

    fn tiny_frame() -> YuvFrame {
        YuvFrame {
            format: YuvFormat::Nv12,
            width: 2,
            height: 2,
            y: Arc::new(vec![16; 4]),
            y_stride: 2,
            uv: Arc::new(vec![128; 2]),
            uv_stride: 2,
            matrix: YuvMatrix::Bt709,
            full_range: false,
            gpu: None,
        }
    }

    #[test]
    fn trim_idle_frames_preserves_exact_targets_and_the_decoder_cursor() {
        let mut planner = Planner::new(shape_4k());
        for n in 0..25 {
            let mut h = Held::new(n*FRAME, Arc::new(tiny_frame()));
            h.next_us = Some((n+1)*FRAME);
            planner.cache.insert(h);
        }
        planner.cursor.pts_us = Some(24*FRAME);
        planner.trim_paused(12*FRAME, &hints_at(12,8,25));
        assert!(planner.cache.frames.len() <= 8);
        for n in [4,11,12,13,20,24] {
            assert!(planner.cache.covering(n*FRAME).is_some());
        }
    }

    #[test]
    fn cached_steps_can_be_selected_during_a_seek_without_pinning_the_history() {
        let mut cache = Cache::default();
        for pts in [FRAME, 2 * FRAME, 3 * FRAME] {
            let mut held = Held::new(pts, Arc::new(tiny_frame()));
            if pts < 3 * FRAME {
                held.next_us = Some(pts + FRAME);
            }
            cache.insert(held);
        }
        let mut out = Out::default();
        out.index(&cache);
        out.select_step(2 * FRAME + 1);
        assert!(Arc::ptr_eq(out.frame.as_ref().unwrap(), &cache.frames[1].frame));
        out.select_step(FRAME);
        assert!(Arc::ptr_eq(out.frame.as_ref().unwrap(), &cache.frames[0].frame));
        out.select_step(3 * FRAME);
        assert!(out.frame.is_none(), "an unresolved interval must wait for the decoder");
        cache.frames.clear();
        assert!(out.ready.iter().all(|(_, frame)| frame.upgrade().is_none()));
        out.select_step(2 * FRAME);
        assert!(out.frame.is_none(), "an evicted picture must not reappear");
    }

    fn shape_4k() -> Shape {
        Shape { frame_us: FRAME, frame_bytes: 3840 * 2160 * 3 }
    }

    fn hints_at(frame: i64, step: i64, frames: i64) -> StepHints {
        let at = |n: i64| n.clamp(0, frames - 1) * FRAME;
        StepHints { forward: (1..=2).map(|k| at(frame + k * step)).collect(), backward: (1..=8).map(|k| at(frame - k * step)).collect() }
    }

    /// Runs the planner against the stream until it rests (or `limit` moves); returns the frames decoded on the way and
    /// the most frames held at once.
    fn settle(planner: &mut Planner, stream: &mut FakeStream, target: i64, playing: bool, hints: &StepHints, still: Duration, limit: usize) -> (usize, usize) {
        let before = stream.decoded;
        let mut most = 0;
        let mut rested = false;
        planner.aim(target);
        for _ in 0..limit {
            match planner.plan(target, playing, hints, still) {
                Move::Rest => {
                    rested = true;
                    break;
                }
                Move::Seek { time_us, from_keyframe, through } => {
                    stream.seek(time_us, from_keyframe);
                    planner.seeked(time_us, through);
                }
                Move::Decode => match stream.next_frame() {
                    Some(frame) => planner.decoded(frame),
                    None => {
                        planner.ended();
                    }
                },
            }
            most = most.max(planner.cache.frames.len());
        }
        // Every situation ends with everything at hand: a planner that keeps moving is going round in circles.
        assert!(rested || playing, "the planner did not settle at {} after {limit} moves", target / FRAME);
        (stream.decoded - before, most)
    }

    #[test]
    fn individual_forward_steps_decode_once_even_after_a_long_pause() {
        let mut stream = FakeStream::new(2000);
        let mut planner = Planner::new(shape_4k());
        planner.step_delta = 1;
        for n in 500..=700 {
            let hints = hints_at(n, 1, 2000);
            let (decoded, held) = settle(&mut planner, &mut stream, n * FRAME, false, &hints, IDLE, 200);
            assert_eq!(planner.current(n * FRAME).unwrap().pts_us, n * FRAME);
            if n != 500 {
                assert_eq!(decoded, 1, "extra decode at {n}");
            }
            assert!(held <= planner.budget + 1);
        }
    }

    #[test]
    fn reverse_steps_gather_previous_groups_in_a_bounded_window() {
        for stride in [1, 10, 60] {
            let mut planner = Planner::new(shape_4k());
            planner.step_delta = -stride;
            let mut stream = FakeStream::new(3000);
            for k in 0..32 {
                let n = 2500 - k * stride;
                planner.keyframe = Some((n / GOP) * GOP * FRAME);
                let hints = StepHints {
                    forward: vec![(n + stride) * FRAME],
                    backward: (1..=REVERSE_WINDOW as i64).map(|i| (n - i * stride) * FRAME).collect(),
                };
                let (_, held) = settle(&mut planner, &mut stream, n * FRAME, false, &hints, Duration::ZERO, 500);
                assert_eq!(planner.current(n * FRAME).unwrap().pts_us, n * FRAME);
                assert!(held <= planner.budget + 1);
            }
            let max_decodes = match stride { 1 => 300, 10 => 600, _ => 1300 };
            assert!(stream.decoded <= max_decodes, "stride {stride}: {} decodes", stream.decoded);
        }
    }

    #[test]
    fn distant_backsteps_prepare_two_goals_without_seeking_to_a_third() {
        let mut planner = Planner::new(shape_4k());
        let mut stream = FakeStream::new(2000);
        planner.step_delta = -80;
        planner.keyframe = Some(1000 * FRAME);
        let hints = hints_at(1000, 80, 2000);
        settle(&mut planner, &mut stream, 1000 * FRAME, false, &hints, Duration::ZERO, 500);
        assert!(planner.current(920 * FRAME).is_some());
        assert!(planner.current(840 * FRAME).is_some());
        assert!(planner.current(760 * FRAME).is_none());
        assert_eq!(planner.cursor.pts_us, Some(841 * FRAME));
    }

    #[test]
    fn sparse_pass_uses_real_presentation_intervals() {
        let mut planner = Planner::new(shape_4k());
        planner.step_delta = -10;
        let hints = StepHints { forward: vec![905_000], backward: vec![230_000, 91_000] };
        planner.plan(700_000, false, &hints, Duration::ZERO);
        assert!(!planner.useful_span(30_000, Some(90_999)));
        assert!(planner.useful_span(91_001, Some(155_000)));
        assert!(!planner.useful_span(160_000, Some(230_000)));
        assert!(planner.useful_span(230_000, Some(290_000)));
        assert!(planner.useful_span(695_000, Some(730_000)));
        assert!(planner.useful_span(905_000, None));
        assert!(!planner.useful_span(918_000, None));
    }

    #[test]
    fn decoding_towards_a_far_target_never_keeps_the_whole_gop() {
        // A jump to 12 s decodes from the previous keyframe: hundreds of frames on the way, only a few kept.
        let mut stream = FakeStream::new(1000);
        let mut planner = Planner::new(shape_4k());
        let (_, most) = settle(&mut planner, &mut stream, 12_000_000, true, &StepHints::default(), Duration::ZERO, 2000);
        assert!(most <= HISTORY + 2 + LOOKAHEAD + 2, "only a few frames are held at once, not the GOP: {most}");
        assert_eq!(planner.current(12_000_000).map(|h| h.pts_us), Some(12_000_000));
    }

    #[test]
    fn paused_large_steps_find_their_frame_already_decoded_on_both_sides() {
        let frames = 1000;
        let step = 10;
        let mut stream = FakeStream::new(frames);
        let mut planner = Planner::new(shape_4k());
        let mut frame = 500;
        settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, step, frames), IDLE, 5000);
        for delta in [step, step, -step, -step, -step, step] {
            frame += delta;
            // The step itself: the new frame is at hand before anything is decoded.
            planner.aim(frame * FRAME);
            let hints = hints_at(frame, step, frames);
            planner.plan(frame * FRAME, false, &hints, Duration::ZERO);
            assert_eq!(planner.current(frame * FRAME).map(|h| h.pts_us), Some(frame * FRAME), "step {delta} to {frame}");
            // The background work while the user looks at it.
            settle(&mut planner, &mut stream, frame * FRAME, false, &hints, IDLE, 5000);
            for n in [frame - 2 * step, frame - step, frame - 1, frame + 1, frame + step, frame + 2 * step] {
                assert!(
                    planner.current(n * FRAME).is_some(),
                    "frame {n} at hand around {frame} (step {delta}); held {:?}, cursor {:?}",
                    planner.cache.frames.iter().map(|h| (h.pts_us / FRAME, h.next_us.map(|n| n / FRAME))).collect::<Vec<_>>(),
                    planner.cursor
                );
            }
            assert!(planner.cache.frames.len() <= shape_4k().budget() + 1, "bounded: {}", planner.cache.frames.len());
        }
    }

    #[test]
    fn holding_a_large_step_forward_decodes_only_the_steps() {
        let frames = 2000;
        let step = 10;
        let mut stream = FakeStream::new(frames);
        let mut planner = Planner::new(shape_4k());
        let mut frame = 500;
        settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, step, frames), IDLE, 5000);
        let mut decoded = 0;
        for _ in 0..20 {
            frame += step;
            let hints = hints_at(frame, step, frames);
            // Still moving: only what the next steps need, no pass for the history.
            decoded += settle(&mut planner, &mut stream, frame * FRAME, false, &hints, Duration::ZERO, 5000).0;
            assert!(planner.current(frame * FRAME).is_some());
        }
        // Each step decodes the frames up to the next target, plus the one after it (to know where it ends).
        assert!(decoded <= 20 * (step as usize + 1) + 2 * step as usize, "about one step of frames per step: {decoded}");
    }

    #[test]
    fn holding_a_large_step_backward_serves_several_steps_per_pass() {
        let frames = 2000;
        let step = 10;
        let mut stream = FakeStream::new(frames);
        let mut planner = Planner::new(shape_4k());
        let mut frame = 1500;
        settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, step, frames), IDLE, 5000);
        let mut decoded = 0;
        let mut waits = 0;
        for _ in 0..20 {
            frame -= step;
            let hints = hints_at(frame, step, frames);
            planner.aim(frame * FRAME);
            planner.plan(frame * FRAME, false, &hints, Duration::ZERO);
            if planner.current(frame * FRAME).is_none() {
                waits += 1;
            }
            decoded += settle(&mut planner, &mut stream, frame * FRAME, false, &hints, Duration::ZERO, 5000).0;
        }
        eprintln!("held back: {decoded} frames decoded for 20 steps, {waits} steps not ready");
        // Going back costs passes from keyframes, but each pass serves the steps it crosses: about the frames walked
        // over plus a keyframe group per few steps, never a group per step.
        assert!(decoded <= 20 * step as usize * 2 + 2 * GOP as usize, "decoded {decoded}");
        assert_eq!(waits, 0, "every step back finds its frame ready");
    }

    #[test]
    fn turning_back_and_forth_and_jumping_always_settles() {
        let frames = 3000;
        let mut stream = FakeStream::new(frames);
        let mut planner = Planner::new(shape_4k());
        let mut frame = 1000;
        for (delta, step, still) in [
            (10, 10, Duration::ZERO),
            (-10, 10, Duration::ZERO),
            (10, 10, IDLE),
            (-1, 10, Duration::ZERO),
            (-1, 10, SETTLE),
            (600, 10, Duration::ZERO),
            (-900, 10, IDLE),
            (25, 25, Duration::ZERO),
            (-25, 25, Duration::ZERO),
            (-25, 25, IDLE),
            (0, 1000, IDLE),
        ] {
            frame = (frame + delta).clamp(0, frames - 1);
            settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, step, frames), still, 5000);
            assert_eq!(planner.current(frame * FRAME).map(|h| h.pts_us), Some(frame * FRAME));
        }
        // The very start and the very end.
        for frame in [0, frames - 1, 0] {
            settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, 10, frames), IDLE, 5000);
            assert_eq!(planner.current(frame * FRAME).map(|h| h.pts_us), Some(frame * FRAME));
        }
    }

    #[test]
    fn playing_after_stepping_starts_without_a_seek() {
        let frames = 1000;
        let step = 10;
        let mut stream = FakeStream::new(frames);
        let mut planner = Planner::new(shape_4k());
        let frame = 500 + 2 * step;
        settle(&mut planner, &mut stream, 500 * FRAME, false, &hints_at(500, step, frames), IDLE, 5000);
        settle(&mut planner, &mut stream, frame * FRAME, false, &hints_at(frame, step, frames), IDLE, 5000);
        // Play: the frames ahead come from decoding on, not from a keyframe.
        planner.aim(frame * FRAME);
        let mut moves = Vec::new();
        for _ in 0..8 {
            let next = planner.plan(frame * FRAME, true, &StepHints::default(), IDLE);
            moves.push(next);
            match next {
                Move::Rest => break,
                Move::Seek { time_us, from_keyframe, through } => {
                    stream.seek(time_us, from_keyframe);
                    planner.seeked(time_us, through);
                }
                Move::Decode => planner.decoded(stream.next_frame().unwrap()),
            }
        }
        assert!(!moves.iter().any(|m| matches!(m, Move::Seek { .. })), "no seek to start playing: {moves:?}");
        assert!(planner.cache.ahead_of(frame * FRAME) >= 1 + LOOKAHEAD);
    }

    #[test]
    fn stepping_across_an_open_gop_keeps_the_exact_frame_in_both_directions() {
        if !snapcue_hwdec::available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = std::env::var_os("SNAPCUE_TEST_HEVC").map(std::path::PathBuf::from).or_else(|| {
            encode(dir.path(), "step.mp4", &["-c:v", "hevc_qsv", "-g", "24", "-pix_fmt", "p010le"])
        }) else {
            return;
        };
        let mut core = crate::core::AppCore::new();
        core.direct_video = false;
        core.open_video(&path).unwrap();
        let video = core.video.as_mut().unwrap();
        let frames = video.info().frames;
        let Some(key) = video.info().keyframes.iter().copied().rev().find(|&n| n >= 20 && n + 28 < frames) else {
            return;
        };
        let mut frame = key + 27;
        video.seek(video.frame_time(frame).unwrap()).unwrap();
        assert!(video.enable_direct(true, 0));
        let mut last = None;
        for delta in std::iter::once(0).chain(std::iter::repeat_n(-1, 30))
            .chain([1, 1, 1, 1, -1, -1, 10, -10, -10, 1, 10, -1])
        {
            frame = (frame as i64 + delta) as usize;
            if delta != 0 {
                video.step(delta);
            }
            let expected = video.frame_time(frame).unwrap().0;
            video.request_current_frame().unwrap();
            let clock = Instant::now();
            loop {
                if let Some((pts, picture)) = video.take_yuv(last) {
                    assert!((pts - expected).abs() <= TOLERANCE_US, "frame {frame}: {pts} vs {expected}");
                    assert_eq!((picture.width, picture.height), (video.info().width, video.info().height));
                    last = Some(pts);
                    break;
                }
                assert_eq!(video.poll_direct(), None);
                assert!(clock.elapsed() < Duration::from_secs(5), "no frame {frame} near keyframe {key}");
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn el_reproductor_sirve_el_fotograma_exacto_y_conserva_los_tiempos_de_ffms2() {
        if !snapcue_hwdec::available() {
            eprintln!("sin FFmpeg: se omite la prueba del reproductor directo");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = clip(dir.path()) else {
            eprintln!("sin ffmpeg: se omite");
            return;
        };
        // Reference times: those of FFMS2 (what the rest of the application uses).
        let mut core = crate::core::AppCore::new();
        core.open_video(&path).expect("FFMS2");
        let timecodes: Vec<i64> = core.video.as_ref().unwrap().info().timecodes.iter().map(|t| t.0).collect();
        assert_eq!(timecodes.len(), 120);

        for prefer_hw in [false, true] {
            let player = HwPlayer::open(&path, prefer_hw).expect("abrir");
            assert!(HwPlayer::supports(player.info()));
            // Each frame requested by its own PTS comes back with that PTS (also backwards and on jumps).
            let mut last = None;
            for &n in &[0usize, 1, 2, 3, 40, 41, 39, 100, 5, 119] {
                player.set_target(timecodes[n]);
                let (pts, frame) = wait_for(&player, Some(timecodes[n]), last);
                assert!((pts - timecodes[n]).abs() <= 2, "hw={prefer_hw} fotograma {n}: {pts} frente a {}", timecodes[n]);
                assert_eq!((frame.width, frame.height), (320, 180));
                last = Some(pts);
            }
            // Between two frames the previous one is shown.
            player.set_target(timecodes[10] + 5_000);
            let (pts, _) = wait_for(&player, None, last);
            assert!((pts - timecodes[10]).abs() <= 2);
        }
    }

    #[test]
    fn reproduciendo_los_fotogramas_salen_en_orden_y_no_se_adelantan_al_reloj() {
        if !snapcue_hwdec::available() {
            eprintln!("sin FFmpeg: se omite");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = clip(dir.path()) else {
            eprintln!("sin ffmpeg: se omite");
            return;
        };
        let player = HwPlayer::open(&path, true).expect("abrir");
        player.set_target(0);
        let _ = wait_for(&player, Some(0), None);
        player.set_playing(true);
        let clock = Instant::now();
        let mut last: Option<i64> = None;
        let mut seen = Vec::new();
        while clock.elapsed() < Duration::from_millis(1500) {
            let target = clock.elapsed().as_micros() as i64;
            player.set_target(target);
            if let Some((pts, _)) = player.take_frame(last) {
                assert!(pts <= target + 1_000, "el fotograma {pts} se adelanta al reloj {target}");
                seen.push(pts);
                last = Some(pts);
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "fotogramas en orden: {seen:?}");
        assert!(seen.len() >= 35, "a 30 fps en 1,5 s se esperan unos 45 fotogramas distintos, llegaron {}", seen.len());
    }

    /// The window's device on Vulkan, with what zero copy needs; `None` when this machine cannot share frames.
    fn share_target() -> Option<Arc<ShareTarget>> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        let (device, queue) = pollster::block_on(adapter.request_device(&gpu_share::device_descriptor(&adapter))).ok()?;
        device.set_device_lost_callback(|reason, message| eprintln!("DEVICE LOST {reason:?}: {message}"));
        device.on_uncaptured_error(std::sync::Arc::new(|error| eprintln!("WGPU ERROR: {error}")));
        match gpu_share::detect(&adapter, &device, &queue) {
            Ok(target) => Some(Arc::new(target)),
            Err(reason) => {
                eprintln!("zero copy not possible here: {reason}");
                None
            }
        }
    }

    fn encode(dir: &Path, name: &str, codec_args: &[&str]) -> Option<std::path::PathBuf> {
        let out = dir.join(name);
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=3"])
            .args(codec_args)
            .arg(&out)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        ok.then_some(out)
    }

    #[test]
    fn uhd_step_latency_and_idle_cache() {
        use snapcue_contracts::{Cancellation, MediaService};
        let Some(path) = std::env::var_os("SNAPCUE_STEP_CLIP") else {return};
        let path = std::path::PathBuf::from(path);
        let dir = tempfile::tempdir().unwrap();
        let mut media = snapcue_media::FfmsMediaService::new().unwrap();
        let info = media.open(&path,dir.path(),&Cancellation::default()).unwrap();
        assert_eq!((info.width,info.height),(3840,2160));
        assert!(info.frames > 144);
        drop(media);
        let player = HwPlayer::open_sharing(&path,true,0,share_target()).unwrap();
        let mut last = None;
        let show = |number:usize, prev:&mut Option<i64>| {
            let want = info.timecodes[number].0;
            let start = Instant::now();
            player.set_target(want);
            loop {
                if let Some((pts, picture)) = player.take_frame(*prev) {
                    assert!((pts-want).abs()<=TOLERANCE_US, "frame {number}: {pts} vs {want}");
                    assert_eq!((picture.width,picture.height),(3840,2160));
                    *prev=Some(pts);
                    return start.elapsed().as_secs_f64()*1000.;
                }
                assert!(start.elapsed()<Duration::from_secs(8),"frame {number}");
                thread::sleep(Duration::from_millis(1));
            }
        };
        show(84,&mut last);
        for (label,targets) in [
            ("forward",(85..125).collect::<Vec<_>>()),
            ("backward",(84..124).rev().collect()),
            ("jumps",vec![132,92,52,12,128,88,48,8,120,80,40,0,84]),
        ] {
            let mut times=vec![];
            for frame in targets {
                times.push(show(frame,&mut last));
                thread::sleep(Duration::from_millis(33));
            }
            times.sort_by(f64::total_cmp);
            eprintln!("UHD {label} n={} p50={:.2} p95={:.2} max={:.2} ms", times.len(),
                times[times.len()/2], times[(times.len()*95).div_ceil(100)-1], times.last().unwrap());
        }
        thread::sleep(Duration::from_millis(700));
        let warm=player.cache_usage();
        thread::sleep(Duration::from_secs(4));
        let idle=player.cache_usage();
        eprintln!("UHD shared={} cache (host,texture) active={warm:?} idle={idle:?}",player.zero_copy());
        assert!(idle.0 + idle.1 > 0 && idle.0 + idle.1 <= warm.0 + warm.1);
        show(83,&mut last);
        show(84,&mut last);
    }

    #[test]
    fn shared_gpu_frames_show_the_same_picture_as_the_ram_path() {
        if !snapcue_hwdec::available() {
            eprintln!("no FFmpeg: skipped");
            return;
        }
        let Some(target) = share_target() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let clips = [
            ("nv12.mp4", vec!["-c:v", "libx264", "-bf", "2", "-g", "24", "-pix_fmt", "yuv420p"]),
            ("p010.mp4", vec!["-c:v", "libx265", "-x265-params", "log-level=error", "-g", "24", "-pix_fmt", "yuv420p10le"]),
        ];
        for (name, args) in clips {
            let Some(path) = encode(dir.path(), name, &args) else {
                eprintln!("no ffmpeg encoder for {name}: skipped");
                continue;
            };
            let shared = HwPlayer::open_sharing(&path, true, 0, Some(Arc::clone(&target))).expect("open shared");
            let ram = HwPlayer::open_sharing(&path, true, 0, None).expect("open through RAM");
            assert!(!ram.zero_copy());
            if !shared.info().hardware {
                eprintln!("{name}: no hardware decoder: skipped");
                continue;
            }
            let format = if shared.info().pix_fmt == "p010le" { YuvFormat::P010 } else { YuvFormat::Nv12 };
            assert_eq!(shared.zero_copy(), target.supports(format), "{name}: zero copy whenever the renderer imports {format:?}");
            let fps = shared.info().fps;
            let (mut last_shared, mut last_ram) = (None, None);
            // Forwards, one back (history), a jump ahead and a jump back (seek).
            for &n in &[0i64, 1, 2, 30, 29, 75, 10, 89] {
                let at = (n as f64 * 1e6 / fps).round() as i64;
                shared.set_target(at);
                ram.set_target(at);
                let (pts_a, a) = wait_for(&shared, Some(at), last_shared);
                let (pts_b, b) = wait_for(&ram, Some(at), last_ram);
                assert_eq!(pts_a, pts_b, "{name} frame {n}: the same frame both ways");
                assert!(b.gpu.is_none());
                if shared.zero_copy() {
                    assert!(a.gpu.is_some(), "{name} frame {n}: the shared player's frame stays on the GPU");
                    assert!(a.y.is_empty(), "{name} frame {n}: nothing in RAM");
                }
                let pa = crate::gpu_video::render_rgba(&target.device, &target.queue, &a).expect("draw shared");
                let pb = crate::gpu_video::render_rgba(&target.device, &target.queue, &b).expect("draw RAM");
                let worst = pa.iter().zip(&pb).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
                assert!(worst <= 2, "{name} frame {n}: the pictures differ by {worst} levels");
                // What the OCR gets from a frame that lives on the GPU is that same picture.
                assert!(a.to_rgba() == pa, "{name} frame {n}: the RGBA handed to the OCR differs");
                last_shared = Some(pts_a);
                last_ram = Some(pts_b);
            }
            if shared.zero_copy() {
                assert_eq!(gpu_share::verdict(format), Verdict::Good, "{name}: the first shared frame passed its check");
            }
        }
    }

    #[test]
    fn playing_shared_frames_keeps_the_order_and_recycles_the_slots() {
        if !snapcue_hwdec::available() {
            return;
        }
        let Some(target) = share_target() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = encode(dir.path(), "play.mp4", &["-c:v", "libx264", "-bf", "2", "-g", "24", "-pix_fmt", "yuv420p"]) else {
            return;
        };
        let player = HwPlayer::open_sharing(&path, true, 0, Some(target)).expect("open");
        if !player.zero_copy() {
            eprintln!("no zero copy for this clip here: skipped");
            return;
        }
        player.set_target(0);
        let _ = wait_for(&player, Some(0), None);
        player.set_playing(true);
        let clock = Instant::now();
        let mut last: Option<i64> = None;
        let mut seen = Vec::new();
        // 2.5 s at 30 fps are ~75 frames: far more than the slots, so slots must come back to be reused.
        while clock.elapsed() < Duration::from_millis(2500) {
            let target = clock.elapsed().as_micros() as i64;
            player.set_target(target);
            if let Some((pts, frame)) = player.take_frame(last) {
                assert!(pts <= target + 1_000, "frame {pts} ahead of the clock {target}");
                assert!(frame.gpu.is_some(), "frame {pts} went through RAM: the slots were not recycled");
                seen.push(pts);
                last = Some(pts);
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "frames in order: {seen:?}");
        assert!(seen.len() >= 55, "about 75 distinct frames expected in 2.5 s, got {}", seen.len());
    }

    /// Diagnosis (it does not run by itself): compares the shared and the RAM picture of a real file at a few instants
    /// and writes both as PNG. `SNAPCUE_ZC_FILE=<video> SNAPCUE_ZC_OUT=<folder> cargo test -p snapcue --lib
    /// hwplay::tests::compare_a_real_file -- --ignored --nocapture`.
    #[test]
    #[ignore = "diagnosis with a real file"]
    fn compare_a_real_file() {
        let (Some(file), Some(out)) = (std::env::var_os("SNAPCUE_ZC_FILE"), std::env::var_os("SNAPCUE_ZC_OUT")) else {
            return;
        };
        let Some(target) = share_target() else {
            return;
        };
        let path = std::path::PathBuf::from(file);
        let out = std::path::PathBuf::from(out);
        // Skip the built-in check so the shared frames reach this comparison.
        gpu_share::set_verdict(YuvFormat::Nv12, Verdict::Good);
        gpu_share::set_verdict(YuvFormat::P010, Verdict::Good);
        let shared = HwPlayer::open_sharing(&path, true, 0, Some(Arc::clone(&target))).expect("open shared");
        let ram = HwPlayer::open_sharing(&path, true, 0, None).expect("open RAM");
        eprintln!("info {:?} zero copy {}", shared.info(), shared.zero_copy());
        let (mut ls, mut lr) = (None, None);
        for (k, at) in [0i64, 5_000_000, 60_000_000].into_iter().enumerate() {
            shared.set_target(at);
            ram.set_target(at);
            let (pa, a) = wait_for(&shared, None, ls);
            let (pb, b) = wait_for(&ram, None, lr);
            ls = Some(pa);
            lr = Some(pb);
            let ia = crate::gpu_video::render_rgba(&target.device, &target.queue, &a).expect("shared");
            let ib = crate::gpu_video::render_rgba(&target.device, &target.queue, &b).expect("ram");
            let (w, h) = (a.width as usize, a.height as usize);
            let mut bad = 0usize;
            let mut worst = 0u8;
            let (mut first, mut rows) = (None, std::collections::BTreeMap::<usize, usize>::new());
            for i in 0..w * h {
                let d = (0..3).map(|c| ia[i * 4 + c].abs_diff(ib[i * 4 + c])).max().unwrap();
                if d > 2 {
                    bad += 1;
                    first.get_or_insert((i % w, i / w));
                    *rows.entry((i / w) / 64).or_default() += 1;
                }
                worst = worst.max(d);
            }
            eprintln!(
                "t={at} pts {pa}/{pb} gpu={} worst {worst}, {bad} pixels off of {}, first {first:?}, bands(64 rows) {:?}",
                a.gpu.is_some(),
                w * h,
                rows.iter().take(40).collect::<Vec<_>>()
            );
            image::save_buffer(out.join(format!("shared-{k}.png")), &ia, w as u32, h as u32, image::ColorType::Rgba8).unwrap();
            image::save_buffer(out.join(format!("ram-{k}.png")), &ib, w as u32, h as u32, image::ColorType::Rgba8).unwrap();
        }
    }

    /// Wide frames too: an NV12/P010 texture shared whole came out with misplaced chroma above 2048 pixels of width on
    /// an Intel Arc, which is why the planes travel as separate textures. More sizes with `SNAPCUE_ZC_SIZES=WxH,…`.
    #[test]
    fn wide_shared_frames_show_the_same_picture_as_the_ram_path() {
        if !snapcue_hwdec::available() {
            return;
        }
        let Some(target) = share_target() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let sizes: Vec<(u32, u32)> = std::env::var("SNAPCUE_ZC_SIZES")
            .unwrap_or_else(|_| "2560x1440".to_owned())
            .split(',')
            .filter_map(|s| s.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())))
            .collect();
        for (w, h) in sizes {
            for (fmt, args) in [
                ("nv12", vec!["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]),
                ("p010", vec!["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=error", "-pix_fmt", "yuv420p10le"]),
            ] {
                let out = dir.path().join(format!("{fmt}-{w}x{h}.mp4"));
                let ok = std::process::Command::new("ffmpeg")
                    .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", &format!("testsrc2=size={w}x{h}:rate=10:duration=1")])
                    .args(&args)
                    .arg(&out)
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    eprintln!("{fmt} {w}x{h}: no encoder, skipped");
                    continue;
                }
                let shared = HwPlayer::open_sharing(&out, true, 0, Some(Arc::clone(&target))).expect("open");
                if !shared.zero_copy() {
                    eprintln!("{fmt} {w}x{h}: no zero copy here, skipped");
                    continue;
                }
                let ram = HwPlayer::open_sharing(&out, true, 0, None).expect("open");
                shared.set_target(500_000);
                ram.set_target(500_000);
                let (_, a) = wait_for(&shared, Some(500_000), None);
                let (_, b) = wait_for(&ram, Some(500_000), None);
                let ia = crate::gpu_video::render_rgba(&target.device, &target.queue, &a);
                let ib = crate::gpu_video::render_rgba(&target.device, &target.queue, &b);
                let (Some(ia), Some(ib)) = (ia, ib) else {
                    panic!("{fmt} {w}x{h}: the pictures could not be read back");
                };
                let mut bad = 0usize;
                let mut bbox = (u32::MAX, u32::MAX, 0u32, 0u32);
                for i in 0..(w * h) as usize {
                    if (0..3).any(|c| ia[i * 4 + c].abs_diff(ib[i * 4 + c]) > 2) {
                        bad += 1;
                        let (x, y) = ((i as u32) % w, (i as u32) / w);
                        bbox = (bbox.0.min(x), bbox.1.min(y), bbox.2.max(x), bbox.3.max(y));
                    }
                }
                eprintln!(
                    "{fmt} {w}x{h}: gpu={} tex={:?} {bad} pixels off, box {:?}",
                    a.gpu.is_some(),
                    a.gpu.as_ref().map(|g| g.texture_size()),
                    (bad > 0).then_some(bbox)
                );
                assert!(a.gpu.is_some(), "{fmt} {w}x{h}: the frame stayed on the GPU");
                assert_eq!(bad, 0, "{fmt} {w}x{h}: shared and RAM pictures differ inside {bbox:?}");
            }
        }
    }

    /// Measurement (it does not run by itself): how long large steps take on a real file, one at a time and with the
    /// key held (a step every 33 ms). `SNAPCUE_ZC_FILE=<video> cargo test -p snapcue --lib --release
    /// hwplay::tests::measure_large_steps -- --ignored --nocapture`; `SNAPCUE_STEP` frames per step (10).
    #[test]
    #[ignore = "measurement with a real file"]
    fn measure_large_steps() {
        let Some(file) = std::env::var_os("SNAPCUE_ZC_FILE") else {
            return;
        };
        let path = std::path::PathBuf::from(file);
        let step: i64 = std::env::var("SNAPCUE_STEP").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
        let pause_ms: u64 = std::env::var("SNAPCUE_PAUSE_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
        // Matroska stores milliseconds: a frame is found within half a frame of its nominal time.
        let near = |player: &HwPlayer, want: i64, last: Option<i64>| -> i64 {
            let start = Instant::now();
            loop {
                if let Some((pts, _)) = player.take_frame(last) {
                    if (pts - want).abs() < 15_000 {
                        return pts;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(20), "no frame near {want}");
                thread::sleep(Duration::from_millis(1));
            }
        };
        for (label, target) in [("zero copy", share_target()), ("ram", None)] {
            let player = HwPlayer::open_sharing(&path, true, 0, target).expect("open");
            let fps = player.info().fps;
            let at = |n: i64| (n as f64 * 1e6 / fps).round() as i64;
            // What the core sends: where the next large steps land.
            let aim = |player: &HwPlayer, n: i64| {
                player.set_target(at(n));
                player.set_steps(StepHints { forward: vec![at(n + step), at(n + 2 * step)], backward: vec![at(n - step), at(n - 2 * step)] });
            };
            let mut frame = (60.0 * fps) as i64;
            aim(&player, frame);
            let mut last = near(&player, at(frame), None);
            thread::sleep(Duration::from_millis(pause_ms));
            let single = |player: &HwPlayer, frame: &mut i64, last: &mut i64, delta: i64| -> f64 {
                *frame += delta;
                let clock = Instant::now();
                aim(player, *frame);
                *last = near(player, at(*frame), Some(*last));
                let ms = clock.elapsed().as_secs_f64() * 1000.0;
                // A pause between presses, like a person stepping.
                thread::sleep(Duration::from_millis(pause_ms));
                ms
            };
            let forward: Vec<f64> = (0..8).map(|_| single(&player, &mut frame, &mut last, step)).collect();
            let backward: Vec<f64> = (0..8).map(|_| single(&player, &mut frame, &mut last, -step)).collect();
            eprintln!("{label}: single +{step} (pause {pause_ms} ms): {:?} ms", forward.iter().map(|v| v.round()).collect::<Vec<_>>());
            eprintln!("{label}: single -{step} (pause {pause_ms} ms): {:?} ms", backward.iter().map(|v| v.round()).collect::<Vec<_>>());
            for dir in [1i64, -1] {
                // Key held: a repeat every 33 ms; like the window, a repeat moves only once the last step is on screen.
                let clock = Instant::now();
                let mut next_repeat = Duration::ZERO;
                let mut steps = 0;
                let mut longest_freeze = Duration::ZERO;
                let mut last_change = Instant::now();
                let mut shown = Some(last);
                let mut on_screen = true;
                while clock.elapsed() < Duration::from_secs(2) {
                    if clock.elapsed() >= next_repeat {
                        if on_screen {
                            frame += dir * step;
                            aim(&player, frame);
                            on_screen = false;
                            steps += 1;
                        }
                        next_repeat += Duration::from_millis(33);
                    }
                    if let Some((pts, _)) = player.take_frame(shown) {
                        shown = Some(pts);
                        longest_freeze = longest_freeze.max(last_change.elapsed());
                        last_change = Instant::now();
                        on_screen = (pts - at(frame)).abs() < 15_000;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                last = near(&player, at(frame), None);
                eprintln!(
                    "{label}: held {}{step}: {steps} steps in 2 s ({:.1}/s), longest wait for a picture {:.0} ms",
                    if dir > 0 { "+" } else { "-" },
                    steps as f64 / 2.0,
                    longest_freeze.as_secs_f64() * 1000.0
                );
                thread::sleep(Duration::from_millis(pause_ms));
            }
        }
    }

    /// Measurement (it does not run by itself): distinct frames per second that the direct player manages to serve at the pace
    /// of the clock with a 10-bit 4K HEVC at 60 fps. `cargo test --release -p snapcue --lib hwplay::tests::mide -- --ignored --nocapture`.
    #[test]
    #[ignore = "medición de rendimiento con un clip 4K"]
    fn mide_los_fps_servidos_en_4k() {
        if !snapcue_hwdec::available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("4k60.mp4");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=60:duration=6"])
            .args(["-c:v", "libx265", "-preset", "veryfast", "-b:v", "60M", "-pix_fmt", "yuv420p10le"])
            .arg(&path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        for prefer_hw in [true, false] {
            let player = HwPlayer::open(&path, prefer_hw).expect("abrir");
            player.set_target(0);
            let _ = wait_for(&player, Some(0), None);
            player.set_playing(true);
            let clock = Instant::now();
            let mut last: Option<i64> = None;
            let (mut shown, mut late) = (0u32, 0u32);
            while clock.elapsed() < Duration::from_secs(5) {
                let target = clock.elapsed().as_micros() as i64;
                player.set_target(target);
                if let Some((pts, _)) = player.take_frame(last) {
                    shown += 1;
                    if target - pts > 25_000 {
                        late += 1;
                    }
                    last = Some(pts);
                }
                thread::sleep(Duration::from_millis(2));
            }
            eprintln!("MEDIDA 4K60 hw={prefer_hw}: {shown} fotogramas distintos en 5 s ({:.1} fps), {late} con más de 25 ms de retraso", shown as f64 / 5.0);
        }
    }
}
