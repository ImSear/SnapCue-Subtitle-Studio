//! Other text subtitle formats: WebVTT (`.vtt`), YouTube SubViewer (`.sbv`) and plain text (`.txt`).
//!
//! They only carry times and text: styles, positions and most override tags are lost (the writers return one warning
//! per line that loses something). Italic, bold and underline survive as `<i>`/`<b>`/`<u>` where the format has them.
//! Commented lines are not written.

use super::srt::{ass_to_srt_text, srt_to_ass_text};
use snapcue_contracts::{error, t, tf, Document, Result, SubtitleLine, Time};

/// `h:mm:ss.mmm` (SBV) or `hh:mm:ss.mmm` (VTT).
fn clock(time: Time, two_digit_hours: bool) -> String {
    let ms = time.0.max(0) / 1000;
    let (h, m, s, rest) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if two_digit_hours {
        format!("{h:02}:{m:02}:{s:02}.{rest:03}")
    } else {
        format!("{h}:{m:02}:{s:02}.{rest:03}")
    }
}

/// Reads `[[h:]mm:]ss.mmm` (also with a comma as decimal separator).
fn parse_clock(value: &str) -> Result<Time> {
    let value = value.trim().replace(',', ".");
    let (whole, fraction) = value.split_once('.').unwrap_or((value.as_str(), "0"));
    let mut seconds: i64 = 0;
    for part in whole.split(':') {
        let n: i64 = part.trim().parse().map_err(|_| error(tf!("tiempo inválido: {value}", value = value)))?;
        seconds = seconds * 60 + n;
    }
    let digits: String = fraction.chars().take_while(|c| c.is_ascii_digit()).collect();
    let ms: i64 = format!("{digits:0<3}")[..3].parse().unwrap_or(0);
    Ok(Time((seconds * 1000 + ms) * 1000))
}

/// ASS text → text with `<i>`, `<b>`, `<u>` and real line breaks; `true` if something could not be kept.
fn ass_to_marked_text(text: &str) -> (String, bool) {
    let mut marked = String::new();
    let mut lossy = false;
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        marked.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            marked.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let block = &rest[open + 1..open + close];
        for tag in block.split('\\').filter(|tag| !tag.is_empty()) {
            match tag.trim() {
                "i1" => marked.push_str("<i>"),
                "i0" | "i" => marked.push_str("</i>"),
                "b1" => marked.push_str("<b>"),
                "b0" | "b" => marked.push_str("</b>"),
                "u1" => marked.push_str("<u>"),
                "u0" | "u" => marked.push_str("</u>"),
                _ => lossy = true,
            }
        }
        rest = &rest[open + close + 1..];
    }
    marked.push_str(rest);
    let marked = marked.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", "\u{a0}");
    (marked, lossy)
}

/// Lines that are written: not comments, in document order.
fn written_lines(doc: &Document) -> impl Iterator<Item = &SubtitleLine> {
    doc.lines.iter().filter(|line| !line.comment)
}

fn style_warning(line: &SubtitleLine, warnings: &mut Vec<String>) {
    if !line.style.eq_ignore_ascii_case("Default") {
        warnings.push(tf!("linea {id} pierde estilo {style}", id = line.id, style = line.style));
    }
}

/// WebVTT, with `<i>`/`<b>`/`<u>`. HTML special characters are escaped.
pub fn write_vtt(doc: &Document) -> (String, Vec<String>) {
    let mut out = String::from("WEBVTT\n\n");
    let mut warnings = Vec::new();
    for line in written_lines(doc) {
        let (text, lossy) = ass_to_marked_text(&line.text);
        if lossy {
            warnings.push(tf!("linea {id} pierde tags ASS", id = line.id));
        }
        style_warning(line, &mut warnings);
        let escaped = text.replace('&', "&amp;").replace("<i>", "\u{1}i").replace("</i>", "\u{1}/i")
            .replace("<b>", "\u{1}b").replace("</b>", "\u{1}/b").replace("<u>", "\u{1}u").replace("</u>", "\u{1}/u")
            .replace('<', "&lt;").replace('>', "&gt;")
            .replace("\u{1}/i", "</i>").replace("\u{1}i", "<i>").replace("\u{1}/b", "</b>").replace("\u{1}b", "<b>")
            .replace("\u{1}/u", "</u>").replace("\u{1}u", "<u>");
        out.push_str(&format!("{} --> {}\n{}\n\n", clock(line.start, true), clock(line.end, true), escaped.trim_end()));
    }
    (out, warnings)
}

/// WebVTT → document. Cue settings, identifiers, NOTE/STYLE blocks and voice spans are dropped (a voice name becomes
/// the line's actor).
pub fn parse_vtt(text: &str) -> Result<Document> {
    let cleaned = text.trim_start_matches('\u{feff}').replace('\r', "");
    if !cleaned.trim_start().starts_with("WEBVTT") {
        return Err(error(t!("No es un archivo WebVTT (falta la cabecera WEBVTT)")));
    }
    let mut doc = Document::default();
    let mut id = 1u64;
    for block in cleaned.split("\n\n") {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(timing_index) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let (start, rest) = lines[timing_index].split_once("-->").unwrap_or_default();
        let end = rest.split_whitespace().next().unwrap_or("");
        let mut actor = String::new();
        let mut body = lines[timing_index + 1..].join("\n");
        if let Some(voice) = body.strip_prefix("<v ").and_then(|v| v.split_once('>')) {
            actor = voice.0.trim().to_owned();
            body = voice.1.to_owned();
        }
        let body = strip_unknown_markup(&body)
            .replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{a0}").replace("&amp;", "&");
        doc.lines.push(SubtitleLine {
            id,
            start: parse_clock(start)?,
            end: parse_clock(end)?,
            actor,
            text: srt_to_ass_text(&body),
            ..Default::default()
        });
        id += 1;
    }
    Ok(doc)
}

/// Keeps `<i>`, `<b>`, `<u>` (and their closings); drops any other `<…>` markup (classes, voices, timestamps).
fn strip_unknown_markup(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let tag = &rest[open..open + close + 1];
        if matches!(tag, "<i>" | "</i>" | "<b>" | "</b>" | "<u>" | "</u>") {
            out.push_str(tag);
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

/// YouTube SubViewer (`.sbv`): `h:mm:ss.mmm,h:mm:ss.mmm` then the text. No formatting.
pub fn write_sbv(doc: &Document) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut warnings = Vec::new();
    for line in written_lines(doc) {
        let (plain, lossy) = ass_to_srt_text(&line.text);
        if lossy {
            warnings.push(tf!("linea {id} pierde tags ASS", id = line.id));
        }
        style_warning(line, &mut warnings);
        out.push_str(&format!("{},{}\n{}\n\n", clock(line.start, false), clock(line.end, false), plain.trim_end()));
    }
    (out, warnings)
}

/// YouTube SubViewer → document.
pub fn parse_sbv(text: &str) -> Result<Document> {
    let cleaned = text.trim_start_matches('\u{feff}').replace('\r', "");
    let mut doc = Document::default();
    let mut id = 1u64;
    for block in cleaned.split("\n\n") {
        let mut lines = block.lines().filter(|l| !l.trim().is_empty());
        let Some(timing) = lines.next() else { continue };
        let Some((start, end)) = timing.split_once(',').filter(|(a, _)| a.contains(':')) else {
            return Err(error(tf!("SBV: línea de tiempos inválida: {line}", line = timing)));
        };
        let body: Vec<&str> = lines.collect();
        doc.lines.push(SubtitleLine {
            id,
            start: parse_clock(start)?,
            end: parse_clock(end)?,
            text: body.join("\\N"),
            ..Default::default()
        });
        id += 1;
    }
    Ok(doc)
}

/// Plain text: the dialogue of each line on its own line (line breaks inside a subtitle become spaces), no times.
pub fn write_txt(doc: &Document) -> (String, Vec<String>) {
    let mut out = String::new();
    for line in written_lines(doc) {
        let (plain, _) = ass_to_srt_text(&line.text);
        let one_line = plain.split('\n').map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
        if !one_line.is_empty() {
            out.push_str(&one_line);
            out.push('\n');
        }
    }
    (out, vec![t!("El texto plano no guarda tiempos ni estilos").to_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let mut doc = Document::default();
        doc.lines = vec![
            SubtitleLine { id: 1, start: Time(1_500_000), end: Time(3_250_000), text: "{\\i1}Hola{\\i0} & <adiós>\\Nsegunda".into(), ..Default::default() },
            SubtitleLine { id: 2, start: Time(3_725_000_000), end: Time(3_726_000_000), text: "{\\an8\\pos(10,10)}Cartel".into(), style: "Sign".into(), ..Default::default() },
            SubtitleLine { id: 3, start: Time(0), end: Time(1), text: "nota".into(), comment: true, ..Default::default() },
        ];
        doc
    }

    #[test]
    fn webvtt_round_trips_times_text_and_italics() {
        let (text, warnings) = write_vtt(&doc());
        assert!(text.starts_with("WEBVTT\n\n00:00:01.500 --> 00:00:03.250\n<i>Hola</i> &amp; &lt;adiós&gt;\nsegunda\n\n"), "{text}");
        assert!(text.contains("01:02:05.000 --> 01:02:06.000\nCartel"), "{text}");
        assert!(!text.contains("nota"), "comments are not written");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let back = parse_vtt(&text).unwrap();
        assert_eq!(back.lines.len(), 2);
        assert_eq!(back.lines[0].start, Time(1_500_000));
        assert_eq!(back.lines[0].end, Time(3_250_000));
        assert_eq!(back.lines[0].text, "{\\i1}Hola{\\i0} & <adiós>\\Nsegunda");
    }

    #[test]
    fn webvtt_reading_ignores_settings_notes_and_keeps_voices_as_actors() {
        let text = "WEBVTT - title\n\nNOTE a comment\n\ncue-1\n00:01.000 --> 00:02.500 align:start position:10%\n<v Ana>Hola <c.loud>tú</c>\n";
        let doc = parse_vtt(text).unwrap();
        assert_eq!(doc.lines.len(), 1);
        assert_eq!((doc.lines[0].start, doc.lines[0].end), (Time(1_000_000), Time(2_500_000)));
        assert_eq!(doc.lines[0].actor, "Ana");
        assert_eq!(doc.lines[0].text, "Hola tú");
        assert!(parse_vtt("1\n00:00:01,000 --> 00:00:02,000\nx\n").is_err(), "an SRT is not WebVTT");
    }

    #[test]
    fn sbv_round_trips() {
        let (text, _) = write_sbv(&doc());
        assert!(text.starts_with("0:00:01.500,0:00:03.250\nHola & <adiós>\nsegunda\n\n"), "{text}");
        let back = parse_sbv(&text).unwrap();
        assert_eq!(back.lines.len(), 2);
        assert_eq!(back.lines[1].start, Time(3_725_000_000));
        assert_eq!(back.lines[0].text, "Hola & <adiós>\\Nsegunda");
    }

    #[test]
    fn plain_text_has_one_line_per_subtitle() {
        let (text, warnings) = write_txt(&doc());
        assert_eq!(text, "Hola & <adiós> segunda\nCartel\n");
        assert_eq!(warnings.len(), 1);
    }
}
