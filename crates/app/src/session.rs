//! Playback session: audio clock + current frame.
//!
//! [`PlaybackSession`] plays the decoded audio at the device's rate
//! (cpal/WASAPI) and uses its position as the video clock
//! (`docs/IMPLEMENTATION.md`: "audio clock during playback"). Without an
//! audio device it uses a fallback monotonic clock, and without an audio track
//! it plays video only.
//!
//! `seek` does not move the stream: it re-decodes/cuts the buffer from the
//! requested time, and `play()` continues from there.

use crate::PlaybackEngine;
use searsub_contracts::{
    error, t, AudioBuffer, Cancellation, Error, MediaInfo, Result, Time, VideoFrame,
};
use searsub_platform::AudioPlayer;
use std::{path::Path, time::Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Stopped,
    Playing,
    Paused,
}

/// Player for a media opened by [`PlaybackEngine`].
pub struct PlaybackSession {
    engine: PlaybackEngine,
    player: Option<AudioPlayer>,
    /// Full audio decoded at the device's rate (cut when seeking).
    audio: Option<AudioBuffer>,
    audio_track: Option<i32>,
    state: State,
    /// Position where the current segment started (base of the audio clock).
    base: Time,
    /// Monotonic clock used when there is no audio output.
    started: Option<Instant>,
    /// Frozen position when not in `Playing`.
    paused_at: Time,
}

impl PlaybackSession {
    /// Opens media + subtitles + audio by default.
    pub fn open(path: &Path, cache_dir: &Path, cancel: &Cancellation) -> Result<Self> {
        let engine = PlaybackEngine::open_default(path, cache_dir, cancel)?;
        Self::new(engine, cancel)
    }

    /// Same as `open` but with the engine already built (tests or alternative
    /// services). Audio is optional: a decoding failure or the absence of a
    /// device degrades playback to silent playback.
    pub fn new(mut engine: PlaybackEngine, cancel: &Cancellation) -> Result<Self> {
        cancel.check()?;
        let track = engine.info().audio_tracks.first().map(|t| t.index);
        let mut player = None;
        let mut audio = None;
        if let Some(index) = track {
            match AudioPlayer::open_default() {
                Ok(device) => match engine.audio(index, device.sample_rate(), cancel) {
                    Ok(buffer) => {
                        player = Some(device);
                        audio = Some(buffer);
                    }
                    Err(e) if matches!(e, Error::Cancelled) => return Err(e),
                    Err(e) => {
                        eprintln!("app: audio could not be decoded ({e}); playback without sound");
                    }
                },
                Err(e) => {
                    eprintln!("app: no audio output ({e}); playback without sound");
                }
            }
        }
        Ok(Self {
            audio_track: player.is_some().then_some(track).flatten(),
            engine,
            player,
            audio,
            state: State::Stopped,
            base: Time(0),
            started: None,
            paused_at: Time(0),
        })
    }

    pub fn info(&self) -> &MediaInfo {
        &self.engine.info()
    }

    pub fn duration(&self) -> Time {
        self.engine.duration()
    }

    pub fn has_audio(&self) -> bool {
        self.player.is_some()
    }

    pub fn audio_track(&self) -> Option<i32> {
        self.audio_track
    }

    pub fn is_playing(&self) -> bool {
        self.state == State::Playing
    }

    /// `true` when the clock reached the end of the media.
    pub fn is_finished(&self) -> bool {
        self.state == State::Playing && self.position().0 >= self.duration().0
    }

    /// Current position: audio clock if there is output, monotonic if not.
    pub fn position(&self) -> Time {
        let raw = match self.state {
            State::Playing => {
                if let (Some(player), Some(_)) = (&self.player, &self.audio) {
                    Time(self.base.0 + player.position().0)
                } else if let Some(started) = self.started {
                    Time(self.base.0 + started.elapsed().as_micros() as i64)
                } else {
                    self.base
                }
            }
            State::Stopped | State::Paused => self.paused_at,
        };
        Time(raw.0.min(self.duration().0))
    }

    /// Starts playback from `time` (limited to the media).
    pub fn play_from(&mut self, time: Time) -> Result<()> {
        let time = Time(time.0.clamp(0, self.duration().0));
        if let (Some(player), Some(buffer)) = (self.player.as_mut(), self.audio.as_ref()) {
            player.play(&slice_audio(buffer, time)?)?;
        }
        self.base = time;
        self.started = Some(Instant::now());
        self.paused_at = time;
        self.state = State::Playing;
        Ok(())
    }

    /// Resumes from the current position (or starts if it was stopped).
    pub fn resume(&mut self) -> Result<()> {
        match self.state {
            State::Playing => Ok(()),
            State::Paused => {
                if let (Some(player), Some(_)) = (self.player.as_mut(), self.audio.as_ref()) {
                    // The audio clock continues its buffer; `base` does not change.
                    player.resume();
                } else {
                    self.base = self.paused_at;
                    self.started = Some(Instant::now());
                }
                self.state = State::Playing;
                Ok(())
            }
            State::Stopped => self.play_from(Time(0)),
        }
    }

    /// Pause: the clock is frozen until `resume`.
    pub fn pause(&mut self) {
        if self.state == State::Playing {
            self.paused_at = self.position();
            if let Some(player) = self.player.as_mut() {
                player.pause();
            }
            self.state = State::Paused;
        }
    }

    /// Stops and returns to the start.
    pub fn stop(&mut self) {
        if let Some(player) = self.player.as_mut() {
            player.stop();
        }
        self.state = State::Stopped;
        self.base = Time(0);
        self.paused_at = Time(0);
        self.started = None;
    }

    /// Frame at the current time, with the current subtitles.
    pub fn frame(&mut self) -> Result<VideoFrame> {
        let time = self.position();
        self.engine.frame_at(time)
    }

    /// Replaces the full ASS text (after each edit of the document).
    pub fn set_subtitles(&mut self, ass: impl Into<String>) {
        self.engine.set_subtitles(ass);
    }

    pub fn set_volume(&mut self, volume: f32) {
        if let Some(player) = self.player.as_mut() {
            player.set_volume(volume);
        }
    }

    pub fn engine(&self) -> &PlaybackEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut PlaybackEngine {
        &mut self.engine
    }
}

/// A shared view of the tail of a buffer: it keeps the original samples (in RAM or in a mapped file) alive instead of
/// copying them, so starting playback in the middle of a long track costs nothing.
#[derive(Debug)]
struct AudioSuffix {
    samples: searsub_contracts::AudioSamples,
    start: usize,
}

impl searsub_contracts::SampleStore for AudioSuffix {
    fn samples(&self) -> &[f32] {
        &self.samples[self.start..]
    }
}

/// Audio buffer cut from `from` (the rest of the media), without copying the samples.
pub fn slice_audio(buffer: &AudioBuffer, from: Time) -> Result<AudioBuffer> {
    if buffer.channels == 0 {
        return Err(error(t!("audio: buffer sin canales")));
    }
    let channels = buffer.channels as usize;
    let frames = buffer.samples.len() / channels;
    let start = (from.0.max(0) as i128 * buffer.sample_rate as i128 / 1_000_000) as usize;
    let start = start.min(frames) * channels;
    Ok(AudioBuffer {
        sample_rate: buffer.sample_rate,
        channels: buffer.channels,
        samples: searsub_contracts::AudioSamples::Stored(std::sync::Arc::new(AudioSuffix {
            samples: buffer.samples.clone(),
            start,
        })),
    })
}

