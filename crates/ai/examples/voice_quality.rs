//! Compare a model on the same short, local f32le mono 16 kHz clip.
//! Arguments: input.f32 model-id language vad-mode output.srt models-root.
use snapcue_ai::{
    sherpa::{Provider, SherpaEngine},
    speech::{LanguageCode, SpeechEngine, SpeechOptions},
    vad::EnergyVadParams,
    whisper::{
        TranscribeOptions, VadOptions, WhisperEngine, WhisperVadParams, discover_whisper_dll,
    },
};
use snapcue_contracts::{Cancellation, Time};
use std::{io::Write, path::PathBuf, time::Instant};

fn stamp(t: Time) -> String {
    let ms = t.ms().max(0);
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [input, id, lang, vad, output, root] = args.as_slice() else {
        panic!("input.f32 model-id language vad-mode output.srt models-root")
    };
    let root = PathBuf::from(root);
    let bytes = std::fs::read(input).unwrap();
    assert!(!bytes.is_empty() && bytes.len().is_multiple_of(4));
    let audio: Vec<_> = bytes
        .chunks_exact(4)
        .map(|x| f32::from_le_bytes(x.try_into().unwrap()))
        .collect();
    let duration = audio.len() as f64 / 16000.;
    let cancel = Cancellation::default();
    let load_clock = Instant::now();
    let loading;
    let elapsed;
    let segments: Vec<(Time, Time, String)> = if let Some(file) = id.strip_prefix("ggml-") {
        let mut model = WhisperEngine::load_with_dll(
            &discover_whisper_dll().unwrap(),
            &root.join("whisper-models").join(format!("ggml-{file}.bin")),
        )
        .unwrap();
        let opts = TranscribeOptions {
            language: Some(lang.to_owned()),
            n_threads: 2,
            vad: match vad.as_str() {
                "energy" => VadOptions::Energy(EnergyVadParams::default()),
                "silero" => VadOptions::Silero {
                    model: Some(root.join("whisper-models/ggml-silero-v5.1.2.bin")),
                    params: WhisperVadParams::whisper_defaults(),
                },
                "off" => VadOptions::Off,
                _ => panic!("unknown VAD"),
            },
            ..Default::default()
        };
        loading = load_clock.elapsed();
        let start = Instant::now();
        let result = model.transcribe(&audio, &opts, &|_| {}, &cancel).unwrap();
        elapsed = start.elapsed();
        result
            .segments
            .into_iter()
            .map(|s| (s.start, s.end, s.text))
            .collect()
    } else {
        assert_eq!(vad, "off");
        let mut model = SherpaEngine::from_dir(id, &root.join("sherpa-models").join(id))
            .unwrap()
            .with_provider(Provider::Cpu)
            .with_threads(2);
        model.load().unwrap();
        let opts = SpeechOptions {
            language: Some(LanguageCode::new(lang.as_str())),
            ..Default::default()
        };
        loading = load_clock.elapsed();
        let start = Instant::now();
        let result = model.transcribe(&audio, &opts, &|_| {}, &cancel).unwrap();
        elapsed = start.elapsed();
        result
            .into_iter()
            .map(|s| (s.start, s.end, s.text))
            .collect()
    };
    let mut dest = std::fs::File::create_new(output).unwrap();
    for (i, (a, b, text)) in segments.iter().enumerate() {
        writeln!(
            dest,
            "{}\n{} --> {}\n{}\n",
            i + 1,
            stamp(*a),
            stamp(*b),
            text.trim()
        )
        .unwrap();
    }
    println!(
        "{}",
        serde_json::json!({"model":id,"lang":lang,"vad":vad,"duration_s":duration,
        "load_ms":loading.as_millis(),"process_ms":elapsed.as_millis(),"rtf":elapsed.as_secs_f64()/duration,
        "count":segments.len(),"first_ms":segments.first().map(|r|r.0.ms()),"last_ms":segments.last().map(|r|r.1.ms())})
    );
}
