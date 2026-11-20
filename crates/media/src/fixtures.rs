//! Synthetic media generators for tests and manual demos.
//!
//! Shared by the crate's integration tests, the GUI walkthrough tests and the
//! `make_demo_media` example (used to produce the video/audio files for the
//! manual acceptance walkthrough). The reference checkouts do not ship video
//! samples, so these helpers build tiny deterministic files: Y4M (raw YUV420
//! video), WAV (16-bit PCM) and a minimal AVI with one RGB video stream plus
//! PCM audio.
//!
//! Not used during normal playback: the module is pure `std` test support.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// Brightness of frame `index` in generated Y4M files (limited range 16..235).
pub fn y4m_luma(index: usize, frames: usize) -> u8 {
    let frames = frames.max(2) - 1;
    (16 + (index as u32 * 219 / frames as u32)) as u8
}

/// Expected RGB gray after limited-range YUV -> full-range RGB conversion.
pub fn y4m_expected_gray(index: usize, frames: usize) -> u8 {
    let luma = y4m_luma(index, frames) as f32;
    ((luma - 16.0) * 255.0 / 219.0).round().clamp(0.0, 255.0) as u8
}

/// Writes an uncompressed YUV420 Y4M file with uniform (gray) frames.
pub fn write_y4m(
    path: &Path,
    width: usize,
    height: usize,
    fps: u32,
    frames: usize,
) -> std::io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    write!(file, "YUV4MPEG2 W{width} H{height} F{fps}:1 Ip A1:1 C420mpeg2\n")?;
    for index in 0..frames {
        file.write_all(b"FRAME\n")?;
        file.write_all(&vec![y4m_luma(index, frames); width * height])?;
        file.write_all(&vec![128u8; width * height / 4])?;
        file.write_all(&vec![128u8; width * height / 4])?;
    }
    file.flush()
}

/// Appends one more gray frame to an existing Y4M file (same parameters).
pub fn append_y4m_frame(
    path: &Path,
    width: usize,
    height: usize,
    luma: u8,
) -> std::io::Result<()> {
    let mut file = BufWriter::new(std::fs::OpenOptions::new().append(true).open(path)?);
    file.write_all(b"FRAME\n")?;
    file.write_all(&vec![luma; width * height])?;
    file.write_all(&vec![128u8; width * height / 4])?;
    file.write_all(&vec![128u8; width * height / 4])?;
    file.flush()
}

/// Writes a PCM16 WAVE file with a sine tone (same signal in every channel).
pub fn write_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    frequency: f32,
    amplitude: f32,
) -> std::io::Result<()> {
    let data_bytes = frames * channels as usize * 2;
    let block_align = channels * 2;
    let mut file = BufWriter::new(File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&((36 + data_bytes) as u32).to_le_bytes())?;
    file.write_all(b"WAVE")?;
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?; // PCM
    file.write_all(&channels.to_le_bytes())?;
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&(sample_rate * block_align as u32).to_le_bytes())?;
    file.write_all(&block_align.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&(data_bytes as u32).to_le_bytes())?;
    for frame in 0..frames {
        let phase = 2.0 * std::f32::consts::PI * frequency * frame as f32 / sample_rate as f32;
        let sample = (amplitude * phase.sin() * i16::MAX as f32) as i16;
        for _ in 0..channels {
            file.write_all(&sample.to_le_bytes())?;
        }
    }
    file.flush()
}

fn fourcc(value: &[u8; 4]) -> &[u8; 4] {
    value
}

fn write_chunk(writer: &mut impl Write, id: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    writer.write_all(fourcc(id))?;
    writer.write_all(&(data.len() as u32).to_le_bytes())?;
    writer.write_all(data)?;
    if data.len() % 2 == 1 {
        writer.write_all(&[0u8])?;
    }
    Ok(())
}

fn write_list(writer: &mut impl Write, kind: &[u8; 4], body: &[u8]) -> std::io::Result<()> {
    writer.write_all(b"LIST")?;
    writer.write_all(&((body.len() + 4) as u32).to_le_bytes())?;
    writer.write_all(kind)?;
    writer.write_all(body)?;
    Ok(())
}

/// Minimal AVI with one uncompressed 24-bit RGB video stream (bottom-up DIB)
/// and one 16-bit PCM audio stream. Frames are uniform gray per frame so the
/// decoder output can be verified.
pub fn write_avi(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    video_frames: usize,
    channels: u16,
    sample_rate: u32,
    audio_frames: usize,
) -> std::io::Result<()> {
    let frame_bytes = (width * height * 3) as usize;
    let block_align = channels * 2;
    let block_align_usize = block_align as usize;
    let block_align_u32 = block_align as u32;

    // Video payloads (bottom-up rows for BI_RGB).
    let mut video_payloads: Vec<Vec<u8>> = Vec::new();
    for index in 0..video_frames {
        let gray = y4m_luma(index, video_frames.max(2));
        let mut payload = vec![0u8; frame_bytes];
        for pixel in payload.chunks_exact_mut(3) {
            pixel.copy_from_slice(&[gray, gray, gray]);
        }
        video_payloads.push(payload);
    }
    // Audio payload (sine, 16-bit, interleaved).
    let mut audio_payload = Vec::with_capacity(audio_frames * channels as usize * 2);
    for frame in 0..audio_frames {
        let phase = 2.0 * std::f32::consts::PI * 440.0 * frame as f32 / sample_rate as f32;
        let sample = (0.5 * phase.sin() * i16::MAX as f32) as i16;
        for _ in 0..channels {
            audio_payload.extend_from_slice(&sample.to_le_bytes());
        }
    }

    // hdrl
    let mut hdrl = Vec::new();
    {
        let mut avih = Vec::new();
        avih.extend_from_slice(&(1_000_000u32 / fps).to_le_bytes()); // microsec per frame
        avih.extend_from_slice(&0u32.to_le_bytes()); // max bytes per sec
        avih.extend_from_slice(&0u32.to_le_bytes()); // padding
        avih.extend_from_slice(&0x10u32.to_le_bytes()); // AVIF_HASINDEX
        avih.extend_from_slice(&(video_frames as u32).to_le_bytes());
        avih.extend_from_slice(&0u32.to_le_bytes()); // initial frames
        avih.extend_from_slice(&2u32.to_le_bytes()); // streams
        avih.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
        avih.extend_from_slice(&width.to_le_bytes());
        avih.extend_from_slice(&height.to_le_bytes());
        avih.extend_from_slice(&[0u8; 16]); // reserved
        write_chunk(&mut hdrl, b"avih", &avih)?;

        // Video stream list.
        let mut video_strl = Vec::new();
        {
            let mut strh = Vec::new();
            strh.extend_from_slice(b"vids");
            strh.extend_from_slice(b"DIB ");
            strh.extend_from_slice(&0u32.to_le_bytes()); // flags
            strh.extend_from_slice(&0u16.to_le_bytes()); // priority
            strh.extend_from_slice(&0u16.to_le_bytes()); // language
            strh.extend_from_slice(&0u32.to_le_bytes()); // initial frames
            strh.extend_from_slice(&1u32.to_le_bytes()); // scale
            strh.extend_from_slice(&fps.to_le_bytes()); // rate
            strh.extend_from_slice(&0u32.to_le_bytes()); // start
            strh.extend_from_slice(&(video_frames as u32).to_le_bytes()); // length
            strh.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
            strh.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // quality -1
            strh.extend_from_slice(&0u32.to_le_bytes()); // sample size
            strh.extend_from_slice(&[0u8; 8]); // rcFrame
            write_chunk(&mut video_strl, b"strh", &strh)?;

            let mut strf = Vec::new();
            strf.extend_from_slice(&40u32.to_le_bytes()); // biSize
            strf.extend_from_slice(&(width as i32).to_le_bytes());
            strf.extend_from_slice(&(height as i32).to_le_bytes());
            strf.extend_from_slice(&1u16.to_le_bytes());
            strf.extend_from_slice(&24u16.to_le_bytes());
            strf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
            strf.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
            strf.extend_from_slice(&[0u8; 16]);
            write_chunk(&mut video_strl, b"strf", &strf)?;
        }
        write_list(&mut hdrl, b"strl", &video_strl)?;

        // Audio stream list.
        let mut audio_strl = Vec::new();
        {
            let mut strh = Vec::new();
            strh.extend_from_slice(b"auds");
            strh.extend_from_slice(&0u32.to_le_bytes()); // handler
            strh.extend_from_slice(&0u32.to_le_bytes());
            strh.extend_from_slice(&0u16.to_le_bytes());
            strh.extend_from_slice(&0u16.to_le_bytes());
            strh.extend_from_slice(&0u32.to_le_bytes());
            strh.extend_from_slice(&1u32.to_le_bytes()); // scale
            strh.extend_from_slice(&sample_rate.to_le_bytes()); // rate
            strh.extend_from_slice(&0u32.to_le_bytes());
            strh.extend_from_slice(&(audio_frames as u32).to_le_bytes());
            strh.extend_from_slice(&((block_align_u32 * 1024) as u32).to_le_bytes());
            strh.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            strh.extend_from_slice(&block_align_u32.to_le_bytes());
            strh.extend_from_slice(&[0u8; 8]);
            write_chunk(&mut audio_strl, b"strh", &strh)?;

            let mut strf = Vec::new();
            strf.extend_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
            strf.extend_from_slice(&channels.to_le_bytes());
            strf.extend_from_slice(&sample_rate.to_le_bytes());
            strf.extend_from_slice(&(sample_rate * block_align_u32).to_le_bytes());
            strf.extend_from_slice(&block_align.to_le_bytes());
            strf.extend_from_slice(&16u16.to_le_bytes());
            strf.extend_from_slice(&0u16.to_le_bytes()); // cbSize
            write_chunk(&mut audio_strl, b"strf", &strf)?;
        }
        write_list(&mut hdrl, b"strl", &audio_strl)?;
    }

    // movi with interleaved chunks (one video frame, 1024 audio frames each).
    let mut movi = Vec::new();
    let mut idx1_entries: Vec<(u32, u32, &[u8; 4])> = Vec::new(); // (offset, size, id)
    {
        let mut video_index = 0usize;
        let mut audio_offset = 0usize;
        while video_index < video_frames || audio_offset < audio_payload.len() {
            if video_index < video_frames {
                let offset = movi.len() as u32;
                let payload = &video_payloads[video_index];
                write_chunk(&mut movi, b"00db", payload)?;
                idx1_entries.push((offset + 8, payload.len() as u32, b"00db"));
                video_index += 1;
            }
            if audio_offset < audio_payload.len() {
                let end = (audio_offset + 1024 * block_align_usize).min(audio_payload.len());
                let offset = movi.len() as u32;
                write_chunk(&mut movi, b"01wb", &audio_payload[audio_offset..end])?;
                idx1_entries.push((offset + 8, (end - audio_offset) as u32, b"01wb"));
                audio_offset = end;
            }
        }
    }
    // idx1 offsets are relative to the start of the movi LIST data area.
    let mut idx1 = Vec::new();
    for (offset, size, id) in &idx1_entries {
        idx1.extend_from_slice(fourcc(id));
        idx1.extend_from_slice(&0x10u32.to_le_bytes()); // AVIIF_KEYFRAME
        idx1.extend_from_slice(&offset.to_le_bytes());
        idx1.extend_from_slice(&size.to_le_bytes());
    }

    let mut body = Vec::new();
    write_list(&mut body, b"hdrl", &hdrl)?;
    write_list(&mut body, b"movi", &movi)?;
    write_chunk(&mut body, b"idx1", &idx1)?;

    let mut file = BufWriter::new(File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&((body.len() + 4) as u32).to_le_bytes())?;
    file.write_all(b"AVI ")?;
    file.write_all(&body)?;
    file.flush()
}
