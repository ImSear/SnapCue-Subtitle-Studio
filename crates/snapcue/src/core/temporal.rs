//! Offline scan over the original presentation order. The worker owns a separate
//! streaming decoder, one reusable pixel buffer and the local recognizer.
use super::*;
use snapcue_ai::temporal::{Cue, Tracker, crop};
use std::sync::{Arc, atomic::AtomicUsize};

pub struct Report {
    pub cues: Vec<Cue>,
    pub frames: usize,
    pub reads: usize,
}

pub struct Scan {
    cancel: Cancellation,
    done: Arc<AtomicUsize>,
    total: usize,
    rx: mpsc::Receiver<Result<Report>>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub region: [f32; 4],
    pub start: Time,
    pub end: Time,
    pub contrast: bool,
    pub tolerant: bool,
    pub slope_degrees: f32,
}

impl Scan {
    pub fn start(video: &VideoState, options: Options, tone: (bool, f32)) -> Result<Self> {
        let info = video.info();
        let path = info.path.clone();
        let start = options.start.max(Time(0));
        let end = options.end.min(info.duration);
        let first = info
            .timecodes
            .partition_point(|&t| t <= start)
            .saturating_sub(1);
        let stop = info.timecodes.partition_point(|&t| t < end);
        if end <= start || stop <= first || stop > info.frames {
            return Err(error(t!("Elige un intervalo dentro del vídeo.")));
        }
        let mut pts = info.timecodes[first..stop].to_vec();
        pts[0] = pts[0].max(start);
        pts.push(end);
        let total = pts.len() - 1;
        let (tx, rx) = mpsc::channel();
        let cancel = Cancellation::default();
        let token = cancel.clone();
        let done = Arc::new(AtomicUsize::new(0));
        let progress = Arc::clone(&done);
        std::thread::Builder::new()
            .name("snapcue-local-ocr".into())
            .spawn(move || {
                let result = (|| {
                    token.check()?;
                    let mut media = snapcue_media::FfmsMediaService::new()?;
                    media.set_frame_cache_bytes(0);
                    media.set_tone_mapping(tone.0, tone.1);
                    let opened = media.open(&path, &AppCore::cache_dir(), &token)?;
                    if opened.frames < stop {
                        return Err(error(t!("El vídeo cambió durante el análisis.")));
                    }
                    drop(opened);
                    token.check()?;
                    let mut ocr = snapcue_ai::ppocr::PpOcr::from_env().map_err(error)?;
                    let mut tracker = Tracker::default();
                    let mut buffer = None;
                    for (i, interval) in pts.windows(2).enumerate() {
                        token.check()?;
                        if interval[0] >= interval[1] {
                            continue;
                        }
                        let frame = media.playback_frame(first + i, buffer.take())?;
                        let image =
                            crop(&frame, options.region, options.contrast).map_err(error)?;
                        buffer = Some(frame.rgba);
                        token.check()?;
                        tracker
                            .push(interval[0], interval[1], image, options.tolerant, |img| {
                                let corrected;
                                let input = if options.slope_degrees.abs() >= 0.01 {
                                    corrected =
                                        snapcue_ai::temporal::deskew(img, options.slope_degrees)?;
                                    &corrected
                                } else {
                                    img
                                };
                                ocr.recognize(input).map_err(|e| e.to_string())
                            })
                            .map_err(error)?;
                        progress.store(i + 1, Ordering::Relaxed);
                    }
                    token.check()?;
                    Ok(Report {
                        cues: tracker.cues,
                        frames: tracker.frames,
                        reads: tracker.recognized,
                    })
                })();
                if tx.send(result).is_ok() {
                    snapcue_contracts::wake::wake()
                }
            })
            .map_err(error)?;
        Ok(Self {
            cancel,
            done,
            total,
            rx,
        })
    }
    pub fn bitmap(video: &VideoState, dvd: bool, ordinal: usize) -> Result<Self> {
        let info = video.info();
        let path = info.path.clone();
        let duration = info.duration;
        let total = duration.ms().max(1) as usize;
        let (tx, rx) = mpsc::channel();
        let cancel = Cancellation::default();
        let token = cancel.clone();
        let done = Arc::new(AtomicUsize::new(0));
        let progress = Arc::clone(&done);
        std::thread::Builder::new()
            .name("snapcue-bitmap-ocr".into())
            .spawn(move || {
                let result = (|| {
                    token.check()?;
                    let mut ocr = snapcue_ai::ppocr::PpOcr::from_env().map_err(error)?;
                    let mut report = Report {
                        cues: Vec::new(),
                        frames: 0,
                        reads: 0,
                    };
                    snapcue_hwdec::bitmap::read(&path, dvd, ordinal, &token, |event| {
                        let start = event.start.max(Time(0));
                        let end = event.end.min(duration);
                        progress.store((start.ms() as usize).min(total), Ordering::Relaxed);
                        // A clear display set ends an open subtitle even when no text follows.
                        if let Some(prev) = report.cues.last_mut() {
                            prev.end = prev.end.min(start)
                        }
                        if event.rgb.is_empty() || end <= start {
                            return Ok(());
                        }
                        let image = snapcue_ai::ppocr::ColorImage::from_rgb8(
                            event.width,
                            event.height,
                            event.rgb.to_vec(),
                        )
                        .map_err(error)?;
                        token.check()?;
                        report.frames += 1;
                        let result = ocr.recognize_bitmap(&image).map_err(error)?;
                        report.reads += 1;
                        let mut confidence = 1f32;
                        let mut lines = vec![];
                        for item in &result.items {
                            let s = item.text.trim();
                            if !s.is_empty() {
                                lines.push(s);
                                confidence = confidence.min(item.confidence.clamp(0., 1.));
                            }
                        }
                        if !lines.is_empty() {
                            report.cues.push(Cue {
                                start,
                                end,
                                text: lines.join("\\N"),
                                confidence,
                                selected: true,
                            });
                        }
                        Ok(())
                    })?;
                    token.check()?;
                    report.cues.retain(|c| c.end > c.start);
                    Ok(report)
                })();
                if tx.send(result).is_ok() {
                    snapcue_contracts::wake::wake()
                }
            })
            .map_err(error)?;
        Ok(Self {
            cancel,
            done,
            total,
            rx,
        })
    }
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / self.total as f32
    }
    pub fn poll(&self) -> Option<Result<Report>> {
        match self.rx.try_recv() {
            Ok(report) => Some(report),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err(error(t!("El proceso de OCR se interrumpió.")))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timed_capture_ends_pgs_on_clear() {
        check_bitmap("SNAPCUE_BITMAP_CLIP", false);
    }

    #[test]
    fn timed_capture_obeys_dvd_duration() {
        check_bitmap("SNAPCUE_DVD_CLIP", true);
    }

    fn check_bitmap(variable: &str, dvd: bool) {
        let Some(path) = std::env::var_os(variable) else {
            return;
        };
        let v = VideoState::open(
            Path::new(&path),
            &AppCore::cache_dir(),
            &Cancellation::default(),
        )
        .unwrap();
        let scan = Scan::bitmap(&v, dvd, 0).unwrap();
        let report = scan
            .rx
            .recv_timeout(std::time::Duration::from_secs(90))
            .unwrap()
            .unwrap();
        eprintln!("Bitmap {:?}", report.cues);
        assert_eq!(report.cues.len(), 1);
        let c = &report.cues[0];
        assert!(c.text.contains("ALPHA"));
        assert_eq!((c.start, c.end), (Time::from_ms(300), Time::from_ms(1400)));
    }
    #[test]
    fn timed_capture_reads_real_burned_titles() {
        let Some(path) = std::env::var_os("SNAPCUE_OCR_CLIP") else {
            return;
        };
        let v = VideoState::open(
            Path::new(&path),
            &AppCore::cache_dir(),
            &Cancellation::default(),
        )
        .unwrap();
        let options = Options {
            region: [0.2, 0.68, 0.8, 0.97],
            start: Time::from_ms(120),
            end: Time::from_ms(1880),
            tolerant: false,
            slope_degrees: 0.,
            contrast: false,
        };
        let scan = Scan::start(&v, options, (true, 1000.)).unwrap();
        let report = scan
            .rx
            .recv_timeout(std::time::Duration::from_secs(120))
            .unwrap()
            .unwrap();
        eprintln!(
            "Scanned {}, recognized {}, cues {:?}",
            report.frames, report.reads, report.cues
        );
        assert!(report.reads < report.frames);
        assert!(
            report
                .cues
                .iter()
                .any(|c| c.text.contains("ALPHA") && c.start == options.start)
        );
        assert!(
            report
                .cues
                .iter()
                .any(|c| c.text.contains("BETA") && c.end == options.end)
        );
        assert!(report.cues.windows(2).all(|p| p[0].end <= p[1].start));
    }
}
