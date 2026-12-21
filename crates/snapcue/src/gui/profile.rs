//! `SNAPCUE_PROFILE=1`: time spent building each part of the interface, averaged over 2 s and printed on stderr.
//! It measures only the frame's own code (egui's tessellation and the GPU submission come after it), which is what
//! decides how expensive a redraw is while a video plays. Off, it costs one boolean check per mark.

use eframe::egui;
use std::time::Instant;

pub(super) struct Profiler {
    enabled: bool,
    sections: Vec<(&'static str, f64)>,
    last: Option<Instant>,
    frame_start: Option<Instant>,
    window_start: Option<Instant>,
    frames: u32,
    total_ms: f64,
    worst_ms: f64,
    /// What asked for the frames of this window (file:line, from egui).
    causes: Vec<(String, u32)>,
}

impl Default for Profiler {
    fn default() -> Self {
        Self {
            enabled: std::env::var_os("SNAPCUE_PROFILE").is_some(),
            sections: Vec::new(),
            last: None,
            frame_start: None,
            window_start: None,
            frames: 0,
            total_ms: 0.0,
            worst_ms: 0.0,
            causes: Vec::new(),
        }
    }
}

impl Profiler {
    pub(super) fn begin_frame(&mut self, ctx: &egui::Context) {
        if !self.enabled {
            return;
        }
        for cause in ctx.repaint_causes() {
            let key = format!("{}:{}", cause.file.rsplit(['/', '\\']).next().unwrap_or(cause.file), cause.line);
            match self.causes.iter_mut().find(|(known, _)| *known == key) {
                Some(entry) => entry.1 += 1,
                None => self.causes.push((key, 1)),
            }
        }
        let now = Instant::now();
        self.last = Some(now);
        self.frame_start = Some(now);
        self.window_start.get_or_insert(now);
    }

    /// Time since the previous mark goes to `name`.
    pub(super) fn mark(&mut self, name: &'static str) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let ms = (now - last).as_secs_f64() * 1000.0;
        match self.sections.iter_mut().find(|(section, _)| *section == name) {
            Some(entry) => entry.1 += ms,
            None => self.sections.push((name, ms)),
        }
    }

    pub(super) fn end_frame(&mut self) {
        if !self.enabled {
            return;
        }
        self.mark("rest");
        let now = Instant::now();
        if let Some(start) = self.frame_start.take() {
            let ms = (now - start).as_secs_f64() * 1000.0;
            self.total_ms += ms;
            self.worst_ms = self.worst_ms.max(ms);
        }
        self.frames += 1;
        let Some(window) = self.window_start else {
            return;
        };
        let seconds = (now - window).as_secs_f64();
        if seconds < 2.0 {
            return;
        }
        let frames = self.frames.max(1) as f64;
        let mut parts: Vec<String> = self
            .sections
            .iter()
            .filter(|(_, ms)| *ms / frames >= 0.01)
            .map(|(name, ms)| format!("{name} {:.2}", ms / frames))
            .collect();
        parts.sort();
        eprintln!(
            "[profile] {:.1} frames/s, {:.2} ms/frame (worst {:.1}): {}",
            frames / seconds,
            self.total_ms / frames,
            self.worst_ms,
            parts.join(" · ")
        );
        if !self.causes.is_empty() {
            self.causes.sort_by(|a, b| b.1.cmp(&a.1));
            let causes: Vec<String> =
                self.causes.iter().take(6).map(|(place, count)| format!("{place} ×{count}")).collect();
            eprintln!("[profile] redraws asked by: {}", causes.join(" · "));
            self.causes.clear();
        }
        self.sections.clear();
        self.window_start = Some(now);
        self.frames = 0;
        self.total_ms = 0.0;
        self.worst_ms = 0.0;
    }
}
