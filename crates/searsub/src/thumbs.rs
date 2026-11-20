//! Video thumbnails for the Montage timeline track.
//!
//! A background thread owns a software [`HwDecoder`] (the GPU is left to playback) and turns requested instants into small
//! RGBA images. Requests are served newest first and only at key frames, where a seek costs one decoded frame; the caller
//! picks the key frame nearest to each tile.

use crate::gpu_video::{YuvFormat, YuvFrame, YuvMatrix};
use searsub_hwdec::{ColorMatrix, HwDecoder, HwFrame, PixelFormat};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
    thread::{self, JoinHandle},
};

/// Thumbnail height in pixels (the width follows the video aspect ratio).
pub const THUMB_HEIGHT: u32 = 54;

/// A decoded thumbnail.
#[derive(Debug, Clone)]
pub struct Thumb {
    /// Presentation time of the key frame, in microseconds.
    pub time_us: i64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct ThumbWorker {
    requests: Sender<Vec<i64>>,
    results: Receiver<Thumb>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ThumbWorker {
    /// Starts the worker for `path`; `None` when the decoder is not available.
    pub fn spawn(path: PathBuf) -> Option<Self> {
        let decoder = HwDecoder::open(&path, false).ok()?;
        let (request_tx, request_rx) = channel::<Vec<i64>>();
        let (result_tx, result_rx) = channel::<Thumb>();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("searsub-thumbs".to_owned())
            .spawn(move || run(decoder, request_rx, result_tx, worker_stop))
            .ok()?;
        Some(Self { requests: request_tx, results: result_rx, stop, thread: Some(thread) })
    }

    /// Asks for the thumbnails at `times_us` (key frame instants). A new request replaces the pending one.
    pub fn request(&self, times_us: Vec<i64>) {
        let _ = self.requests.send(times_us);
    }

    /// Thumbnails finished since the last call.
    pub fn poll(&self) -> Vec<Thumb> {
        self.results.try_iter().collect()
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Dropping the sender wakes the thread; it exits at its next check.
        let (dead, _) = channel();
        self.requests = dead;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(mut decoder: HwDecoder, requests: Receiver<Vec<i64>>, results: Sender<Thumb>, stop: Arc<AtomicBool>) {
    let mut done: HashSet<i64> = HashSet::new();
    while let Ok(mut wanted) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            wanted = newer; // only the newest request matters
        }
        for time in wanted {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if done.contains(&time) {
                continue;
            }
            // A newer request arrived: abandon this one so the visible tiles are served first.
            if !requests.try_recv().is_err_and(|e| matches!(e, std::sync::mpsc::TryRecvError::Empty)) {
                break;
            }
            if decoder.seek(time).is_err() {
                continue;
            }
            let Ok(Some(frame)) = decoder.next_frame() else {
                continue;
            };
            done.insert(time);
            if results.send(thumbnail(&frame, time)).is_err() {
                return;
            }
        }
    }
}

/// Samples the frame at `THUMB_HEIGHT` rows (nearest neighbour, colour converted per sample).
fn thumbnail(frame: &HwFrame, time_us: i64) -> Thumb {
    let yuv = YuvFrame {
        format: match frame.format {
            PixelFormat::Nv12 => YuvFormat::Nv12,
            PixelFormat::P010 => YuvFormat::P010,
        },
        width: frame.width,
        height: frame.height,
        y: Arc::new(frame.y_plane.clone()),
        y_stride: frame.y_stride,
        uv: Arc::new(frame.uv_plane.clone()),
        uv_stride: frame.uv_stride,
        matrix: match frame.matrix {
            ColorMatrix::Bt601 => YuvMatrix::Bt601,
            ColorMatrix::Bt709 => YuvMatrix::Bt709,
            ColorMatrix::Bt2020 => YuvMatrix::Bt2020,
        },
        full_range: frame.full_range,
    };
    let height = THUMB_HEIGHT.min(frame.height.max(2));
    let width = ((frame.width as u64 * height as u64 / frame.height.max(1) as u64) as u32).max(2);
    Thumb { time_us, width, height, rgba: yuv.sample_rgba(width, height) }
}

