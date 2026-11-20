//! Subtitles embedded in MP4/MOV (`mov_text`, also called `tx3g`): lists the text tracks and
//! extracts one as SRT. Minimal reader of ISO-BMFF boxes, without dependencies.
//!
//! Only the `moov` box (sample tables) and the sample bytes of the chosen track are read.
//! Tracks of other formats (WebVTT in MP4, TTML) are listed as not editable.

use crate::t;
use crate::mkv::{SubCodec, SubTrack};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// A box: type and content (without the header).
struct BoxRef<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

/// Walks the sibling boxes of `data`.
fn boxes(data: &[u8]) -> Vec<BoxRef<'_>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size32 = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().unwrap();
        let (header, size) = match size32 {
            1 if at + 16 <= data.len() => (16usize, u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap())),
            0 => (8usize, (data.len() - at) as u64),
            n => (8usize, n),
        };
        if size < header as u64 || at as u64 + size > data.len() as u64 {
            break;
        }
        out.push(BoxRef {
            kind,
            body: &data[at + header..at + size as usize],
        });
        at += size as usize;
    }
    out
}

fn find<'a>(children: &'a [BoxRef<'a>], kind: &[u8; 4]) -> Option<&'a BoxRef<'a>> {
    children.iter().find(|b| &b.kind == kind)
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()))
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|b| u64::from_be_bytes(b.try_into().unwrap()))
}

/// Reads the whole `moov` box (it may be at the start or at the end of the file).
fn read_moov(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut position = 0u64;
    while position + 8 <= length {
        file.seek(SeekFrom::Start(position))?;
        let mut head = [0u8; 16];
        let read = file.read(&mut head)?;
        if read < 8 {
            break;
        }
        let size32 = u32::from_be_bytes(head[0..4].try_into().unwrap()) as u64;
        let kind = &head[4..8];
        let (header, size) = match size32 {
            1 if read >= 16 => (16u64, u64::from_be_bytes(head[8..16].try_into().unwrap())),
            0 => (8u64, length - position),
            n => (8u64, n),
        };
        if size < header {
            break;
        }
        if kind == b"moov" {
            if size > 512 * 1024 * 1024 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, t!("caja moov demasiado grande")));
            }
            file.seek(SeekFrom::Start(position + header))?;
            let mut moov = vec![0u8; (size - header) as usize];
            file.read_exact(&mut moov)?;
            return Ok(moov);
        }
        position += size;
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, t!("no es un archivo MP4/MOV")))
}

/// A text track with its sample tables.
struct TextTrack {
    info: SubTrack,
    timescale: u32,
    /// `(offset in the file, size)` of each sample.
    samples: Vec<(u64, u32)>,
    /// Duration of each sample in units of `timescale`.
    durations: Vec<u32>,
}

fn language_of(mdhd: &[u8]) -> (u32, String) {
    // Version 0: creation(4) modification(4) scale(4) duration(4) language(2).
    // Version 1: creation(8) modification(8) scale(4) duration(8) language(2).
    let version = mdhd.first().copied().unwrap_or(0);
    let (scale_at, lang_at) = if version == 1 { (20, 32) } else { (12, 20) };
    let scale = be32(mdhd, scale_at).unwrap_or(1000);
    let packed = mdhd.get(lang_at..lang_at + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).unwrap_or(0);
    let letters: String = [(packed >> 10) & 0x1F, (packed >> 5) & 0x1F, packed & 0x1F]
        .iter()
        .map(|c| (b'`' + *c as u8) as char)
        .collect();
    let language = if letters.chars().all(|c| c.is_ascii_lowercase()) { letters } else { "und".to_owned() };
    (scale, language)
}

fn parse_tracks(moov: &[u8]) -> Vec<TextTrack> {
    let mut out = Vec::new();
    for trak in boxes(moov).iter().filter(|b| &b.kind == b"trak") {
        let trak_children = boxes(trak.body);
        let Some(tkhd) = find(&trak_children, b"tkhd") else { continue };
        let number = if tkhd.body.first() == Some(&1) {
            be32(tkhd.body, 20)
        } else {
            be32(tkhd.body, 12)
        }
        .unwrap_or(0) as u64;
        let Some(mdia) = find(&trak_children, b"mdia") else { continue };
        let mdia_children = boxes(mdia.body);
        let handler = find(&mdia_children, b"hdlr").and_then(|h| h.body.get(8..12)).unwrap_or(&[]);
        if handler != b"sbtl" && handler != b"text" && handler != b"subt" {
            continue;
        }
        let (timescale, language) = find(&mdia_children, b"mdhd").map(|m| language_of(m.body)).unwrap_or((1000, "und".to_owned()));
        let Some(minf) = find(&mdia_children, b"minf") else { continue };
        let minf_children = boxes(minf.body);
        let Some(stbl) = find(&minf_children, b"stbl") else { continue };
        let stbl_children = boxes(stbl.body);
        // Format: the type of the first entry of `stsd`.
        let format = find(&stbl_children, b"stsd")
            .and_then(|s| s.body.get(12..16))
            .map(|f| String::from_utf8_lossy(f).into_owned())
            .unwrap_or_default();
        let codec = if format == "tx3g" { SubCodec::Srt } else { SubCodec::Other };
        // Name: `name` box inside `udta` (uncommon), if it exists.
        let name = find(&trak_children, b"udta")
            .and_then(|u| {
                let children = boxes(u.body);
                find(&children, b"name").map(|n| String::from_utf8_lossy(n.body).trim_matches('\0').to_owned())
            })
            .unwrap_or_default();

        // Sample sizes.
        let mut sizes: Vec<u32> = Vec::new();
        if let Some(stsz) = find(&stbl_children, b"stsz") {
            let fixed = be32(stsz.body, 4).unwrap_or(0);
            let count = be32(stsz.body, 8).unwrap_or(0) as usize;
            for i in 0..count {
                sizes.push(if fixed != 0 { fixed } else { be32(stsz.body, 12 + i * 4).unwrap_or(0) });
            }
        }
        // Durations.
        let mut durations: Vec<u32> = Vec::new();
        if let Some(stts) = find(&stbl_children, b"stts") {
            let entries = be32(stts.body, 4).unwrap_or(0) as usize;
            for i in 0..entries {
                let count = be32(stts.body, 8 + i * 8).unwrap_or(0);
                let delta = be32(stts.body, 12 + i * 8).unwrap_or(0);
                durations.extend(std::iter::repeat_n(delta, count as usize));
            }
        }
        // Samples per chunk and chunk offsets.
        let mut chunk_samples: Vec<(u32, u32)> = Vec::new(); // (first chunk, samples per chunk)
        if let Some(stsc) = find(&stbl_children, b"stsc") {
            let entries = be32(stsc.body, 4).unwrap_or(0) as usize;
            for i in 0..entries {
                chunk_samples.push((
                    be32(stsc.body, 8 + i * 12).unwrap_or(1),
                    be32(stsc.body, 12 + i * 12).unwrap_or(1),
                ));
            }
        }
        let mut chunk_offsets: Vec<u64> = Vec::new();
        if let Some(stco) = find(&stbl_children, b"stco") {
            let entries = be32(stco.body, 4).unwrap_or(0) as usize;
            for i in 0..entries {
                chunk_offsets.push(be32(stco.body, 8 + i * 4).unwrap_or(0) as u64);
            }
        } else if let Some(co64) = find(&stbl_children, b"co64") {
            let entries = be32(co64.body, 4).unwrap_or(0) as usize;
            for i in 0..entries {
                chunk_offsets.push(be64(co64.body, 8 + i * 8).unwrap_or(0));
            }
        }
        let mut samples = Vec::with_capacity(sizes.len());
        let mut next = 0usize;
        for (chunk_index, offset) in chunk_offsets.iter().enumerate() {
            let chunk_number = chunk_index as u32 + 1;
            let per_chunk = chunk_samples
                .iter()
                .rev()
                .find(|(first, _)| *first <= chunk_number)
                .map(|(_, n)| *n)
                .unwrap_or(1);
            let mut at = *offset;
            for _ in 0..per_chunk {
                let Some(size) = sizes.get(next).copied() else { break };
                samples.push((at, size));
                at += size as u64;
                next += 1;
            }
        }
        out.push(TextTrack {
            info: SubTrack::new(number, format, codec, language, name),
            timescale: timescale.max(1),
            samples,
            durations,
        });
    }
    out
}

/// Lists the text tracks of the MP4. Only reads the `moov` box.
pub fn list_subtitle_tracks(path: &Path) -> io::Result<Vec<SubTrack>> {
    Ok(parse_tracks(&read_moov(path)?).into_iter().map(|t| t.info).collect())
}

/// Extracts track `number` as SRT text (`tx3g` stores plain text; the style is discarded).
/// Returns the SRT and the number of lines.
pub fn extract_srt(path: &Path, number: u64) -> io::Result<(String, usize)> {
    let tracks = parse_tracks(&read_moov(path)?);
    let track = tracks
        .into_iter()
        .find(|t| t.info.number == number)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, t!("la pista de subtítulos no existe")))?;
    if !track.info.editable() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            t!("este formato de subtítulos no se puede editar como texto (solo mov_text/tx3g)"),
        ));
    }
    let mut file = File::open(path)?;
    let mut cues: Vec<(i64, i64, String)> = Vec::new();
    let mut ticks = 0u64;
    for (index, (offset, size)) in track.samples.iter().enumerate() {
        let duration = track.durations.get(index).copied().unwrap_or(0) as u64;
        let start_ticks = ticks;
        ticks += duration;
        if *size < 2 || *size > 1024 * 1024 {
            continue;
        }
        file.seek(SeekFrom::Start(*offset))?;
        let mut data = vec![0u8; *size as usize];
        file.read_exact(&mut data)?;
        let length = u16::from_be_bytes([data[0], data[1]]) as usize;
        if length == 0 || 2 + length > data.len() {
            continue; // empty sample: gap between subtitles
        }
        let text = String::from_utf8_lossy(&data[2..2 + length]).replace("\r\n", "\n");
        let ns = |t: u64| (t as u128 * 1_000_000_000 / track.timescale as u128) as i64;
        cues.push((ns(start_ticks), ns(start_ticks + duration), text));
    }
    let mut out = String::new();
    for (index, (start, end, text)) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            crate::mkv::srt_time(*start),
            crate::mkv::srt_time(*end),
            text.trim_end_matches('\n')
        ));
    }
    Ok((out, cues.len()))
}

/// `true` if the extension is that of an MP4/MOV container.
pub fn is_mp4(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "m4v" | "mov" | "m4a"))
}

