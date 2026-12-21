//! Account for shared PCM once. Mapped data is not private resident memory.
use super::*;
use snapcue_contracts::AudioSamples;

#[derive(Default, Debug)]
pub struct VideoMemory {
    pub host: usize,
    pub mapped: usize,
    pub textures: usize,
}

impl VideoState {
    pub fn reset_memory_budget(&self) {
        if let Some(hw) = &self.hw {
            hw.set_memory_budget(336)
        }
    }
    fn memory(&self) -> VideoMemory {
        let mut m = VideoMemory::default();
        let (host, textures) = self
            .hw
            .as_ref()
            .map(|h| h.cache_usage())
            .unwrap_or_default();
        m.host = host;
        m.textures = textures;
        let mut previous = None;
        for data in [
            self.playback_audio.as_ref(),
            self.analysis.as_ref().map(|a| a.buffer()),
        ]
        .into_iter()
        .flatten()
        {
            let ptr = data.samples.as_slice().as_ptr();
            if previous == Some(ptr) {
                continue;
            }
            previous = Some(ptr);
            let bytes = std::mem::size_of_val(data.samples.as_slice());
            match &data.samples {
                AudioSamples::Ram(_) => m.host += bytes,
                AudioSamples::Stored(_) => m.mapped += bytes,
            }
        }
        m
    }
}

fn budget(free: u64, reserve: u64, busy: bool, parked: usize) -> usize {
    let spare = free.saturating_sub(reserve);
    match spare {
        0..=512 => 112,
        513..=1536 => 160,
        1537..=3072 => 224,
        _ if busy => 240,
        _ if parked > 0 => 288,
        _ => 336,
    }
}

impl AppCore {
    /// Called by the existing memory timer, never on the decoding hot path.
    pub fn balance_media(&mut self, free: u64, reserve: u64, ocr: bool) {
        self.balance_retained_media(free, reserve, ocr, 0);
    }

    pub fn balance_retained_media(&mut self, free: u64, reserve: u64, busy: bool, retained: usize) {
        let allowance = free.saturating_sub(reserve);
        // Include full-resolution surfaces kept by the UI to make tab changes seamless.
        // Never evict the active picture or change bit depth to meet this target.
        let other_mib = retained.div_ceil(1 << 20);
        let limit = budget(free, reserve, busy, self.parked_videos.len())
            .saturating_sub(other_mib).max(112);
        if let Some(hw) = self.video.as_ref().and_then(|v| v.hw.as_ref()) {
            hw.set_memory_budget(limit);
        }
        // The inactive cache is reconstructible. Do not touch open projects,
        // draft files, mapped audio files, source paths or timeline positions.
        let cap = (allowance / 8).clamp(16, 128) as usize * (1 << 20);
        while !self.parked_videos.is_empty()
            && self
                .parked_videos
                .iter()
                .map(|p| p.video.memory().host)
                .sum::<usize>()
                > cap
        {
            self.parked_videos.remove(0);
        }
    }

    pub fn media_usage(&self) -> Vec<(&Path, VideoMemory)> {
        self.video
            .iter()
            .chain(self.parked_videos.iter().map(|p| &p.video))
            .map(|v| (v.info.path.as_path(), v.memory()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stress_five_uhd_tabs() {
        let Some(inputs) = std::env::var_os("SNAPCUE_STRESS_TABS") else {
            return;
        };
        let paths: Vec<_> = std::env::split_paths(&inputs).collect();
        assert_eq!(paths.len(), 5);
        let mut core = AppCore::new();
        core.volume = 0.;
        for (i, path) in paths.iter().enumerate() {
            if i == 0 {
                core.new_document()
            } else {
                core.new_tab()
            }
            core.open_video(path).unwrap();
            let id = core.insert_line().unwrap();
            core.update_text(id, format!("Test {i}"));
        }
        let mut times = vec![];
        for n in 0..100 {
            let t = Instant::now();
            let i = n % 5;
            assert!(core.switch_tab(i));
            while core.is_opening() || core.is_loading_audio() {
                core.poll_open_video();
                assert!(t.elapsed().as_secs() < 60);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_eq!(core.document().unwrap().lines[0].text, format!("Test {i}"));
            core.balance_media(3072, 512, false);
            assert!(core.parked_video_count() <= 2);
            let video = core.video.as_mut().unwrap();
            assert_eq!(video.info.path, paths[i]);
            assert!(video.has_audio_buffer());
            let pos = Time::from_ms(800 + (n as i64 * 43) % 4000);
            video.seek(pos).unwrap();
            video.request_current_frame().unwrap();
            loop {
                if let Some(frame) = video.take_frame()
                    && frame.number == video.frame_number_at(pos)
                {
                    assert_eq!((frame.width, frame.height), (3840, 2160));
                    break;
                }
                assert!(t.elapsed().as_secs() < 60);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            video.set_volume(0.);
            video.play_from(pos).unwrap();
            while video.position().0 < pos.0 + 20_000 {
                video.poll_output(0.).unwrap();
                assert!(t.elapsed().as_secs() < 60);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            video.pause();
            times.push(t.elapsed().as_millis());
            if n % 10 == 9 {
                eprintln!("Tab transitions: {}", n + 1)
            }
        }
        times.sort();
        eprintln!(
            "100 transitions with picture and audio (ms): median {}, p95 {}, worst {}",
            times[49], times[94], times[99]
        );
    }

    #[test]
    fn working_set_adapts_without_changing_resolution() {
        assert_eq!(budget(4096, 512, false, 0), 336);
        assert!(budget(4096, 512, true, 2) < budget(4096, 512, false, 2));
        assert!(budget(1024, 512, false, 0) < budget(4096, 512, false, 2));
        assert_eq!(budget(64, 512, true, 2), 112);
    }
}
