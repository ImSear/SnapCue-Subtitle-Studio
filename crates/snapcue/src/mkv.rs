//! Subtitles embedded in Matroska (`.mkv`, `.mka`, `.webm`): lists the subtitle tracks
//! and extracts one as ASS or SRT text ready to open and edit.
//!
//! Minimal EBML reader, without dependencies: it only walks the track header and, when extracting,
//! the blocks of the chosen track (the rest is skipped without reading it). It supports `S_TEXT/ASS`,
//! `S_TEXT/SSA` and `S_TEXT/UTF8` (SRT); image tracks (PGS, VobSub) are listed as not
//! editable.

use crate::{t};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::Path;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMECODE_SCALE: u32 = 0x2A_D7B1;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_LANGUAGE: u32 = 0x22_B59C;
const ID_LANGUAGE_BCP47: u32 = 0x22_B59D;
const ID_NAME: u32 = 0x536E;
const ID_FLAG_DEFAULT: u32 = 0x88;
const ID_FLAG_FORCED: u32 = 0x55AA;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CLUSTER_TIMECODE: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_BLOCK_DURATION: u32 = 0x9B;

const TRACK_TYPE_SUBTITLE: u64 = 17;

/// Text format of a subtitle track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubCodec {
    Ass,
    Srt,
    /// Image subtitles or other formats that cannot be edited as text.
    Other,
}

/// A subtitle track of the container.
#[derive(Debug, Clone, PartialEq)]
pub struct SubTrack {
    /// Matroska track number (the one the blocks carry).
    pub number: u64,
    pub codec_id: String,
    pub codec: SubCodec,
    pub language: String,
    pub name: String,
    pub default: bool,
    pub forced: bool,
    /// ASS header (`[Script Info]`, styles…) of the track, if there is one.
    header: Vec<u8>,
}

impl SubTrack {
    /// Track described by another container (MP4): no ASS header.
    pub(crate) fn new(number: u64, codec_id: String, codec: SubCodec, language: String, name: String) -> Self {
        Self {
            number,
            codec_id,
            codec,
            language,
            name,
            default: false,
            forced: false,
            header: Vec::new(),
        }
    }

    pub fn editable(&self) -> bool {
        self.codec != SubCodec::Other
    }

    /// Label for lists: "English · Name · ASS".
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if !self.language.is_empty() && self.language != "und" {
            parts.push(language_name(&self.language));
        }
        if !self.name.is_empty() {
            parts.push(self.name.clone());
        }
        parts.push(
            match self.codec {
                SubCodec::Ass => "ASS",
                SubCodec::Srt => "SRT",
                SubCodec::Other => t!("imagen / no editable"),
            }
            .to_owned(),
        );
        parts.join(" · ")
    }
}

/// Readable name of the most common language codes (if unknown, the code itself).
pub fn language_name(code: &str) -> String {
    let base = code.split('-').next().unwrap_or(code);
    match base {
        "eng" | "en" => t!("Inglés"),
        "spa" | "es" => t!("Español"),
        "chi" | "zho" | "zh" | "cmn" => t!("Chino"),
        "jpn" | "ja" => t!("Japonés"),
        "kor" | "ko" => t!("Coreano"),
        "fre" | "fra" | "fr" => t!("Francés"),
        "ger" | "deu" | "de" => t!("Alemán"),
        "ita" | "it" => t!("Italiano"),
        "por" | "pt" => t!("Portugués"),
        "rus" | "ru" => t!("Ruso"),
        "ara" | "ar" => t!("Árabe"),
        "tha" | "th" => t!("Tailandés"),
        "vie" | "vi" => t!("Vietnamita"),
        "ind" | "id" => t!("Indonesio"),
        "und" => t!("Sin idioma"),
        _ => return code.to_owned(),
    }
    .to_owned()
}

/// A subtitle block already with its absolute time.
#[derive(Debug, Clone, PartialEq)]
struct SubBlock {
    start_ns: i64,
    duration_ns: i64,
    data: Vec<u8>,
}

// ---------------------------------------------------------------------------------------------
// Reading EBML
// ---------------------------------------------------------------------------------------------

struct Header {
    id: u32,
    /// `None` = unknown size (only valid in Segment and Cluster).
    size: Option<u64>,
    /// Bytes taken up by the id and the size.
    header_len: u64,
}

fn read_byte(reader: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0u8; 1];
    reader.read_exact(&mut byte)?;
    Ok(byte[0])
}

/// Reads the id of an element (keeps the length bits, as in the specification).
fn read_id(reader: &mut impl Read) -> io::Result<(u32, u64)> {
    let first = read_byte(reader)?;
    let length = first.leading_zeros() as usize + 1;
    if length > 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("id EBML inválido")));
    }
    let mut id = first as u32;
    for _ in 1..length {
        id = (id << 8) | read_byte(reader)? as u32;
    }
    Ok((id, length as u64))
}

/// Reads an EBML size (without the length bits). `None` if it is "unknown".
fn read_size(reader: &mut impl Read) -> io::Result<(Option<u64>, u64)> {
    let first = read_byte(reader)?;
    let length = first.leading_zeros() as usize + 1;
    if length > 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("tamaño EBML inválido")));
    }
    let mut value = (first as u64) & ((1u64 << (8 - length)) - 1);
    let mut all_ones = value == (1u64 << (8 - length)) - 1;
    for _ in 1..length {
        let byte = read_byte(reader)?;
        all_ones &= byte == 0xFF;
        value = (value << 8) | byte as u64;
    }
    Ok((if all_ones { None } else { Some(value) }, length as u64))
}

fn read_header(reader: &mut impl Read) -> io::Result<Header> {
    let (id, id_len) = read_id(reader)?;
    let (size, size_len) = read_size(reader)?;
    Ok(Header {
        id,
        size,
        header_len: id_len + size_len,
    })
}

fn read_uint(reader: &mut impl Read, size: u64) -> io::Result<u64> {
    if size > 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("entero EBML demasiado largo")));
    }
    let mut value = 0u64;
    for _ in 0..size {
        value = (value << 8) | read_byte(reader)? as u64;
    }
    Ok(value)
}

fn read_bytes(reader: &mut impl Read, size: u64) -> io::Result<Vec<u8>> {
    // Track texts are small; an absurd size indicates a corrupt file.
    if size > 64 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("elemento demasiado grande")));
    }
    let mut buffer = vec![0u8; size as usize];
    reader.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn skip(reader: &mut BufReader<File>, bytes: u64) -> io::Result<()> {
    reader.seek_relative(bytes as i64)
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_owned()
}

/// Positions the reader inside the first `Segment` and returns its end (if known).
fn enter_segment(reader: &mut BufReader<File>) -> io::Result<Option<u64>> {
    let ebml = read_header(reader)?;
    if ebml.id != ID_EBML {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("no es un archivo Matroska")));
    }
    skip(reader, ebml.size.unwrap_or(0))?;
    loop {
        let header = read_header(reader)?;
        if header.id == ID_SEGMENT {
            let start = reader.stream_position()?;
            return Ok(header.size.map(|size| start + size));
        }
        skip(reader, header.size.unwrap_or(0))?;
    }
}

fn parse_track_entry(reader: &mut BufReader<File>, end: u64) -> io::Result<Option<SubTrack>> {
    let mut number = 0;
    let mut kind = 0;
    let mut codec_id = String::new();
    let mut header = Vec::new();
    let mut language = String::new();
    let mut language_bcp47 = String::new();
    let mut name = String::new();
    let mut default = true;
    let mut forced = false;
    while reader.stream_position()? < end {
        let child = read_header(reader)?;
        let size = child.size.unwrap_or(0);
        match child.id {
            ID_TRACK_NUMBER => number = read_uint(reader, size)?,
            ID_TRACK_TYPE => kind = read_uint(reader, size)?,
            ID_CODEC_ID => codec_id = text(read_bytes(reader, size)?),
            ID_CODEC_PRIVATE => header = read_bytes(reader, size)?,
            ID_LANGUAGE => language = text(read_bytes(reader, size)?),
            ID_LANGUAGE_BCP47 => language_bcp47 = text(read_bytes(reader, size)?),
            ID_NAME => name = text(read_bytes(reader, size)?),
            ID_FLAG_DEFAULT => default = read_uint(reader, size)? != 0,
            ID_FLAG_FORCED => forced = read_uint(reader, size)? != 0,
            _ => skip(reader, size)?,
        }
    }
    if kind != TRACK_TYPE_SUBTITLE {
        return Ok(None);
    }
    let codec = match codec_id.as_str() {
        "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => SubCodec::Ass,
        "S_TEXT/UTF8" | "S_TEXT/ASCII" => SubCodec::Srt,
        _ => SubCodec::Other,
    };
    Ok(Some(SubTrack {
        number,
        codec_id,
        codec,
        language: if language_bcp47.is_empty() { language } else { language_bcp47 },
        name,
        default,
        forced,
        header,
    }))
}

/// Lists the subtitle tracks and the time scale (ns per unit) of the file.
/// Reads only the header; it is instant even if the video is huge.
pub fn list_subtitle_tracks(path: &Path) -> io::Result<Vec<SubTrack>> {
    Ok(scan_header(path)?.0)
}

fn scan_header(path: &Path) -> io::Result<(Vec<SubTrack>, u64, u64)> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    let segment_end = enter_segment(&mut reader)?;
    let mut tracks = Vec::new();
    let mut scale = 1_000_000u64;
    let file_end = segment_end.unwrap_or(u64::MAX);
    let mut first_cluster = 0;
    loop {
        let position = reader.stream_position()?;
        if position >= file_end {
            break;
        }
        let header = match read_header(&mut reader) {
            Ok(header) => header,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        let size = header.size.unwrap_or(0);
        match header.id {
            ID_INFO => {
                let end = position + header.header_len + size;
                while reader.stream_position()? < end {
                    let child = read_header(&mut reader)?;
                    let child_size = child.size.unwrap_or(0);
                    if child.id == ID_TIMECODE_SCALE {
                        scale = read_uint(&mut reader, child_size)?.max(1);
                    } else {
                        skip(&mut reader, child_size)?;
                    }
                }
            }
            ID_TRACKS => {
                let end = position + header.header_len + size;
                while reader.stream_position()? < end {
                    let entry = read_header(&mut reader)?;
                    let entry_size = entry.size.unwrap_or(0);
                    if entry.id == ID_TRACK_ENTRY {
                        let entry_end = reader.stream_position()? + entry_size;
                        if let Some(track) = parse_track_entry(&mut reader, entry_end)? {
                            tracks.push(track);
                        }
                    } else {
                        skip(&mut reader, entry_size)?;
                    }
                }
            }
            ID_CLUSTER => {
                // Tracks always come before the clusters.
                first_cluster = position;
                break;
            }
            _ => skip(&mut reader, size)?,
        }
    }
    Ok((tracks, scale, first_cluster))
}

// ---------------------------------------------------------------------------------------------
// Block extraction
// ---------------------------------------------------------------------------------------------

/// A block (`SimpleBlock`/`Block`): track number, time relative to the cluster and data.
fn parse_block(reader: &mut BufReader<File>, size: u64, wanted: u64) -> io::Result<Option<(i64, Vec<u8>)>> {
    let (track, track_len) = {
        let first = read_byte(reader)?;
        let length = first.leading_zeros() as usize + 1;
        let mut value = (first as u64) & ((1u64 << (8 - length.min(8))) - 1);
        for _ in 1..length {
            value = (value << 8) | read_byte(reader)? as u64;
        }
        (value, length as u64)
    };
    if track != wanted {
        skip(reader, size.saturating_sub(track_len))?;
        return Ok(None);
    }
    let mut head = [0u8; 3];
    reader.read_exact(&mut head)?;
    let relative = i16::from_be_bytes([head[0], head[1]]) as i64;
    let flags = head[2];
    let payload = size.saturating_sub(track_len + 3);
    if flags & 0x06 != 0 {
        // With "lacing" (several frames per block): not used for subtitles.
        skip(reader, payload)?;
        return Ok(None);
    }
    Ok(Some((relative, read_bytes(reader, payload)?)))
}

fn extract_blocks(path: &Path, track: u64, scale: u64) -> io::Result<Vec<SubBlock>> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let segment_end = enter_segment(&mut reader)?.unwrap_or(u64::MAX);
    let mut blocks = Vec::new();
    let mut cluster_time = 0i64;
    loop {
        let position = reader.stream_position()?;
        if position >= segment_end {
            break;
        }
        let header = match read_header(&mut reader) {
            Ok(header) => header,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        let body = position + header.header_len;
        match header.id {
            // The cluster is walked from inside: it is enough to keep reading its children.
            ID_CLUSTER => {}
            ID_BLOCK_GROUP => {
                let end = body + header.size.unwrap_or(0);
                let mut block: Option<(i64, Vec<u8>)> = None;
                let mut duration = None;
                while reader.stream_position()? < end {
                    let child = read_header(&mut reader)?;
                    let child_size = child.size.unwrap_or(0);
                    match child.id {
                        ID_BLOCK => block = parse_block(&mut reader, child_size, track)?,
                        ID_BLOCK_DURATION => duration = Some(read_uint(&mut reader, child_size)? as i64),
                        _ => skip(&mut reader, child_size)?,
                    }
                }
                if let Some((relative, data)) = block {
                    blocks.push(SubBlock {
                        start_ns: (cluster_time + relative) * scale as i64,
                        duration_ns: duration.unwrap_or(0) * scale as i64,
                        data,
                    });
                }
            }
            ID_CLUSTER_TIMECODE => cluster_time = read_uint(&mut reader, header.size.unwrap_or(0))? as i64,
            ID_SIMPLE_BLOCK => {
                if let Some((relative, data)) = parse_block(&mut reader, header.size.unwrap_or(0), track)? {
                    blocks.push(SubBlock {
                        start_ns: (cluster_time + relative) * scale as i64,
                        duration_ns: 0,
                        data,
                    });
                }
            }
            _ => skip(&mut reader, header.size.unwrap_or(0))?,
        }
    }
    Ok(blocks)
}

// ---------------------------------------------------------------------------------------------
// ASS / SRT text
// ---------------------------------------------------------------------------------------------

fn ass_time(ns: i64) -> String {
    let centis = (ns.max(0) + 5_000_000) / 10_000_000;
    format!(
        "{}:{:02}:{:02}.{:02}",
        centis / 360_000,
        centis / 6000 % 60,
        centis / 100 % 60,
        centis % 100
    )
}

pub(crate) fn srt_time(ns: i64) -> String {
    let ms = (ns.max(0) + 500_000) / 1_000_000;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

const DEFAULT_ASS_HEADER: &str = "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,64,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,3,1,2,10,10,40,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";

/// Builds the full ASS text of the track: header (script and styles) + dialogues.
fn build_ass(track: &SubTrack, mut blocks: Vec<SubBlock>) -> String {
    let mut out = String::from_utf8_lossy(&track.header).replace("\r\n", "\n");
    let out_trimmed = out.trim_start_matches('\u{feff}').to_owned();
    out = if out_trimmed.contains("[Script Info]") {
        out_trimmed
    } else {
        DEFAULT_ASS_HEADER.to_owned()
    };
    if !out.contains("[Events]") {
        out.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    // Matroska stores each line as "ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text".
    blocks.sort_by_key(|b| b.start_ns);
    for block in blocks {
        let payload = String::from_utf8_lossy(&block.data).replace("\r\n", "\n");
        let mut fields = payload.trim_end_matches('\n').splitn(9, ',');
        let _read_order = fields.next();
        let rest: Vec<&str> = fields.collect();
        if rest.len() < 8 {
            continue;
        }
        let (layer, style, name, ml, mr, mv, effect, body) =
            (rest[0], rest[1], rest[2], rest[3], rest[4], rest[5], rest[6], rest[7]);
        out.push_str(&format!(
            "Dialogue: {layer},{},{},{style},{name},{ml},{mr},{mv},{effect},{}\n",
            ass_time(block.start_ns),
            ass_time(block.start_ns + block.duration_ns),
            body.replace('\n', "\\N"),
        ));
    }
    out
}

fn build_srt(mut blocks: Vec<SubBlock>) -> String {
    blocks.sort_by_key(|b| b.start_ns);
    let mut out = String::new();
    for (index, block) in blocks.iter().enumerate() {
        let body = String::from_utf8_lossy(&block.data).replace("\r\n", "\n");
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            srt_time(block.start_ns),
            srt_time(block.start_ns + block.duration_ns),
            body.trim_end_matches('\n')
        ));
    }
    out
}

/// Result of extracting a track: the text and its format.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedSubs {
    pub text: String,
    pub codec: SubCodec,
    /// Number of extracted lines.
    pub lines: usize,
}

/// Extracts track `number` from `path` as ASS or SRT text.
pub fn extract_subtitles(path: &Path, number: u64) -> io::Result<ExtractedSubs> {
    let (tracks, scale, _) = scan_header(path)?;
    let track = tracks
        .into_iter()
        .find(|t| t.number == number)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, t!("la pista de subtítulos no existe")))?;
    if !track.editable() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            t!("esta pista es de imagen (PGS/VobSub) y no se puede editar como texto"),
        ));
    }
    let blocks = extract_blocks(path, number, scale)?;
    let lines = blocks.len();
    let (text, codec) = match track.codec {
        SubCodec::Ass => (build_ass(&track, blocks), SubCodec::Ass),
        _ => (build_srt(blocks), SubCodec::Srt),
    };
    Ok(ExtractedSubs { text, codec, lines })
}

/// Subtitle tracks of text embedded in `path` (Matroska or MP4/MOV; empty for other formats).
pub fn list_embedded(path: &Path) -> io::Result<Vec<SubTrack>> {
    if is_matroska(path) {
        list_subtitle_tracks(path)
    } else if crate::mp4subs::is_mp4(path) {
        crate::mp4subs::list_subtitle_tracks(path)
    } else {
        Ok(Vec::new())
    }
}

/// Extracts track `number` of a Matroska or MP4/MOV file as ASS or SRT text.
pub fn extract_embedded(path: &Path, number: u64) -> io::Result<ExtractedSubs> {
    if crate::mp4subs::is_mp4(path) {
        let (text, lines) = crate::mp4subs::extract_srt(path, number)?;
        Ok(ExtractedSubs { text, codec: SubCodec::Srt, lines })
    } else {
        extract_subtitles(path, number)
    }
}

/// `true` if the extension is that of a Matroska container.
pub fn is_matroska(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "mkv" | "mka" | "mks" | "webm"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn vint_size(value: u64) -> Vec<u8> {
        // Always 4 bytes: simpler and valid.
        let mut out = vec![0x10 | ((value >> 24) as u8 & 0x0F)];
        out.extend_from_slice(&[(value >> 16) as u8, (value >> 8) as u8, value as u8]);
        out
    }

    fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend(vint_size(body.len() as u64));
        out.extend_from_slice(body);
        out
    }

    fn uint(id: &[u8], value: u64) -> Vec<u8> {
        let bytes: Vec<u8> = value.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
        element(id, if bytes.is_empty() { &[0] } else { &bytes })
    }

    fn track_entry(number: u64, kind: u64, codec: &str, language: &str, name: &str, private: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend(uint(&[0xD7], number));
        body.extend(uint(&[0x83], kind));
        body.extend(element(&[0x86], codec.as_bytes()));
        if !private.is_empty() {
            body.extend(element(&[0x63, 0xA2], private));
        }
        body.extend(element(&[0x22, 0xB5, 0x9C], language.as_bytes()));
        if !name.is_empty() {
            body.extend(element(&[0x53, 0x6E], name.as_bytes()));
        }
        element(&[0xAE], &body)
    }

    fn block_group(track: u64, relative_ms: i16, duration_ms: u64, payload: &[u8]) -> Vec<u8> {
        let mut block = vec![0x80 | track as u8];
        block.extend(relative_ms.to_be_bytes());
        block.push(0);
        block.extend_from_slice(payload);
        let mut group = element(&[0xA1], &block);
        group.extend(uint(&[0x9B], duration_ms));
        element(&[0xA0], &group)
    }

    /// A tiny Matroska: video (track 1), ASS (track 2) and SRT (track 3).
    fn tiny_mkv(dir: &Path) -> std::path::PathBuf {
        let mut file = Vec::new();
        file.extend(element(&[0x1A, 0x45, 0xDF, 0xA3], &element(&[0x42, 0x82], b"matroska")));
        let mut segment = Vec::new();
        segment.extend(element(&[0x15, 0x49, 0xA9, 0x66], &uint(&[0x2A, 0xD7, 0xB1], 1_000_000)));
        let header = b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,40\nStyle: Sign,Arial,30\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
        let mut tracks = Vec::new();
        tracks.extend(track_entry(1, 1, "V_MPEG4/ISO/AVC", "und", "", &[]));
        tracks.extend(track_entry(2, 17, "S_TEXT/ASS", "eng", "Diálogos", header));
        tracks.extend(track_entry(3, 17, "S_TEXT/UTF8", "spa", "", &[]));
        tracks.extend(track_entry(4, 17, "S_HDMV/PGS", "jpn", "", &[]));
        segment.extend(element(&[0x16, 0x54, 0xAE, 0x6B], &tracks));
        let mut cluster = Vec::new();
        cluster.extend(uint(&[0xE7], 10_000)); // the cluster starts at 10 s
        // An ASS line with a comma in the text, another one later (reading order reversed in the file).
        cluster.extend(block_group(2, 2500, 1500, b"1,0,Sign,Cartel,0,0,20,,{\\pos(100,200)}Hola, mundo"));
        cluster.extend(block_group(2, 500, 2000, "0,0,Default,,0,0,0,,Primera\\Nlínea".as_bytes()));
        cluster.extend(block_group(3, 1000, 1000, "Línea SRT".as_bytes()));
        // A video SimpleBlock that must be skipped.
        let mut video = vec![0x81, 0, 0, 0x80];
        video.extend_from_slice(&[9; 20]);
        cluster.extend(element(&[0xA3], &video));
        segment.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &cluster));
        file.extend(element(&[0x18, 0x53, 0x80, 0x67], &segment));
        let path = dir.join("tiny.mkv");
        std::fs::File::create(&path).unwrap().write_all(&file).unwrap();
        path
    }

    #[test]
    fn it_lists_only_subtitle_tracks_with_language_name_and_codec() {
        let dir = tempfile::tempdir().unwrap();
        let tracks = list_subtitle_tracks(&tiny_mkv(dir.path())).unwrap();
        assert_eq!(tracks.iter().map(|t| t.number).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert_eq!(tracks[0].codec, SubCodec::Ass);
        assert_eq!(tracks[0].label(), "Inglés · Diálogos · ASS");
        assert_eq!(tracks[1].codec, SubCodec::Srt);
        assert_eq!(tracks[1].label(), "Español · SRT");
        assert!(!tracks[2].editable(), "PGS es de imagen");
    }

    #[test]
    fn it_extracts_an_ass_track_with_header_styles_and_ordered_dialogues() {
        let dir = tempfile::tempdir().unwrap();
        let extracted = extract_subtitles(&tiny_mkv(dir.path()), 2).unwrap();
        assert_eq!(extracted.lines, 2);
        assert_eq!(extracted.codec, SubCodec::Ass);
        let text = &extracted.text;
        assert!(text.contains("PlayResX: 1280") && text.contains("Style: Sign,Arial,30"));
        let dialogues: Vec<&str> = text.lines().filter(|l| l.starts_with("Dialogue:")).collect();
        // Cluster at 10 s: 10.5 -> 12.5 and 12.5 -> 14.0, sorted by time even if they come out reversed.
        assert_eq!(dialogues[0], "Dialogue: 0,0:00:10.50,0:00:12.50,Default,,0,0,0,,Primera\\Nlínea");
        assert_eq!(
            dialogues[1],
            "Dialogue: 0,0:00:12.50,0:00:14.00,Sign,Cartel,0,0,20,,{\\pos(100,200)}Hola, mundo"
        );
        // The result is an ASS that the editor understands.
        let doc = snapcue_editor::parse_ass(text).expect("ASS válido");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[1].style, "Sign");
        assert_eq!(doc.lines[1].text, "{\\pos(100,200)}Hola, mundo");
    }

    #[test]
    fn it_extracts_an_srt_track_and_refuses_image_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let path = tiny_mkv(dir.path());
        let srt = extract_subtitles(&path, 3).unwrap();
        assert_eq!(srt.codec, SubCodec::Srt);
        assert_eq!(srt.text, "1\n00:00:11,000 --> 00:00:12,000\nLínea SRT\n\n");
        let doc = snapcue_editor::parse_srt(&srt.text).expect("SRT válido");
        assert_eq!(doc.lines.len(), 1);
        let error = extract_subtitles(&path, 4).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(extract_subtitles(&path, 9).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn it_rejects_files_that_are_not_matroska() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.mkv");
        std::fs::write(&path, b"esto no es un mkv, solo texto").unwrap();
        assert!(list_subtitle_tracks(&path).is_err());
        assert!(is_matroska(Path::new("a/B.MKV")));
        assert!(!is_matroska(Path::new("a/b.mp4")));
    }

    #[test]
    fn times_format_like_ass_and_srt() {
        assert_eq!(ass_time(3_723_450_000_000), "1:02:03.45");
        assert_eq!(ass_time(-5), "0:00:00.00");
        assert_eq!(srt_time(3_723_456_000_000), "01:02:03,456");
    }

    /// Manual check with a real file: `SNAPCUE_MKV=path cargo test -p snapcue --lib
    /// mkv::tests::real_file -- --ignored --nocapture`.
    #[test]
    #[ignore = "necesita un .mkv real (variable SNAPCUE_MKV)"]
    fn real_file_lists_and_extracts_every_text_track() {
        let Some(path) = std::env::var_os("SNAPCUE_MKV") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let started = std::time::Instant::now();
        let tracks = list_subtitle_tracks(&path).expect("pistas");
        println!("pistas en {:?}", started.elapsed());
        for track in &tracks {
            println!("#{} {} [{}]", track.number, track.label(), track.codec_id);
            if track.editable() {
                let started = std::time::Instant::now();
                let extracted = extract_subtitles(&path, track.number).expect("extraer");
                println!("   {} líneas en {:?}", extracted.lines, started.elapsed());
                if let Some(dir) = std::env::var_os("SNAPCUE_MKV_OUT") {
                    let ext = if extracted.codec == SubCodec::Ass { "ass" } else { "srt" };
                    std::fs::write(std::path::Path::new(&dir).join(format!("pista{}.{ext}", track.number)), &extracted.text).unwrap();
                }
            }
        }
    }
}
