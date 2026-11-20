use searsub_contracts::{Document, Result, SubtitleLine, Time, error, t, tf};
use std::collections::BTreeMap;
fn srt_time(value: &str) -> Result<Time> {
    let v = value.trim().replace(',', ".");
    let (hms, ms) = v.split_once('.').unwrap_or((v.as_str(), "0"));
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 {
        return Err(error(t!("SRT tiempo invalido")));
    }
    let h: i64 = parts[0].parse().map_err(error)?;
    let m: i64 = parts[1].parse().map_err(error)?;
    let s: i64 = parts[2].parse().map_err(error)?;
    let ms: i64 = format!("{:0<3}", ms.trim()).parse().map_err(error)?;
    Ok(Time(((h * 3600 + m * 60 + s) * 1000 + ms) * 1000))
}
fn to_srt_time(t: Time) -> String {
    let ms = t.0.max(0) / 1000;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
pub fn srt_to_ass_text(input: &str) -> String {
    let mut out = input.to_string();
    out = out.replace("<i>", "{\\i1}");
    out = out.replace("</i>", "{\\i0}");
    out = out.replace("<b>", "{\\b1}");
    out = out.replace("</b>", "{\\b0}");
    out = out.replace("<u>", "{\\u1}");
    out = out.replace("</u>", "{\\u0}");
    out = out.replace("<s>", "{\\s1}");
    out = out.replace("</s>", "{\\s0}");
    out
}
pub fn ass_to_srt_text(input: &str) -> (String, bool) {
    let mut lossy = false;
    let mut plain = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '{' => {
                in_tag = true;
                lossy = true;
            }
            '}' => {
                in_tag = false;
            }
            _ => {
                if !in_tag {
                    plain.push(ch);
                }
            }
        }
    }
    let plain = plain.replace("\\N", "\n").replace("\\n", "\n");
    (plain, lossy)
}
pub fn parse_srt(text: &str) -> Result<Document> {
    let mut doc = Document::default();
    let cleaned = text.trim_start_matches('\u{feff}').replace('\r', "");
    let blocks: Vec<&str> = cleaned.split("\n\n").collect();
    let mut id = 1u64;
    for block in blocks {
        let lines: Vec<&str> = block.lines().collect();
        if lines.len() < 2 {
            continue;
        }
        let (time_line, text_lines) = if lines[0].trim().parse::<u32>().is_ok() {
            if lines.len() < 3 {
                continue;
            }
            (lines[1], &lines[2..])
        } else {
            (lines[0], &lines[1..])
        };
        let (start_s, end_s) = time_line
            .split_once("-->")
            .ok_or_else(|| error(t!("SRT sin -->")))?;
        let text = srt_to_ass_text(&text_lines.join("\n"));
        doc.lines.push(SubtitleLine {
            id,
            start: srt_time(start_s)?,
            end: srt_time(end_s)?,
            text,
            ..Default::default()
        });
        id += 1;
    }
    Ok(doc)
}
pub fn write_srt(doc: &Document) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut warnings = Vec::new();
    for (i, line) in doc.lines.iter().enumerate() {
        let (plain, lossy) = ass_to_srt_text(&line.text);
        if lossy {
            warnings.push(tf!("linea {id} pierde tags ASS", id = line.id));
        }
        if line.style != "Default" {
            warnings.push(tf!("linea {id} pierde estilo {style}", id = line.id, style = line.style));
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            to_srt_time(line.start),
            to_srt_time(line.end),
            plain
        ));
    }
    (out, warnings)
}
pub fn empty_extra() -> BTreeMap<String, String> {
    BTreeMap::new()
}
