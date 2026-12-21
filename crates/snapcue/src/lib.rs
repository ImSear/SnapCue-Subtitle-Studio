//! SnapCue: Subtitle Studio: desktop application (egui/eframe window on wgpu).
//!
//! This crate assembles the real services (`snapcue-app`) and the view through
//! interfaces (`snapcue-ui`) into a Windows executable that opens video and
//! subtitles, lets you edit and save, and plays back with an audio clock.
//!
//! - [`core`]: state and operations without egui (tested with real media).
//! - [`ports_real`]: adapters for the `snapcue-ui` ports on top of `core`.
//! - [`gui`]: eframe window; `snapcue [video] [subtitles]`.

pub mod altgr;
pub mod brand;
pub mod core;
pub mod fonts;
pub mod gallery;
pub mod gpu_share;
pub mod gpu_video;
pub mod i18n;
pub mod gui;
pub mod hwplay;
pub mod instance;
pub mod linecolor;
pub mod linetag;
pub mod migrate;
pub mod mkv;
pub mod model_download;
pub mod mp4subs;
pub mod numpad;
pub mod ocr_panel;
pub mod ports_real;
pub mod screen_picker;
pub mod select_by;
pub mod session_file;
pub mod settings;
pub mod shift;
pub mod shortcuts;
pub mod style_library;
pub mod subtext;
pub mod theme;
pub mod thumbs;
pub mod voice_modes_ui;
pub mod voice_panel;
pub mod widgets;
pub mod workspace;

/// Windowless voice self-test (`--voice-selftest [wav]`):
/// loads the DLL and the model, validates the layout and transcribes (the given WAV or
/// 2 s of silence). Returns the report lines.
pub fn voice_selftest(wav: Option<&std::path::Path>) -> Result<Vec<String>, String> {
    use snapcue_ai::vad::{detect_speech, EnergyVadParams};
    use snapcue_ai::whisper::{
        discover_model, discover_model_dir, discover_vad_model, discover_whisper_dll, list_models,
        take_log, to_mono_16k, TranscribeOptions, VadOptions, WhisperEngine,
    };
    use snapcue_contracts::Cancellation;

    let mut report = Vec::new();
    let dll = discover_whisper_dll().ok_or_else(|| {
        "whisper.dll not found (runtime/downloads/whisper-b5454-mingw/whisper.dll)".to_owned()
    })?;
    report.push(format!("whisper.dll: {}", dll.display()));
    let model = discover_model()
        .ok_or_else(|| "GGML model not found (scripts/fetch-whisper-model.ps1)".to_owned())?;
    report.push(format!("model: {}", model.display()));
    let available = discover_model_dir()
        .map(|dir| list_models(&dir))
        .unwrap_or_default();
    let names: Vec<String> = available
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    report.push(format!(
        "available models: {}",
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    ));
    match discover_vad_model() {
        Some(vad) => report.push(format!("vad silero: {}", vad.display())),
        None => report.push(
            "vad silero: not found (scripts/fetch-whisper-model.ps1 -Vad); falling back to energy"
                .to_owned(),
        ),
    }
    // Energy VAD over a synthetic signal (tone–silence–tone).
    let mut synthetic = vec![0.0f32; 8_000];
    let tone = |samples: &mut Vec<f32>, count: usize, frequency: f32| {
        let base = samples.len();
        samples.extend((0..count).map(|i| {
            let t = (base + i) as f32 / 16_000.0;
            (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.4
        }));
    };
    tone(&mut synthetic, 8_000, 300.0);
    synthetic.extend(std::iter::repeat(0.0).take(16_000));
    tone(&mut synthetic, 8_000, 300.0);
    let regions = detect_speech(&synthetic, &EnergyVadParams::default());
    report.push(format!(
        "energy vad (synthetic, {:.2} s): {} region(s)",
        synthetic.len() as f64 / 16_000.0,
        regions.len()
    ));
    for region in &regions {
        report.push(format!("  speech [{} -> {}]", region.start.ass(), region.end.ass()));
    }

    let (samples, channels, rate) = match wav {
        Some(path) => {
            let bytes = std::fs::read(path)
                .map_err(|e| format!("could not read {}: {e}", path.display()))?;
            read_wav_mono(&bytes).ok_or_else(|| "unsupported WAV (16-bit PCM)".to_owned())?
        }
        None => {
            report.push("audio: 2 s of synthetic silence (no WAV given)".to_owned());
            (vec![0.0f32; 32_000], 1u16, 16_000u32)
        }
    };
    let mono = to_mono_16k(&samples, channels, rate).map_err(|e| e.to_string())?;
    report.push(format!(
        "audio: {} mono 16 kHz samples ({:.2} s)",
        mono.len(),
        mono.len() as f64 / 16_000.0
    ));

    let mut engine = WhisperEngine::load_with_dll(&dll, &model).map_err(|e| e.to_string())?;
    report.push(format!("whisper.cpp: {}", engine.library_version()));
    engine.validate_layout()?;

    let seen = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(-1));
    let seen_cb = std::sync::Arc::clone(&seen);
    let transcription = engine
        .transcribe(
            &mono,
            &TranscribeOptions::default(),
            &move |value| {
                seen_cb.fetch_max(value, std::sync::atomic::Ordering::Relaxed);
            },
            &Cancellation::default(),
        )
        .map_err(|e| e.to_string())?;
    report.push(format!(
        "language: {}",
        transcription.language.clone().unwrap_or_else(|| "?".to_owned())
    ));
    report.push(format!("segments: {}", transcription.segments.len()));
    for segment in &transcription.segments {
        report.push(format!(
            "  [{} -> {}] {} ({:.0} %)",
            segment.start.ass(),
            segment.end.ass(),
            segment.text.trim(),
            segment.confidence * 100.0
        ));
    }
    report.push(format!(
        "maximum callback progress: {}",
        seen.load(std::sync::atomic::Ordering::Relaxed)
    ));

    // Second pass with VAD: Silero when a model is available, otherwise energy VAD.
    // Checks that the option reaches the engine and that regions/segments line up.
    let vad_options = if discover_vad_model().is_some() {
        VadOptions::silero()
    } else {
        VadOptions::Energy(EnergyVadParams::default())
    };
    let vad_result = engine.transcribe(
        &mono,
        &TranscribeOptions {
            vad: vad_options,
            ..TranscribeOptions::default()
        },
        &|_| {},
        &Cancellation::default(),
    );
    match vad_result {
        Ok(transcription) => {
            report.push(format!(
                "vad: {} speech region(s); {} segment(s) after VAD",
                engine.last_vad_segments().len(),
                transcription.segments.len()
            ));
            if let Some(note) = engine.last_vad_note() {
                report.push(format!("vad notice: {note}"));
            }
        }
        Err(error) => report.push(format!("vad: skipped ({error})")),
    }

    let log = take_log();
    if !log.is_empty() {
        report.push(format!("whisper.cpp log: {} lines", log.len()));
    }
    Ok(report)
}

/// Reads a 16-bit PCM WAV (mono or stereo) and returns the interleaved samples.
fn read_wav_mono(bytes: &[u8]) -> Option<(Vec<f32>, u16, u32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut channels = 1u16;
    let mut rate = 16_000u32;
    let mut bits = 16u16;
    let mut data: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let body = &bytes[offset + 8..(offset + 8 + size).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            channels = u16::from_le_bytes(body[2..4].try_into().ok()?);
            rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
            bits = u16::from_le_bytes(body[14..16].try_into().ok()?);
        } else if id == b"data" {
            data = Some(body);
        }
        offset += 8 + size + (size & 1);
    }
    if bits != 16 || channels == 0 {
        return None;
    }
    let data = data?;
    let samples: Vec<f32> = data
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0)
        .collect();
    Some((samples, channels, rate))
}
