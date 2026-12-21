//! Timecode files (v1 and v2): reading for VFR export and
//! writing from the media's real PTS.
//!
//! - v2: one timestamp in milliseconds (3 decimals) per frame.
//! - v1: `Assume <fps>` for CFR and `start,end,fps` ranges (1-based,
//!   inclusive) for VFR segments. Without ranges the number of
//!   frames cannot be inferred: the caller uses [`cfr_timecodes`].

use snapcue_contracts::{error, t, tf, Result, Time};
use std::{fs, io::Write, path::Path};

/// Writes a v2 file with the given timecodes (ms with 3 decimals).
pub fn write_timecodes_v2(path: &Path, timecodes: &[Time]) -> Result<()> {
    if timecodes.is_empty() {
        return Err(error(t!("timecodes: no hay fotogramas que escribir")));
    }
    let mut text = String::from("# timecode format v2\n");
    for time in timecodes {
        text.push_str(&format!("{:.3}\n", time.0 as f64 / 1000.0));
    }
    write_atomic(path, &text)
}

/// Writes a v1 CFR file (`Assume <fps>`), the usual format
/// when the video has a constant frame rate.
pub fn write_timecodes_v1_cfr(path: &Path, fps: f64) -> Result<()> {
    if !(fps.is_finite() && fps > 0.0) {
        return Err(error(tf!("timecodes: fps inválido ({fps})", fps = fps)));
    }
    write_atomic(path, &format!("# timecode format v1\nAssume {fps}\n"))
}

/// CFR timecodes of `frames` frames at `fps`.
pub fn cfr_timecodes(frames: usize, fps: f64) -> Result<Vec<Time>> {
    if !(fps.is_finite() && fps > 0.0) {
        return Err(error(tf!("timecodes: fps inválido ({fps})", fps = fps)));
    }
    Ok((0..frames)
        .map(|frame| Time((frame as f64 * 1_000_000.0 / fps).round() as i64))
        .collect())
}

/// `Assume <fps>` of a v1 file (to expand CFR when there are no ranges).
pub fn assume_fps(text: &str) -> Option<f64> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let header = lines.next()?.to_ascii_lowercase();
    if !header.starts_with('#') || !header.contains("v1") {
        return None;
    }
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("assume") {
            if let Ok(fps) = rest.trim().parse::<f64>() {
                if fps.is_finite() && fps > 0.0 {
                    return Some(fps);
                }
            }
        }
    }
    None
}

/// Reads v1/v2 and returns exactly `frames` timecodes: a v1 without ranges
/// (`Assume <fps>`) is expanded to the video's CFR.
pub fn parse_timecodes_for_frames(text: &str, frames: usize) -> Result<Vec<Time>> {
    if let Some(fps) = assume_fps(text) {
        let has_ranges = text.lines().map(str::trim).any(|line| {
            !line.is_empty()
                && !line.starts_with('#')
                && !line.to_ascii_lowercase().starts_with("assume")
                && line.contains(',')
        });
        if !has_ranges {
            return cfr_timecodes(frames, fps);
        }
    }
    parse_timecodes(text)
}

/// Reads a v1 or v2 file (`# timecode format vX` header required).
pub fn parse_timecodes(text: &str) -> Result<Vec<Time>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let header = lines
        .first()
        .ok_or_else(|| error(t!("timecodes: archivo vacío")))?;
    let lower = header.to_ascii_lowercase();
    if !lower.starts_with('#') {
        return Err(error(t!(
            "timecodes: falta la cabecera '# timecode format v1|v2'"
        )));
    }
    if lower.contains("v2") {
        parse_v2(&lines[1..])
    } else if lower.contains("v1") {
        parse_v1(&lines[1..])
    } else {
        Err(error(tf!("timecodes: formato desconocido en '{header}'", header = header)))
    }
}

fn parse_v2(lines: &[&str]) -> Result<Vec<Time>> {
    let mut times = Vec::with_capacity(lines.len());
    for line in lines {
        if line.starts_with('#') {
            continue;
        }
        let ms: f64 = line
            .parse()
            .map_err(|_| error(tf!("timecodes v2: valor inválido '{line}'", line = line)))?;
        if !ms.is_finite() || ms < 0.0 {
            return Err(error(tf!("timecodes v2: valor no válido '{line}'", line = line)));
        }
        times.push(Time((ms * 1000.0).round() as i64));
    }
    if times.is_empty() {
        return Err(error(t!("timecodes v2: sin fotogramas")));
    }
    Ok(times)
}

fn parse_v1(lines: &[&str]) -> Result<Vec<Time>> {
    let mut assume = 30.0_f64;
    let mut ranges: Vec<(usize, usize, f64)> = Vec::new();
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with('#') {
            continue;
        }
        if let Some(rest) = lower.strip_prefix("assume") {
            assume = rest
                .trim()
                .parse()
                .map_err(|_| error(tf!("timecodes v1: 'Assume' inválido '{line}'", line = line)))?;
            if !(assume.is_finite() && assume > 0.0) {
                return Err(error(tf!("timecodes v1: 'Assume' inválido '{line}'", line = line)));
            }
            continue;
        }
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return Err(error(tf!("timecodes v1: línea inválida '{line}'", line = line)));
        }
        let start: usize = parts[0]
            .parse()
            .map_err(|_| error(tf!("timecodes v1: rango inválido '{line}'", line = line)))?;
        let end: usize = parts[1]
            .parse()
            .map_err(|_| error(tf!("timecodes v1: rango inválido '{line}'", line = line)))?;
        let rate: f64 = parts[2]
            .parse()
            .map_err(|_| error(tf!("timecodes v1: rango inválido '{line}'", line = line)))?;
        if start == 0 || end < start || !(rate.is_finite() && rate > 0.0) {
            return Err(error(tf!("timecodes v1: rango inválido '{line}'", line = line)));
        }
        ranges.push((start, end, rate));
    }
    if ranges.is_empty() {
        return Err(error(t!(
            "timecodes v1: solo 'Assume' (CFR); usa cfr_timecodes(fotogramas, fps)"
        )));
    }
    for pair in ranges.windows(2) {
        if pair[1].0 <= pair[0].1 {
            return Err(error(t!("timecodes v1: rangos solapados o desordenados")));
        }
    }

    let frames = ranges.iter().map(|range| range.1).max().unwrap_or(0);
    let mut times = Vec::with_capacity(frames);
    let mut elapsed_ms = 0.0_f64;
    for frame in 1..=frames {
        times.push(Time((elapsed_ms * 1000.0).round() as i64));
        let rate = ranges
            .iter()
            .find(|(start, end, _)| frame >= *start && frame <= *end)
            .map(|(_, _, rate)| *rate)
            .unwrap_or(assume);
        elapsed_ms += 1000.0 / rate;
    }
    Ok(times)
}

/// Temporary file + `rename` (on Windows it replaces the existing destination).
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn output(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        (dir, path)
    }

    #[test]
    fn v2_parses_comments_blank_lines_bom_and_crlf() {
        let text = "\u{feff}# timecode format v2\r\n0.000\r\n\r\n40.000\r\n# nota\r\n80.500\r\n";
        assert_eq!(
            parse_timecodes(text).unwrap(),
            vec![Time(0), Time(40_000), Time(80_500)]
        );
    }

    #[test]
    fn v2_rejects_invalid_and_empty_input() {
        let err = parse_timecodes("# timecode format v2\nhola\n").expect_err("valor inválido");
        assert!(err.to_string().contains("valor inválido"), "{err}");
        let err = parse_timecodes("").expect_err("vacío");
        assert!(err.to_string().contains("vacío"), "{err}");
        let err = parse_timecodes("# timecode format v2\n").expect_err("sin fotogramas");
        assert!(err.to_string().contains("sin fotogramas"), "{err}");
        let err = parse_timecodes("# formato raro\n").expect_err("desconocido");
        assert!(err.to_string().contains("desconocido"), "{err}");
    }

    #[test]
    fn v1_range_uses_default_assume_before_it() {
        // 50 fps on frames 1..3; 30 fps by default before the range.
        let times = parse_timecodes("# timecode format v1\n1,3,50\n").unwrap();
        assert_eq!(times, vec![Time(0), Time(20_000), Time(40_000)]);
    }

    #[test]
    fn v1_uses_assume_before_the_first_range() {
        let times = parse_timecodes("# timecode format v1\nAssume 25\n2,3,50\n").unwrap();
        assert_eq!(times, vec![Time(0), Time(40_000), Time(60_000)]);
    }

    #[test]
    fn v1_rejects_overlaps_and_points_to_helper_without_ranges() {
        let err = parse_timecodes("# timecode format v1\n1,5,25\n4,8,50\n").expect_err("solape");
        assert!(err.to_string().contains("solapados"), "{err}");
        let err = parse_timecodes("# timecode format v1\nAssume 23.976\n").expect_err("cfr");
        assert!(err.to_string().contains("cfr_timecodes"), "{err}");
    }

    #[test]
    fn cfr_timecodes_matches_25fps_exactly() {
        assert_eq!(
            cfr_timecodes(3, 25.0).unwrap(),
            vec![Time(0), Time(40_000), Time(80_000)]
        );
        assert!(cfr_timecodes(3, 0.0).is_err());
    }

    #[test]
    fn writes_v2_that_reads_back_equal() {
        let (_dir, path) = output("salida.tc");
        let source = vec![Time(0), Time(40_000), Time(1_234_567)];
        write_timecodes_v2(&path, &source).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# timecode format v2\n"));
        assert_eq!(parse_timecodes(&text).unwrap(), source);
        assert!(write_timecodes_v2(&path, &[]).is_err());
    }

    #[test]
    fn writes_v1_cfr_header() {
        let (_dir, path) = output("cfr.tc");
        write_timecodes_v1_cfr(&path, 25.0).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# timecode format v1\nAssume 25\n"
        );
        assert!(write_timecodes_v1_cfr(&path, -1.0).is_err());
    }

    #[test]
    fn v1_assume_expands_to_the_video_frames() {
        let text = "# timecode format v1\nAssume 25\n";
        assert_eq!(assume_fps(text), Some(25.0));
        assert_eq!(
            parse_timecodes_for_frames(text, 3).unwrap(),
            vec![Time(0), Time(40_000), Time(80_000)]
        );
        // With ranges, the normal parser wins (the Assume is the previous value).
        let ranged = "# timecode format v1\nAssume 30\n2,3,50\n";
        assert_eq!(
            parse_timecodes_for_frames(ranged, 3).unwrap(),
            vec![Time(0), Time(33_333), Time(53_333)]
        );
        // v2 has no Assume and is read as is.
        let v2 = "# timecode format v2\n0.000\n40.000\n";
        assert_eq!(assume_fps(v2), None);
        assert_eq!(
            parse_timecodes_for_frames(v2, 2).unwrap(),
            vec![Time(0), Time(40_000)]
        );
    }
}
