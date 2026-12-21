//! Optional local reference probes. No executable or input is downloaded.
//! Enable with SNAPCUE_REFERENCE_BIN (absolute directory containing ffmpeg
//! and ffprobe) and SNAPCUE_TEST_H264 / SNAPCUE_TEST_HEVC.
use super::{FfmsMediaService, resample};
use snapcue_contracts::{Cancellation, MediaService};
use std::{path::PathBuf, process::Command, time::Instant};

fn tool(name: &str) -> Option<Command> {
    let dir = PathBuf::from(std::env::var_os("SNAPCUE_REFERENCE_BIN")?);
    assert!(dir.is_absolute());
    let mut cmd = Command::new(dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args(["-v", "error"]);
    Some(cmd)
}

#[test]
fn local_reference_resampling() {
    if tool("ffmpeg").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.f32");
    for rate in [44100u32, 48000, 96000] {
        for hz in [997., 12000.] {
            let input: Vec<_> = (0..rate * 2)
                .map(|n| (std::f64::consts::TAU * hz * n as f64 / rate as f64).sin() as f32 * 0.5)
                .collect();
            let raw: Vec<u8> = input.iter().flat_map(|s| s.to_le_bytes()).collect();
            std::fs::write(&wav, raw).unwrap();
            let mut native =
                vec![0.; resample::resampled_len(input.len(), 1, rate, 16000).unwrap()];
            let time = Instant::now();
            resample::resample_into(&input, 1, rate, 16000, &mut native).unwrap();
            let us = time.elapsed().as_micros();
            let time = Instant::now();
            let output = tool("ffmpeg")
                .unwrap()
                .args([
                    "-nostdin",
                    "-f",
                    "f32le",
                    "-ar",
                    &rate.to_string(),
                    "-ac",
                    "1",
                    "-i",
                ])
                .arg(&wav)
                .args([
                    "-af",
                    "aresample=16000:resampler=swr",
                    "-f",
                    "f32le",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let elapsed = time.elapsed().as_millis();
            let swr: Vec<_> = output
                .stdout
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            assert_eq!(native.len(), 32000);
            assert_eq!(native.len(), swr.len());
            let rms = |s: &[f32]| {
                let body = &s[800..s.len() - 800];
                (body.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / body.len() as f64).sqrt()
            };
            eprintln!(
                "reference rate={rate} hz={hz} samples={} native_us={us} cli_ms={elapsed} native_rms={:.6} swr_rms={:.6}",
                native.len(),
                rms(&native),
                rms(&swr)
            );
            if hz < 8000. {
                assert!((rms(&native) - rms(&swr)).abs() < 0.01)
            }
        }
    }
}

#[test]
fn audio_index_without_video_preserves_the_entire_pcm_and_delay() {
    for variable in ["SNAPCUE_TEST_H264", "SNAPCUE_TEST_HEVC"] {
        let Some(file) = std::env::var_os(variable) else {
            continue;
        };
        let path = PathBuf::from(file);
        let dir = tempfile::tempdir().unwrap();
        let cancel = Cancellation::default();
        let mut normal = FfmsMediaService::new().unwrap();
        let mut audio = FfmsMediaService::new().unwrap();
        // Start from a cold index and then exercise warm reopenings.
        audio.open_audio_index(&path, dir.path(), &cancel).unwrap();
        assert!(!audio.video_decoder_open());
        let info = normal.open(&path, dir.path(), &cancel).unwrap();
        let track = info.audio_tracks[0].index;
        let mut times = [vec![], vec![]];
        for _ in 0..5 {
            let start = Instant::now();
            normal.open(&path, dir.path(), &cancel).unwrap();
            normal.release_video_decoder();
            times[0].push(start.elapsed().as_micros());
            let start = Instant::now();
            audio.open_audio_index(&path, dir.path(), &cancel).unwrap();
            times[1].push(start.elapsed().as_micros());
            assert!(!audio.video_decoder_open());
        }
        for row in &mut times {
            row.sort()
        }
        eprintln!(
            "{variable} median warm preparation full_us={} index_only_us={}",
            times[0][2], times[1][2]
        );
        for rate in [48000, 44100] {
            let full = normal.audio(track, rate, &cancel).unwrap();
            let fast = audio.audio(track, rate, &cancel).unwrap();
            assert_eq!(full.channels, fast.channels);
            assert_eq!(full.sample_rate, fast.sample_rate);
            assert!(full.samples.as_slice() == fast.samples.as_slice());
            eprintln!(
                "{variable} rate={rate} identical interleaved samples={}",
                full.samples.as_slice().len()
            );
            assert!(!audio.video_decoder_open());
        }
        assert!(audio.audio(-1, 48000, &cancel).is_err());
        cancel.cancel();
        assert!(audio.open_audio_index(&path, dir.path(), &cancel).is_err());
    }
}
#[test]
fn local_reference_index_and_audio() {
    if tool("ffprobe").is_none() {
        return;
    }
    for var in ["SNAPCUE_TEST_H264", "SNAPCUE_TEST_HEVC"] {
        let Some(file) = std::env::var_os(var) else {
            continue;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = PathBuf::from(file);
        let token = Cancellation::default();
        let mut media = FfmsMediaService::new().unwrap();
        let start = Instant::now();
        let info = media.open(&path, dir.path(), &token).unwrap();
        let cold = start.elapsed().as_millis();
        let start = Instant::now();
        let result = tool("ffprobe")
            .unwrap()
            .args([
                "-select_streams",
                "v:0",
                "-show_frames",
                "-show_entries",
                "frame=best_effort_timestamp_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(result.status.success());
        let probe = start.elapsed().as_millis();
        let list: Vec<_> = String::from_utf8_lossy(&result.stdout)
            .lines()
            .filter_map(|l| l.split(',').next()?.trim().parse::<f64>().ok())
            .map(|s| (s * 1e6).round() as i64)
            .collect();
        assert_eq!(info.frames, list.len());
        let drift = info
            .timecodes
            .iter()
            .zip(&list)
            .map(|(a, b)| (a.0 - info.timecodes[0].0 - (b - list[0])).abs())
            .max()
            .unwrap();
        for i in [0, info.frames - 1, info.frames / 3, info.frames / 2, 1] {
            let frame = media.frame(i).unwrap();
            assert_eq!(frame.pts, info.timecodes[i]);
            assert_eq!((frame.width, frame.height), (info.width, info.height));
        }
        let a = media
            .audio(info.audio_tracks[0].index, 48000, &token)
            .unwrap();
        let pcm = tool("ffmpeg")
            .unwrap()
            .args(["-nostdin", "-i"])
            .arg(&path)
            .args([
                "-map", "0:a:0", "-t", "120", "-ar", "48000", "-ac", "1", "-f", "f32le", "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(pcm.status.success());
        let frames = (a.samples.as_slice().len() / a.channels as usize).min(48000 * 120);
        eprintln!(
            "reference {var} frames={} max_delta_us={drift} index_ms={cold} probe_cli_ms={probe} tracks={} samples_ffms={frames} samples_ffmpeg={}",
            list.len(),
            info.audio_tracks.len(),
            pcm.stdout.len() / 4
        );
        assert!(drift <= 1000);
    }
}
