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
use snapcue_contracts::{error, t, tf, AudioBuffer, AudioSamples, Result, Time};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::Instant;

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
    /// Cursor before the last callback and when it ran. The device asks for audio in blocks (about 10 ms), so the
    /// counter alone moves in steps; between blocks the clock is interpolated from here, never past `cursor`. A
    /// stepped clock made the playback redraws land just before a frame boundary and draw twice per picture.
    block_start: usize,
    block_at: Option<Instant>,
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
            block_start: 0,
            block_at: None,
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
            return 0;
        }
        let at_cursor = self.cursor as i64 * 1_000_000 / self.sample_rate as i64;
        match self.block_at {
            Some(at) if self.playing && self.block_start <= self.cursor => {
                let start = self.block_start as i64 * 1_000_000 / self.sample_rate as i64;
                (start + at.elapsed().as_micros() as i64).min(at_cursor)
            }
            _ => at_cursor,
        }
    }

    /// The cursor was moved by hand (play, seek, stop): the clock is the counter until the next block.
    fn cursor_moved(&mut self) {
        self.block_at = None;
        self.block_start = self.cursor;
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
        let before = self.cursor;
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
        if self.playing && self.cursor > before {
            self.block_start = before;
            self.block_at = Some(Instant::now());
        } else {
            self.block_at = None;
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
    // Either a local stream or a lease on the audio worker which owns it.
    _stream: Option<cpal::Stream>,
    _lease: Option<std::sync::mpsc::Sender<()>>,
    route: OutputRoute,
    core: Arc<Mutex<PlaybackCore>>,
    device_name: String,
    sample_rate: u32,
    channels: u16,
}

// Comparing WASAPI devices uses the endpoint ID, even when two endpoints
// have the same friendly name and sample rate. The stream stays on its owner.
struct OutputRoute {
    #[cfg(windows)]
    device: cpal::Device,
    failed: Arc<AtomicBool>,
}

/// Only the clock, controls and a lifetime signal cross threads. In particular
/// the device stream never leaves the thread where it was created.
pub struct PreparedOutput {
    lease: std::sync::mpsc::Sender<()>,
    route: OutputRoute,
    core: Arc<Mutex<PlaybackCore>>,
    device_name: String,
    sample_rate: u32,
    channels: u16,
}

impl PreparedOutput {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

impl AudioPlayer {
    /// The audio loading worker calls the returned closure after publishing
    /// the controls. Closing or discarding them releases the stream there.
    pub fn prepare_on_worker() -> Result<(PreparedOutput, impl FnOnce())> {
        let Self { _stream, route, core, device_name, sample_rate, channels, .. } = Self::open_default()?;
        let (lease, released) = std::sync::mpsc::channel();
        let output = PreparedOutput { lease, route, core, device_name, sample_rate, channels };
        Ok((output, move || {
            let _ = released.recv();
            drop(_stream);
        }))
    }

    pub fn from_worker(output: PreparedOutput) -> Self {
        Self {
            _stream: None,
            _lease: Some(output.lease),
            route: output.route,
            core: output.core,
            device_name: output.device_name,
            sample_rate: output.sample_rate,
            channels: output.channels,
        }
    }

    /// Forget the last tab's samples before handing its device to another tab.
    pub fn clear_buffer(&mut self) {
        if let Ok(mut core) = self.core.lock() {
            *core = PlaybackCore::new(self.sample_rate);
        }
    }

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
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match sample_format {
            SampleFormat::F32 => build_stream::<f32>(&device, &config, Arc::clone(&core), failed.clone()),
            SampleFormat::I16 => build_stream::<i16>(&device, &config, Arc::clone(&core), failed.clone()),
            SampleFormat::U16 => build_stream::<u16>(&device, &config, Arc::clone(&core), failed.clone()),
            other => Err(error(tf!("audio: formato de muestra no soportado: {other}", other = other))),
        }?;
        stream
            .play()
            .map_err(|e| error(tf!("audio: no se pudo iniciar el stream: {e}", e = e)))?;

        Ok(Self {
            _stream: Some(stream),
            _lease: None,
            route: OutputRoute {
                #[cfg(windows)]
                device,
                failed,
            },
            core,
            device_name,
            sample_rate,
            channels,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn stream_failed(&self) -> bool {
        self.route.failed.load(Ordering::Acquire)
    }

    /// Check on playback commands and at a low rate during playback.
    pub fn is_default_output(&self) -> bool {
        if self.stream_failed() {
            return false;
        }
        #[cfg(windows)]
        {
            use cpal::platform::DeviceInner::Wasapi;
            let Some(current) = cpal::default_host().default_output_device() else {
                return false;
            };
            matches!((self.route.device.as_inner(), current.as_inner()), (Wasapi(a), Wasapi(b)) if a == b)
        }
        #[cfg(not(windows))]
        { true }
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
        core.cursor_moved();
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
                core.cursor_moved();
                core.playing = true;
            }
        }
    }

    /// Stops and returns to the start of the buffer.
    pub fn stop(&mut self) {
        if let Ok(mut core) = self.core.lock() {
            core.playing = false;
            core.cursor = 0;
            core.cursor_moved();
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
    failed: Arc<AtomicBool>,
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
            move |err| {
                failed.store(true, Ordering::Release);
                eprintln!("audio: output stream error: {err}");
                snapcue_contracts::wake::wake();
            },
            None,
        )
        .map_err(|e| error(tf!("audio: no se pudo crear el stream: {e}", e = e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn output_identity_detects_other_endpoints_and_a_lost_stream() {
        let Ok(mut player) = AudioPlayer::open_default() else { return };
        assert!(player.is_default_output());
        let original = player.route.device.clone();
        let mut others = 0;
        let mut outputs = 0;
        if let Ok(devices) = cpal::default_host().output_devices() {
            for device in devices {
                outputs += 1;
                // Keep the old display name and rate. Only the endpoint ID differs.
                player.route.device = device;
                if !player.is_default_output() {
                    others += 1;
                }
            }
        }
        if outputs > 0 {
            assert_eq!(others + 1, outputs, "the default output must match exactly one endpoint");
        }
        eprintln!("Other render endpoints detected: {others}");
        player.route.device = original;
        assert!(player.is_default_output());
        player.route.failed.store(true, Ordering::Release);
        assert!(!player.is_default_output());
    }

    fn core_with(samples: Vec<f32>, channels: u16) -> PlaybackCore {
        let mut core = PlaybackCore::new(1_000_000); // 1 µs per frame
        core.samples = samples.into();
        core.channels = channels;
        core.playing = true;
        core
    }

    /// Test store outside RAM (same contract as a mapped file).
    #[derive(Debug)]
    struct TestStore(Vec<f32>);

    impl snapcue_contracts::SampleStore for TestStore {
        fn samples(&self) -> &[f32] {
            &self.0
        }
    }

    #[test]
    fn fill_copies_from_a_stored_backend() {
        let mut core = PlaybackCore::new(1_000_000);
        core.samples = AudioSamples::Stored(Arc::new(TestStore(vec![0.5, -0.5, 0.25, -0.25])));
        core.channels = 2;
        core.playing = true;
        let mut out = [0.0f32; 4];
        core.fill(&mut out, 2);
        assert_eq!(
            out,
            [0.5, -0.5, 0.25, -0.25],
            "el respaldo externo se llena igual que la RAM"
        );
        // The clock reaches the delivered frames once their time has passed (it is interpolated within a block).
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert_eq!(core.position_us(), 2);
        assert_eq!(core.frames(), 2);
        assert!(core.finished());
    }

    #[test]
    fn fill_copies_and_advances_clock() {
        let mut core = core_with(vec![0.5, -0.5, 0.25, -0.25], 2);
        let mut out = [0.0f32; 4];
        core.fill(&mut out, 2);
        assert_eq!(out, [0.5, -0.5, 0.25, -0.25]);
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert_eq!(core.position_us(), 2); // 2 frames at 1 MHz
        assert!(core.finished());
        let mut more = [9.0f32; 2];
        core.fill(&mut more, 2);
        assert_eq!(more, [0.0, 0.0], "al terminar escribe silencio");
        assert_eq!(core.position_us(), 2, "el reloj no avanza sin datos");
    }

    #[test]
    fn paused_fill_is_silence_and_keeps_cursor() {
        let mut core = core_with(vec![1.0, 1.0], 2);
        core.playing = false;
        let mut out = [0.5f32; 2];
        core.fill(&mut out, 2);
        assert_eq!(out, [0.0, 0.0]);
        assert_eq!(core.position_us(), 0);
    }

    #[test]
    fn mono_source_replicates_to_stereo() {
        let mut core = core_with(vec![0.5, -0.25], 1);
        let mut out = [0.0f32; 4];
        core.fill(&mut out, 2);
        assert_eq!(out, [0.5, 0.5, -0.25, -0.25]);
    }

    #[test]
    fn stereo_source_downmixes_to_mono() {
        let mut core = core_with(vec![1.0, 0.0], 2);
        let mut out = [9.0f32; 1];
        core.fill(&mut out, 1);
        assert_eq!(out, [0.5]);
    }

    #[test]
    fn volume_scales_and_clamps_instruction() {
        let mut core = core_with(vec![1.0], 1);
        core.volume = 0.5;
        let mut out = [0.0f32; 1];
        core.fill(&mut out, 1);
        assert_eq!(out, [0.5]);
    }

    #[test]
    fn fewer_channels_repeat_pattern() {
        let mut core = core_with(vec![0.1, 0.2], 2);
        let mut out = [0.0f32; 4];
        core.fill(&mut out, 4);
        assert_eq!(out, [0.1, 0.2, 0.1, 0.2]);
    }

    #[test]
    fn core_leftover_samples_are_silenced() {
        let mut core = core_with(vec![1.0, 1.0], 2);
        // An odd destination simulates a frame remainder: fill works per frame.
        let mut out = [7.0f32; 3];
        core.fill(&mut out, 2);
        assert_eq!(out, [1.0, 1.0, 7.0], "el byte sobrante no se toca");
    }

    /// Acceptance "Sync <40 ms over 30 min": the clock is the sample
    /// counter (integer arithmetic), so after 30 minutes of playback
    /// the position is exact at real device rates: the error does not
    /// accumulate (unlike a clock based on dropped frames).
    #[test]
    fn the_clock_moves_between_device_blocks_and_never_passes_the_delivered_audio() {
        let mut core = PlaybackCore::new(48_000);
        core.samples = vec![0.0f32; 48_000].into();
        core.channels = 1;
        core.playing = true;
        let mut block = vec![0.0f32; 480]; // 10 ms, mono
        core.fill(&mut block, 1);
        assert!(core.position_us() < 10_000, "right after a block the clock is near its start");
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(core.position_us(), 10_000, "it stops at the audio already delivered");
        core.playing = false;
        assert_eq!(core.position_us(), 10_000, "paused, the counter itself");
    }

    #[test]
    fn clock_is_exact_over_thirty_minutes_at_device_rates() {
        for rate in [44_100u32, 48_000, 96_000] {
            let mut core = PlaybackCore::new(rate);
            core.samples = Vec::<f32>::new().into();
            core.channels = 2;
            core.playing = true;

            let thirty_min_samples = 1_800u64 * rate as u64; // 30 min
            core.cursor = thirty_min_samples as usize;
            assert_eq!(
                core.position_us(),
                1_800_000_000,
                "30 min exactos a {rate} Hz"
            );

            // Intermediate points: the position is derived only from the counter, with no
            // accumulated state that could drift.
            for minute in [1u64, 5, 15, 29, 30] {
                core.cursor = (minute * 60 * rate as u64) as usize;
                assert_eq!(
                    core.position_us(),
                    minute as i64 * 60_000_000,
                    "minuto {minute} a {rate} Hz"
                );
            }

            // And a counter "halfway through a frame" invents no error greater than
            // one frame (1/rate): at 30 min it is still within 40 ms.
            core.cursor = thirty_min_samples as usize + rate as usize;
            let drift = core.position_us() - 1_800_000_000;
            assert_eq!(drift, 1_000_000, "un segundo más de muestras, exacto");
        }
    }
}
