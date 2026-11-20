//! Montage video track: key-frame thumbnails painted inside the clip, like the strip of a video editor.
//!
//! The strip lives in the egui context (not in the application state): it owns a [`ThumbWorker`] for the open video, the
//! uploaded textures and the key frame instants. Tiles are anchored to the start of the video so they stay put while the
//! timeline scrolls; each tile shows the key frame nearest before its centre.

use crate::thumbs::ThumbWorker;
use eframe::egui;
use searsub_contracts::MediaInfo;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// Textures kept before the ones outside the view are dropped.
const MAX_TEXTURES: usize = 600;

#[derive(Default)]
pub(super) struct ThumbStrip {
    path: Option<PathBuf>,
    worker: Option<ThumbWorker>,
    /// Key frame instants of the open video (microseconds, ascending).
    key_times: Vec<i64>,
    /// Uploaded thumbnails by key frame instant.
    textures: BTreeMap<i64, egui::TextureHandle>,
    /// Aspect ratio (width / height) of the thumbnails.
    aspect: f32,
    /// Key frames asked for and not delivered yet.
    pending: BTreeSet<i64>,
}

impl ThumbStrip {
    /// The strip shared through the egui context.
    pub(super) fn shared(ctx: &egui::Context) -> Arc<Mutex<ThumbStrip>> {
        let id = egui::Id::new("montage-thumb-strip");
        if let Some(strip) = ctx.data(|d| d.get_temp::<Arc<Mutex<ThumbStrip>>>(id)) {
            return strip;
        }
        let strip = Arc::new(Mutex::new(ThumbStrip::default()));
        ctx.data_mut(|d| d.insert_temp(id, Arc::clone(&strip)));
        strip
    }

    /// Follows the open video: a new path restarts the worker and forgets the old thumbnails.
    fn sync(&mut self, info: &MediaInfo) {
        if self.path.as_deref() == Some(info.path.as_path()) {
            return;
        }
        self.path = Some(info.path.clone());
        self.worker = ThumbWorker::spawn(info.path.clone());
        self.textures.clear();
        self.pending.clear();
        self.aspect = info.width.max(1) as f32 / info.height.max(1) as f32;
        let mut times: Vec<i64> = info.keyframes.iter().filter_map(|&frame| info.timecodes.get(frame)).map(|t| t.0).collect();
        times.sort_unstable();
        times.dedup();
        self.key_times = times;
    }

    /// Key frame instant to show at `seconds`: the nearest one at or before it.
    fn key_at(&self, seconds: f64) -> Option<i64> {
        let us = (seconds * 1e6) as i64;
        let after = self.key_times.partition_point(|&k| k <= us);
        self.key_times.get(after.saturating_sub(1)).copied()
    }

    /// Paints the thumbnails inside `clip`. `x_of` maps seconds to screen x and `seconds_of` the reverse. Returns whether
    /// at least one image was drawn (so the caller can add a scrim behind its label).
    pub(super) fn paint(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        clip: egui::Rect,
        info: &MediaInfo,
        x_of: impl Fn(f64) -> f32,
        seconds_of: impl Fn(f32) -> f64,
    ) -> bool {
        self.sync(info);
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        for thumb in worker.poll() {
            let image = egui::ColorImage::from_rgba_unmultiplied([thumb.width as usize, thumb.height as usize], &thumb.rgba);
            self.aspect = thumb.width as f32 / thumb.height.max(1) as f32;
            let texture = ctx.load_texture(format!("thumb-{}", thumb.time_us), image, egui::TextureOptions::LINEAR);
            self.pending.remove(&thumb.time_us);
            self.textures.insert(thumb.time_us, texture);
        }
        let inner = clip.shrink(1.0);
        let tile_w = (inner.height() * self.aspect.max(0.5)).max(24.0);
        let origin = x_of(0.0);
        let first = ((inner.left() - origin) / tile_w).floor() as i64;
        let duration_s = info.duration.0 as f64 / 1e6;

        let mut needed: Vec<i64> = Vec::new();
        let mut drawn = false;
        let mut k = first;
        loop {
            let left = origin + k as f32 * tile_w;
            if left >= inner.right() {
                break;
            }
            let tile = egui::Rect::from_min_size(egui::pos2(left, inner.top()), egui::vec2(tile_w, inner.height()));
            k += 1;
            let visible = tile.intersect(inner);
            if visible.width() < 1.0 {
                continue;
            }
            let centre_s = seconds_of(tile.center().x).clamp(0.0, duration_s);
            let Some(key) = self.key_at(centre_s) else {
                continue;
            };
            if !needed.contains(&key) {
                needed.push(key);
            }
            if let Some(texture) = self.textures.get(&key) {
                let u0 = (visible.left() - tile.left()) / tile.width();
                let u1 = (visible.right() - tile.left()) / tile.width();
                painter.image(
                    texture.id(),
                    visible,
                    egui::Rect::from_min_max(egui::pos2(u0, 0.0), egui::pos2(u1, 1.0)),
                    egui::Color32::from_gray(215),
                );
                drawn = true;
            }
        }

        let missing: Vec<i64> = needed.iter().copied().filter(|key| !self.textures.contains_key(key)).collect();
        if !missing.is_empty() {
            let wanted: BTreeSet<i64> = missing.iter().copied().collect();
            if wanted != self.pending {
                self.pending = wanted;
                worker.request(missing);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        if self.textures.len() > MAX_TEXTURES {
            let keep: BTreeSet<i64> = needed.iter().copied().collect();
            self.textures.retain(|key, _| keep.contains(key));
        }
        drawn
    }
}

