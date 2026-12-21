//! Subtitles embedded in MP4/MOV (`mov_text`, also called `tx3g`): lists the text tracks and
//! extracts one as SRT. Minimal reader of ISO-BMFF boxes, without dependencies.
//!
//! Only the `moov` box (sample tables) and the sample bytes of the chosen track are read.
//! Non-fragmented WebVTT samples are read as text. TTML remains read-only.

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
        if size < header as u64 || size > (data.len() - at) as u64 {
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
        let codec = if matches!(format.as_str(), "tx3g" | "wvtt") { SubCodec::Srt } else { SubCodec::Other };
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
            if count > 2_000_000 || (fixed == 0 && count > stsz.body.len().saturating_sub(12)/4) {continue;}
            for i in 0..count {
                sizes.push(if fixed != 0 { fixed } else { be32(stsz.body, 12 + i * 4).unwrap_or(0) });
            }
        }
        // Durations.
        let mut durations: Vec<u32> = Vec::new();
        if let Some(stts) = find(&stbl_children, b"stts") {
            let entries = (be32(stts.body, 4).unwrap_or(0) as usize).min(stts.body.len().saturating_sub(8)/8);
            for i in 0..entries {
                let count = be32(stts.body, 8 + i * 8).unwrap_or(0);
                let delta = be32(stts.body, 12 + i * 8).unwrap_or(0);
                let remaining = sizes.len().saturating_sub(durations.len());
                durations.extend(std::iter::repeat_n(delta, remaining.min(count as usize)));
                if durations.len() == sizes.len() { break; }
            }
        }
        // Samples per chunk and chunk offsets.
        let mut chunk_samples: Vec<(u32, u32)> = Vec::new(); // (first chunk, samples per chunk)
        if let Some(stsc) = find(&stbl_children, b"stsc") {
            let entries = (be32(stsc.body, 4).unwrap_or(0) as usize).min(stsc.body.len().saturating_sub(8)/12);
            for i in 0..entries {
                chunk_samples.push((
                    be32(stsc.body, 8 + i * 12).unwrap_or(1),
                    be32(stsc.body, 12 + i * 12).unwrap_or(1),
                ));
            }
        }
        let mut chunk_offsets: Vec<u64> = Vec::new();
        if let Some(stco) = find(&stbl_children, b"stco") {
            let entries = (be32(stco.body, 4).unwrap_or(0) as usize).min(stco.body.len().saturating_sub(8)/4);
            for i in 0..entries {
                chunk_offsets.push(be32(stco.body, 8 + i * 4).unwrap_or(0) as u64);
            }
        } else if let Some(co64) = find(&stbl_children, b"co64") {
            let entries = (be32(co64.body, 4).unwrap_or(0) as usize).min(co64.body.len().saturating_sub(8)/8);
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
                at = at.saturating_add(size as u64);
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

fn sample_text(data: &[u8], webvtt: bool) -> Vec<String> {
    if webvtt {
        return boxes(data).into_iter()
            .filter(|b| &b.kind == b"vttc")
            .filter_map(|cue| {
                let payload = boxes(cue.body).into_iter().find(|b| &b.kind == b"payl")?;
                let text = String::from_utf8_lossy(payload.body).replace("\r\n","\n");
                (!text.is_empty()).then_some(text)
            }).collect();
    }
    let Some(bytes) = data.get(..2) else { return vec![] };
    let length = u16::from_be_bytes([bytes[0],bytes[1]]) as usize;
    let Some(raw) = data.get(2..2+length).filter(|s| !s.is_empty()) else {return vec![]};
    let text = if raw.starts_with(&[0xfe,0xff]) || raw.starts_with(&[0xff,0xfe]) {
        let little = raw[0] == 0xff;
        let units: Vec<_> = raw[2..].chunks_exact(2).map(|b| {
            if little {u16::from_le_bytes([b[0],b[1]])} else {u16::from_be_bytes([b[0],b[1]])}
        }).collect();
        String::from_utf16_lossy(&units)
    } else {String::from_utf8_lossy(raw).into_owned()};
    vec![text.replace("\r\n","\n")]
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
        let ns = |t: u64| (t as u128 * 1_000_000_000 / track.timescale as u128).min(i64::MAX as u128) as i64;
        for text in sample_text(&data,track.info.codec_id == "wvtt") {
            cues.push((ns(start_ticks), ns(start_ticks + duration), text));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn full(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(payload);
        make_box(kind, &body)
    }

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// Tiny MP4 with a fictitious video track and a `tx3g` of 3 samples (the 2nd one empty).
    fn tiny_mp4(dir: &Path) -> std::path::PathBuf {
        let samples: [&[u8]; 3] = [
            &[&[0u8, 5][..], "Hola\n".as_bytes()].concat(),
            &[0u8, 0],
            &[&[0u8, 6][..], "Adiós".as_bytes()].concat(),
        ];
        let mdat_body: Vec<u8> = samples.concat();
        let ftyp = make_box(b"ftyp", b"isom\0\0\0\0isom");
        let mdat = make_box(b"mdat", &mdat_body);
        let data_offset = (ftyp.len() + 8) as u32;

        let tkhd = {
            let mut p = u32s(&[0, 0]); // creation, modification
            p.extend(u32s(&[2])); // track id
            p.extend(vec![0u8; 68]);
            full(b"tkhd", &p)
        };
        // Packed "spa" language: ((s-0x60)<<10)|((p-0x60)<<5)|(a-0x60).
        let packed: u16 = ((b's' - 0x60) as u16) << 10 | ((b'p' - 0x60) as u16) << 5 | (b'a' - 0x60) as u16;
        let mdhd = {
            let mut p = u32s(&[0, 0, 1000, 5000]);
            p.extend(packed.to_be_bytes());
            p.extend([0, 0]);
            full(b"mdhd", &p)
        };
        let hdlr = {
            let mut p = u32s(&[0]);
            p.extend(b"sbtl");
            p.extend(vec![0u8; 13]);
            full(b"hdlr", &p)
        };
        let stsd = {
            let entry = make_box(b"tx3g", &[0u8; 8]);
            let mut p = u32s(&[1]);
            p.extend(entry);
            full(b"stsd", &p)
        };
        let stts = full(b"stts", &u32s(&[2, 1, 1500, 1, 500])); // 1500 ms, 500 ms … see below
        let stsz = full(b"stsz", &u32s(&[0, 3, samples[0].len() as u32, samples[1].len() as u32, samples[2].len() as u32]));
        let stsc = full(b"stsc", &u32s(&[1, 1, 3, 1]));
        let stco = full(b"stco", &u32s(&[1, data_offset]));
        let stbl = make_box(b"stbl", &[stsd, stts, stsz, stsc, stco].concat());
        let minf = make_box(b"minf", &stbl);
        let mdia = make_box(b"mdia", &[mdhd, hdlr, minf].concat());
        let trak = make_box(b"trak", &[tkhd, mdia].concat());
        let moov = make_box(b"moov", &trak);
        let path = dir.join("tiny.mp4");
        std::fs::write(&path, [ftyp, mdat, moov].concat()).unwrap();
        path
    }

    #[test]
    fn webvtt_multiple_cues_empty_samples_and_utf16() {
        let a = make_box(b"vttc", &make_box(b"payl", "¿Qué?".as_bytes()));
        let b = make_box(b"vttc", &make_box(b"payl", b"Two\r\nlines"));
        assert_eq!(sample_text(&[a,b].concat(),true),["¿Qué?","Two\nlines"]);
        assert!(sample_text(&make_box(b"vtte",&[]),true).is_empty());
        assert!(sample_text(&[255,255,0,0],false).is_empty());
        assert_eq!(sample_text(&[0,4,254,255,0,225],false),["á"]);
        assert_eq!(sample_text(&[0,4,255,254,225,0],false),["á"]);
    }
    #[test]
    fn it_lists_the_text_track_with_its_language() {
        let dir = tempfile::tempdir().unwrap();
        let tracks = list_subtitle_tracks(&tiny_mp4(dir.path())).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].number, 2);
        assert_eq!(tracks[0].codec, SubCodec::Srt);
        assert_eq!(tracks[0].language, "spa");
        assert_eq!(tracks[0].label(), "Español · SRT");
    }

    #[test]
    fn it_extracts_cues_skipping_empty_gap_samples() {
        let dir = tempfile::tempdir().unwrap();
        let (srt, lines) = extract_srt(&tiny_mp4(dir.path()), 2).unwrap();
        assert_eq!(lines, 2);
        // Samples: 0-1.5 s "Hola", 1.5-2 s empty, 2-2 s "Adiós" (duration 0 from the minimal table).
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:01,500\nHola\n\n2\n00:00:02,000"), "{srt}");
        assert!(srt.contains("Adiós"));
        let doc = snapcue_editor::parse_srt(&srt).expect("SRT válido");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(extract_srt(&tiny_mp4(dir.path()), 9).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn it_rejects_files_that_are_not_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.mp4");
        std::fs::write(&path, b"no soy un mp4, solo texto de relleno largo").unwrap();
        assert!(list_subtitle_tracks(&path).is_err());
        assert!(is_mp4(Path::new("a/B.MP4")) && !is_mp4(Path::new("a/b.mkv")));
    }

    /// With a real file: `SNAPCUE_MP4=path cargo test … mp4subs::tests::real_file -- --ignored --nocapture`.
    #[test]
    #[ignore = "necesita un .mp4 real (variable SNAPCUE_MP4)"]
    fn real_file_lists_and_extracts() {
        let Some(path) = std::env::var_os("SNAPCUE_MP4") else { return };
        let path = std::path::PathBuf::from(path);
        for track in list_subtitle_tracks(&path).expect("pistas") {
            println!("#{} {} [{}]", track.number, track.label(), track.codec_id);
            if track.editable() {
                let (srt, lines) = extract_srt(&path, track.number).expect("extraer");
                println!("   {lines} líneas");
                if let Some(out) = std::env::var_os("SNAPCUE_MP4_OUT") {
                    std::fs::write(out, srt).unwrap();
                }
            }
        }
    }
}
