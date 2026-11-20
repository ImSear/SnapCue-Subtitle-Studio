//! Audio output with cpal (WASAPI on Windows) and playback clock.
//!
//! `AudioPlayer` opens the default device, sets its format (rate /
//! channels) and plays contract `AudioBuffer`s in a cpal callback.
//! The buffer must be at the device rate: `app` asks
//! `MediaService::audio(track, player.sample_rate())`, which resamples.
//!
//! The callback shares state with `Mutex` via `try_lock`: if the audio
//! thread cannot acquire the lock it writes silence instead of blocking
//! (real time). The position (`Time` in µs) advances with the frames
//! delivered to the device and serves as the playback clock.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use searsub_contracts::{error, t, tf, AudioBuffer, AudioSamples, Result, Time};
use std::sync::{Arc, Mutex};

/// Playback state shared with the cpal callback.
struct PlaybackCore {
    samples: AudioSamples,
    /// Channels of the source buffer (the destination may differ and is mixed).
    channels: u16,
    /// Device rate: the buffer already comes at this rate.
    sample_rate: u32,
    /// Frames already delivered to the device.
    cursor: usize,
    playing: bool,
    volume: f32,
}

impl PlaybackCore {
    fn new(sample_rate: u32) -> Self {
        Self {
            samples: AudioSamples::default(),
            channels: 1,
            sample_rate,
            cursor: 0,
            playing: false,
            volume: 1.0,
        }
    }

    fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    fn position_us(&self) -> i64 {
        if self.sample_rate == 0 {
            0
        } else {
            self.cursor as i64 * 1_000_000 / self.sample_rate as i64
        }
    }

    fn finished(&self) -> bool {
        !self.samples.is_empty() && self.cursor >= self.frames()
    }

    /// Fills `out` (interleaved, `out_channels` channels) with the current state.
    /// With no data or while paused it writes silence and does not advance.
    fn fill(&mut self, out: &mut [f32], out_channels: u16) {
        let out_channels = out_channels.max(1) as usize;
        let frames = out.len() / out_channels;
        let total = self.frames();
        for frame in 0..frames {
            let dst = &mut out[frame * out_channels..(frame + 1) * out_channels];
            if !self.playing || self.cursor >= total {
                dst.fill(0.0);
                continue;
            }
            let src_channels = self.channels as usize;
            let src = &self.samples[self.cursor * src_channels..(self.cursor + 1) * src_channels];
            mix_frame(src, dst, self.volume);
            self.cursor += 1;
        }
    }
}

/// Mixes a source frame → destination applying volume.
/// - same channels: copy
/// - mono → N: replicate
/// - N → mono: average
/// - few → many: repeated pattern; many → few: take the first ones
fn mix_frame(src: &[f32], dst: &mut [f32], volume: f32) {
    match (src.len(), dst.len()) {
        (s, d) if s == d => {
            for (o, i) in dst.iter_mut().zip(src) {
                *o = *i * volume;
            }
        }
        (1, _) => dst.fill(src[0] * volume),
        (s, 1) => {
            let sum: f32 = src.iter().sum();
            dst[0] = sum / s as f32 * volume;
        }
        (s, d) if s < d => {
            for (i, o) in dst.iter_mut().enumerate() {
                *o = src[i % s] * volume;
            }
        }
        (s, d) => {
            for (o, i) in dst.iter_mut().zip(&src[..d]) {
                *o = *i * volume;
            }
            let _ = s;
        }
    }
}

/// Sample rate of the default output device, without opening a stream.
///
/// Lets audio be decoded on a worker thread before creating the
/// [`AudioPlayer`], whose cpal stream must be created on and live in the thread that
/// uses it (the UI).
pub fn default_output_sample_rate() -> Option<u32> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    device
        .default_output_config()
        .ok()
        .map(|config| config.sample_rate().0)
}

/// Player on the default output device.
pub struct AudioPlayer {
    /// The stream must stay alive while it plays.
    _stream: cpal::Stream,
    core: Arc<Mutex<PlaybackCore>>,
    device_name: String,
    sample_rate: u32,
    channels: u16,
}

impl AudioPlayer {
    /// Opens the default output device with its native format.
    pub fn open_default() -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| error(t!("no hay dispositivo de audio de salida")))?;
        let device_name = device.name().map_err(|e| error(tf!("audio: {e}", e = e)))?;

        let supported = device
            .default_output_config()
            .map_err(|e| error(tf!("audio: formato por defecto no disponible: {e}", e = e)))?;
        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels();
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let core = Arc::new(Mutex::new(PlaybackCore::new(sample_rate)));
        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(&device, &config, Arc::clone(&core)),
            SampleFormat::I16 => build_stream::<i16>(&device, &config, Arc::clone(&core)),
            SampleFormat::U16 => build_stream::<u16>(&device, &config, Arc::clone(&core)),
            other => Err(error(tf!("audio: formato de muestra no soportado: {other}", other = other))),
        }?;
        stream
            .play()
            .map_err(|e| error(tf!("audio: no se pudo iniciar el stream: {e}", e = e)))?;

        Ok(Self {
            _stream: stream,
            core,
            device_name,
            sample_rate,
            channels,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Device sample rate. `AudioBuffer`s must come at this
    /// rate (e.g. `MediaService::audio(track, player.sample_rate())`).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Device channels (may differ from the buffer: it is mixed).
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Replaces the current buffer and starts playing from the beginning.
    /// An empty buffer is equivalent to `stop()`.
    pub fn play(&mut self, buffer: &AudioBuffer) -> Result<()> {
        if buffer.sample_rate != self.sample_rate {
            return Err(error(tf!(
                "audio: el buffer está a {buffer_rate} Hz y el dispositivo a {device_rate} Hz; pedir el audio a la tasa del dispositivo",
                buffer_rate = buffer.sample_rate,
                device_rate = self.sample_rate
            )));
        }
        if buffer.channels == 0 {
            return Err(error(t!("audio: buffer sin canales")));
        }
        let mut core = self.lock_core()?;
        core.samples = buffer.samples.clone();
        core.channels = buffer.channels;
        core.cursor = 0;
        core.playing = !buffer.samples.is_empty();
        Ok(())
    }

    /// Pause: the clock stops where it is.
    pub fn pause(&mut self) {
        if let Ok(mut core) = self.core.lock() {
            core.playing = false;
        }
    }

    /// Resumes from the current position.
    pub fn resume(&mut self) {
        if let Ok(mut core) = self.core.lock() {
            if !core.samples.is_empty() && !core.finished() {
                core.playing = true;
            }
        }
    }

    /// Stops and returns to the start of the buffer.
    pub fn stop(&mut self) {
        if let Ok(mut core) = self.core.lock() {
            core.playing = false;
            core.cursor = 0;
        }
    }

    /// Position within the current buffer (playback clock).
    pub fn position(&self) -> Time {
        let us = self.core.lock().map(|c| c.position_us()).unwrap_or(0);
        Time(us)
    }

    pub fn is_playing(&self) -> bool {
        self.core.lock().map(|c| c.playing).unwrap_or(false)
    }

    /// `true` when the buffer reached the end (even if `playing` is still active).
    pub fn is_finished(&self) -> bool {
        self.core.lock().map(|c| c.finished()).unwrap_or(false)
    }

    /// Linear volume (1.0 = no gain). Clamped to [0, 4].
    pub fn set_volume(&mut self, volume: f32) {
        if let Ok(mut core) = self.core.lock() {
            core.volume = volume.clamp(0.0, 4.0);
        }
    }

    /// Total duration of the current buffer.
    pub fn duration(&self) -> Time {
        let us = self.core.lock().map(|c| {
            if c.sample_rate == 0 {
                0
            } else {
                c.frames() as i64 * 1_000_000 / c.sample_rate as i64
            }
        }).unwrap_or(0);
        Time(us)
    }

    fn lock_core(&self) -> Result<std::sync::MutexGuard<'_, PlaybackCore>> {
        self.core
            .lock()
            .map_err(|_| error(t!("audio: estado corrupto (mutex envenenado)")))
    }
}

/// Builds the output stream for the device's sample format.
/// The callback does not allocate (it uses a reused scratch buffer) and never blocks:
/// if it cannot take the lock it writes silence.
fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    core: Arc<Mutex<PlaybackCore>>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let out_channels = config.channels;
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if scratch.len() < data.len() {
                    scratch.resize(data.len(), 0.0);
                }
                let usable = data.len() - data.len() % out_channels as usize;
                let slice = &mut scratch[..usable];
                match core.try_lock() {
                    Ok(mut core) => core.fill(slice, out_channels),
                    Err(_) => slice.fill(0.0),
                }
                for (out, sample) in data.iter_mut().zip(slice.iter()) {
                    *out = T::from_sample(*sample);
                }
                for out in data[usable..].iter_mut() {
                    *out = T::from_sample(0.0f32);
                }
            },
            |err| eprintln!("audio: output stream error: {err}"),
            None,
        )
        .map_err(|e| error(tf!("audio: no se pudo crear el stream: {e}", e = e)))
}

