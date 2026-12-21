//! Rebind the selected track when the default output changes. Device creation
//! and any required decode stay off the GUI and audio callback threads.
use super::*;
use snapcue_platform::audio::PreparedOutput;
use std::time::Duration;

pub(super) struct OutputSource {
    track: i32,
    path: PathBuf,
    playback: Option<AudioBuffer>,
    analysis: Option<AudioBuffer>,
}

impl OutputSource {
    pub(super) fn at_rate(&self, rate: u32, cache: &Path, cancel: &Cancellation) -> Result<AudioBuffer> {
        cancel.check()?;
        // AudioBuffer clones share the sample store, including mapped files.
        for samples in [&self.playback, &self.analysis].into_iter().flatten() {
            if samples.sample_rate == rate {
                return Ok(samples.clone());
            }
        }
        let mut media = snapcue_media::FfmsMediaService::new()?;
        media.open_audio_index(&self.path, cache, cancel)?;
        media.audio(self.track, rate, cancel)
    }
}

pub(super) struct Reconnect {
    rx: mpsc::Receiver<Result<(PreparedOutput, AudioBuffer)>>,
    cancel: Cancellation,
}

impl Drop for Reconnect {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl VideoState {
    pub(super) fn output_source(&self) -> Option<OutputSource> {
        Some(OutputSource {
            track: self.active_audio_track?,
            path: self.info.path.clone(),
            playback: self.playback_audio.clone(),
            analysis: self.analysis.as_ref().map(|analysis| analysis.buffer().clone()),
        })
    }

    pub(super) fn invalidate_audio_resume(&mut self) {
        self.resume_in_place = false;
        self.output_change = None;
        self.output_probe = None;
    }

    pub(super) fn install_output(&mut self, player: AudioPlayer, samples: Option<AudioBuffer>) -> Result<()> {
        let position = self.position();
        self.invalidate_audio_resume();
        if let Some(old) = self.player.as_mut() {
            old.pause();
        }
        self.player = Some(player);
        self.playback_audio = samples;
        if self.is_playing() {
            self.start_at(position)?;
            self.output_probe = Some((Instant::now(), position));
        }
        Ok(())
    }

    pub(super) fn check_output(&mut self, starting: bool) {
        if self.active_audio_track.is_none() || self.output_change.is_some() || (!starting && !self.is_playing()) {
            return;
        }
        let failed = self.player.as_ref().is_some_and(AudioPlayer::stream_failed);
        let interval = Duration::from_secs(if self.player.is_some() { 1 } else { 5 });
        if !starting && !failed && self.output_probe.is_some_and(|(at, _)| at.elapsed() < interval) {
            return;
        }
        let position = self.position();
        let previous = self.output_probe.replace((Instant::now(), position));
        let stalled = !starting
            && previous.is_some_and(|(_, then)| then == position)
            && self.player.as_ref().is_some_and(|p| p.is_playing() && !p.is_finished());
        if let Some(player) = &self.player {
            if !stalled
                && self
                    .playback_audio
                    .as_ref()
                    .is_some_and(|b| b.sample_rate == player.sample_rate())
                && player.is_default_output()
            {
                return;
            }
        } else if snapcue_platform::default_output_sample_rate().is_none() {
            return;
        }
        self.begin_reconnect(position);
    }

    fn begin_reconnect(&mut self, position: Time) {
        let Some(source) = self.output_source() else { return };
        let (tx, rx) = mpsc::channel();
        let cancel = Cancellation::default();
        let token = cancel.clone();
        let spawn = std::thread::Builder::new()
            .name("snapcue-audio-reconnect".into())
            .spawn(move || {
                let mut lease = None;
                let result = (|| {
                    let (output, wait) = AudioPlayer::prepare_on_worker()?;
                    let buffer = source.at_rate(output.sample_rate(), &AppCore::cache_dir(), &token)?;
                    lease = Some(wait);
                    Ok((output, buffer))
                })();
                drop(source);
                if tx.send(result).is_ok() {
                    snapcue_contracts::wake::wake();
                    if let Some(wait) = lease {
                        wait();
                    }
                }
            });
        if let Some(mut player) = self.player.take() {
            player.pause();
        }
        self.resume_in_place = false;
        self.base = position;
        match spawn {
            Ok(_) => {
                self.started = None;
                self.output_change = Some(Reconnect { rx, cancel });
            }
            Err(e) => {
                eprintln!("audio: failed to start output worker: {e}");
                self.started = Some(Instant::now());
            }
        }
    }

    pub(super) fn poll_output(&mut self, volume: f32) -> Result<()> {
        let Some(change) = &self.output_change else {
            self.check_output(false);
            return Ok(());
        };
        let result = match change.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => Err(error(t!("no hay dispositivo de audio de salida"))),
            Ok(result) => result,
        };
        self.output_change = None;
        match result {
            Ok((output, samples)) => {
                let mut player = AudioPlayer::from_worker(output);
                player.set_volume(volume);
                self.install_output(player, Some(samples))
            }
            Err(e) => {
                // A disconnected headset may leave no usable device at all.
                // Let the video continue and retry later or on the next play.
                self.started = Some(Instant::now());
                self.output_probe = Some((Instant::now(), self.base));
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_device() -> Option<VideoState> {
        if snapcue_platform::default_output_sample_rate().is_none() {
            eprintln!("No default output, skipping physical stream test");
            return None;
        }
        let path = std::env::var_os("SNAPCUE_TEST_H264")
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/evidence/demo.avi"));
        let mut video = VideoState::open(&path, &AppCore::cache_dir(), &Cancellation::default()).unwrap();
        assert!(video.player.as_ref().unwrap().is_default_output());
        video.set_volume(0.);
        Some(video)
    }

    fn advances(video: &mut VideoState, start: Time) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while video.position().0 < start.0 + 55_000 {
            assert!(Instant::now() < deadline, "audio clock stuck at {:?}", video.position());
            video.poll_output(0.).unwrap();
            std::thread::sleep(Duration::from_millis(8));
        }
        let player = video.player.as_ref().unwrap();
        assert!(player.is_playing());
        assert!(player.position().0 > 0);
        assert!(player.is_default_output());
    }

    #[test]
    fn paused_same_line_resumes_on_a_fresh_device_without_a_seek() {
        let Some(mut video) = with_device() else { return };
        let start = Time::from_ms(1200);
        video.play_from(start).unwrap();
        advances(&mut video, start);
        video.pause();
        assert!(video.resume_in_place);
        let paused = video.position();
        let track = video.active_audio_track();
        video
            .reopen_audio_device(0., &AppCore::cache_dir(), &Cancellation::default())
            .unwrap();
        assert!(!video.resume_in_place);
        assert_eq!(video.position(), paused);
        assert_eq!(video.active_audio_track(), track);
        video.resume().unwrap();
        advances(&mut video, paused);
        video.pause();
        let paused = video.position();
        // A healthy, same-rate output may still have lost its queued samples.
        video.player.as_mut().unwrap().clear_buffer();
        video.set_volume(0.);
        video.resume().unwrap();
        advances(&mut video, paused);
        video.pause();
    }

    #[test]
    fn different_device_rate_keeps_the_requested_start_and_uses_the_new_rate() {
        let Some(mut video) = with_device() else { return };
        let rate = video.player.as_ref().unwrap().sample_rate();
        let other = if rate == 44_100 { 48_000 } else { 44_100 };
        let source = video.output_source().unwrap();
        let cancel = Cancellation::default();
        let cache = AppCore::cache_dir();
        let original = source.at_rate(rate, &cache, &cancel).unwrap();
        assert_eq!(
            original.samples.as_ptr(),
            video.playback_audio.as_ref().unwrap().samples.as_ptr()
        );
        // Recreate the old device's buffer without modifying the OS default.
        video.playback_audio = Some(source.at_rate(other, &cache, &cancel).unwrap());
        let start = Time::from_ms(1500);
        video.play_from(start).unwrap();
        assert!(video.output_change.is_some());
        std::thread::sleep(Duration::from_millis(65));
        assert_eq!(video.position(), start);
        advances(&mut video, start);
        assert_eq!(video.playback_audio.as_ref().unwrap().sample_rate, rate);
        video.pause();
        video.begin_reconnect(video.position());
        let latest = Time::from_ms(2500);
        video.play_from(latest).unwrap();
        advances(&mut video, latest);
        assert_eq!(video.base, latest);
        video.pause();
        video.begin_reconnect(video.position());
        video.park();
        assert!(video.output_change.is_none() && video.player.is_none());
    }
}
