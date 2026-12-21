//! Non-destructive diagnostics and approved, project-local editorial data.
use super::*;
use crate::subtext::{self, Checks};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub checks: Option<Checks>,
    pub rules: snapcue_qc::Rules,
    pub exceptions: HashSet<String>,
    pub memory: Vec<Pair>,
    pub fx: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pair {
    pub languages: String,
    pub source: String,
    pub target: String,
    pub term: bool,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
impl Profile {
    pub fn location(path: &Path) -> Option<PathBuf> {
        let key = digest(path.as_os_str().as_encoded_bytes());
        Some(
            snapcue_platform::paths::config_dir()
                .ok()?
                .join("projects")
                .join(format!("{key}.json")),
        )
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(error)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(error)?
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).map_err(error)?;
        std::fs::rename(tmp, path).map_err(error)
    }
    pub fn load(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).map_err(error)?;
        let mut value: Self = serde_json::from_slice(&data).map_err(error)?;
        if let Some(c) = &mut value.checks {
            c.max_chars = c.max_chars.clamp(10, 200);
            c.min_duration_ms = c.min_duration_ms.clamp(50, 5000);
            c.cps_warn = c.cps_warn.clamp(5., 60.);
            c.cps_bad = c.cps_bad.clamp(c.cps_warn, 80.);
        }
        Ok(value)
    }
    pub fn approve(&mut self, pair: Pair) -> bool {
        if pair.languages.trim().is_empty()
            || pair.source.trim().is_empty()
            || pair.target.trim().is_empty()
            || pair.source.contains(['{', '}', '\n', '\r'])
            || pair.target.contains(['{', '}', '\n', '\r'])
            || separators(&pair.source) != separators(&pair.target)
        {
            return false;
        }
        self.memory.retain(|p| {
            p.languages != pair.languages || p.term != pair.term || p.source != pair.source
        });
        self.memory.push(pair);
        true
    }
}

fn separators(s: &str) -> Vec<&str> {
    s.match_indices('\\')
        .filter_map(|(i, _)| {
            s.get(i..i + 2)
                .filter(|x| matches!(*x, "\\N" | "\\n" | "\\h"))
        })
        .collect()
}

pub use snapcue_qc::{balanced, drawing, untag};

pub struct Finding {
    pub index: usize,
    pub id: u64,
    pub issue: String,
    pub key: String,
    pub proposal: Option<String>,
    pub marked: bool,
}

/// Preserve the original line-only API for callers without a style table.
pub fn inspect(lines: &[SubtitleLine], checks: &Checks, video_end: Option<Time>) -> Vec<Finding> {
    findings(lines, snapcue_qc::inspect(lines, checks, &Default::default(), video_end, &[]))
}

pub fn inspect_document(doc: &Document, checks: &Checks, rules: &snapcue_qc::Rules, video_end: Option<Time>) -> Vec<Finding> {
    findings(&doc.lines, snapcue_qc::review(doc, checks, rules, video_end))
}

pub fn inspect_references(doc: &Document, checks: &Checks, rules: &snapcue_qc::Rules, video_end: Option<Time>, references: &snapcue_qc::References) -> Vec<Finding> {
    findings(&doc.lines, snapcue_qc::review_with(doc, checks, rules, video_end, references))
}

fn findings(lines: &[SubtitleLine], rows: Vec<snapcue_qc::Row>) -> Vec<Finding> {
    rows.into_iter().map(|row| {
        let index = row.index;
        let line = &lines[index];
        // Keep existing project exceptions valid for unchanged diagnostics.
        let notes: Vec<_> = row.problems.into_iter().map(|p|p.message).collect();
        let key = digest(format!("{}\0{}\0{}\0{}\0{}\0{:?}",
            line.start.0, line.end.0, line.layer, line.style, line.text, notes).as_bytes());
        Finding { index, id: line.id, issue: notes.join(" · "), key, proposal: row.proposal, marked: false }
    }).collect()
}

pub fn apply(
    core: &mut AppCore,
    rows: &[Finding],
    key: (u64, u64),
    field: snapcue_editor::SearchField,
) -> bool {
    if key != core.doc_key() {
        return false;
    }
    let chosen: HashMap<_, _> = rows
        .iter()
        .filter(|r| r.marked)
        .filter_map(|r| Some((r.id, r.proposal.as_ref()?)))
        .collect();
    if chosen.is_empty() {
        return false;
    }
    core.transform_document(&t!("Revisión inteligente"), |doc| {
        for line in &mut doc.lines {
            if let Some(text) = chosen.get(&line.id) {
                use snapcue_editor::SearchField::*;
                let target = match field {
                    Text => &mut line.text,
                    Actor => &mut line.actor,
                    Style => &mut line.style,
                    Effect => &mut line.effect,
                };
                target.clone_from(text);
            }
        }
    })
}

pub fn suggestions(lines: &[SubtitleLine], profile: &Profile, language: &str) -> Vec<Finding> {
    let mut matches = Vec::new();
    let phrases: HashMap<_, _> = profile
        .memory
        .iter()
        .filter(|p| !p.term && p.languages == language)
        .map(|p| (p.source.as_str(), p.target.as_str()))
        .collect();
    for (index, line) in lines.iter().enumerate().filter(|(_, l)| !l.comment) {
        let Some((a, b, c)) = untag(&line.text) else {
            continue;
        };
        if let Some(&to) = phrases.get(b)
            && to != b
            && !to.contains(['{', '}', '\r', '\n'])
            && separators(b) == separators(to)
        {
            matches.push(Finding {
                index,
                id: line.id,
                issue: t!("Coincidencia exacta").to_owned(),
                key: String::new(),
                proposal: Some(format!("{a}{to}{c}")),
                marked: false,
            });
        }
    }
    matches
}

pub fn csv(lines: &[SubtitleLine], rows: &[Finding], exceptions: &HashSet<String>) -> String {
    fn escaped(s: &str) -> String {
        let guard = if s.trim_start().starts_with(['=', '+', '-', '@']) {
            "'"
        } else {
            ""
        };
        format!("\"{guard}{}\"", s.replace('"', "\"\""))
    }
    let mut result =
        "\u{feff}row,start,end,style,diagnostic,text,suggestion,ignored\r\n".to_string();
    for row in rows {
        if let Some(l) = lines.get(row.index).filter(|l| l.id == row.id) {
            result.push_str(&format!(
                "{},{},{},{},{},{},{},{}\r\n",
                row.index + 1,
                l.start.ass(),
                l.end.ass(),
                escaped(&l.style),
                escaped(&row.issue),
                escaped(&l.text),
                escaped(row.proposal.as_deref().unwrap_or("")),
                exceptions.contains(&row.key)
            ));
        }
    }
    result
}

/// Plain export cannot convey these ASS features.
pub fn export_losses(lines: &[SubtitleLine]) -> (usize, usize, usize) {
    let mut counts = (0, 0, 0);
    for line in lines.iter().filter(|l| !l.comment) {
        let s = &line.text;
        if s.contains('{') || !line.style.eq_ignore_ascii_case("default") {
            counts.0 += 1
        }
        if ["\\pos(", "\\move(", "\\org(", "\\an", "\\clip(", "\\iclip("]
            .iter()
            .any(|tag| s.contains(tag))
        {
            counts.1 += 1
        }
        if s.contains("\\k") || s.contains("\\K") {
            counts.2 += 1
        }
    }
    counts
}

pub fn shift_risks(
    lines: &[SubtitleLine],
    changes: &[(u64, Time, Time)],
    limit: Option<Time>,
) -> (usize, usize, usize) {
    let edits: HashMap<_, _> = changes.iter().map(|&(id, a, b)| (id, (a, b))).collect();
    let mut intervals = Vec::new();
    let mut invalid = 0;
    let mut outside = 0;
    for l in lines.iter().filter(|l| !l.comment) {
        let (a, b) = edits.get(&l.id).copied().unwrap_or((l.start, l.end));
        if edits.contains_key(&l.id) {
            invalid += usize::from(a >= b);
            outside += usize::from(a.0 < 0 || limit.is_some_and(|v| b > v));
        }
        intervals.push((l.layer, a, b, l));
    }
    intervals.sort_by_key(|(layer, a, _, l)| (*layer, *a, l.id));
    let overlaps = intervals
        .windows(2)
        .filter(|pair| {
            let (layer, _, end, x) = pair[0];
            let (other, start, _, y) = pair[1];
            layer == other && end > start && (x.end <= y.start || y.end <= x.start)
        })
        .count();
    (invalid, outside, overlaps)
}

pub fn speech_edits(
    input: &[snapcue_ai::whisper::WhisperSegment],
    selected: &[bool],
    checks: &Checks,
) -> Vec<snapcue_ai::whisper::WhisperSegment> {
    let mut out: Vec<snapcue_ai::whisper::WhisperSegment> = Vec::new();
    let mut contiguous = false;
    for (s, include) in input.iter().zip(selected) {
        if !include || s.text.trim().is_empty() {
            contiguous = false;
            continue;
        }
        if contiguous
            && let Some(prev) = out.last_mut()
            && (0..=180_000).contains(&s.start.0.saturating_sub(prev.end.0))
            && !prev
                .text
                .trim_end()
                .ends_with(['.', '?', '!', '。', '？', '！', '…'])
            && s.end.0.saturating_sub(prev.start.0) <= 6_000_000
        {
            let joined = format!("{} {}", prev.text.trim(), s.text.trim());
            if joined.chars().count() <= checks.max_chars * 2
                && subtext::cps(&joined, prev.start, s.end).is_some_and(|v| v <= checks.cps_warn)
            {
                prev.end = s.end;
                prev.text = joined;
                prev.confidence = prev.confidence.min(s.confidence);
                continue;
            }
        }
        out.push(s.clone());
        contiguous = true;
    }
    for s in &mut out {
        if let Some(b) = balanced(&s.text, checks.max_chars) {
            s.text = b
        }
    }
    out
}

/// Resolve inline changes as well as the base style. Skip vector paths.
pub fn glyph_usage(doc: &Document) -> BTreeMap<(String, bool, bool), BTreeSet<char>> {
    use snapcue_editor::asstags::{Piece, Tag, parse};
    let styles: HashMap<_, _> = styles_of(doc)
        .into_iter()
        .map(|s| (s.name, (s.fontname, s.bold, s.italic)))
        .collect();
    let mut map = BTreeMap::new();
    for line in doc.lines.iter().filter(|l| !l.comment) {
        let Some(base) = styles.get(&line.style).or_else(|| styles.get("Default")) else {
            continue;
        };
        let mut current = base.clone();
        let mut drawing = false;
        for piece in parse(&line.text).pieces {
            match piece {
                Piece::Text(s) if !drawing => map
                    .entry(current.clone())
                    .or_insert_with(BTreeSet::new)
                    .extend(subtext::visible_text(&s).chars()),
                Piece::Tags(tags) => {
                    for tag in tags {
                        match tag.tag {
                            Tag::Fn(name) => {
                                current.0 = if name.is_empty() {
                                    base.0.clone()
                                } else {
                                    name
                                }
                            }
                            Tag::B(weight) => current.1 = weight == 1 || weight >= 600,
                            Tag::I(value) => current.2 = value,
                            Tag::P(value) => drawing = value != 0,
                            Tag::R(name) => {
                                current = name
                                    .as_ref()
                                    .and_then(|s| styles.get(s))
                                    .unwrap_or(base)
                                    .clone();
                                drawing = false
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    map
}

pub fn font_coverage(doc: &Document) -> Result<Vec<String>> {
    let usage = glyph_usage(doc);
    let installed = snapcue_platform::installed_fonts()?;
    let mut report = Vec::new();
    for ((name, b, i), characters) in usage {
        if let Some(font) = snapcue_platform::find_font(&installed, &name, b, i) {
            let missing = snapcue_platform::fonts::missing_glyphs(&font.file, &characters)?;
            if !missing.is_empty() {
                let codes = missing
                    .iter()
                    .take(30)
                    .map(|c| format!("U+{:04X}", *c as u32))
                    .collect::<Vec<_>>()
                    .join(" ");
                report.push(tf!(
                    "{font} · {n} glifos ausentes · {codes}",
                    font = font.file.display(),
                    n = missing.len(),
                    codes = codes
                ));
            }
        } else {
            report.push(tf!("Fuente sin resolver · {name}", name = name))
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_sorted_layers_comments_and_sensitive_ass() {
        let lines = vec![
            SubtitleLine {
                start: Time(3_000_000),
                end: Time(4_000_000),
                text: "Late".into(),
                ..Default::default()
            },
            SubtitleLine {
                comment: true,
                ..Default::default()
            },
            SubtitleLine {
                id: 3,
                text: "Early".into(),
                ..Default::default()
            },
            SubtitleLine {
                layer: 1,
                text: "Title".into(),
                ..Default::default()
            },
        ];
        let result = inspect(&lines, &Checks::default(), None);
        assert_eq!(result.iter().map(|r| r.index).collect::<Vec<_>>(), [2]);
        assert_eq!(
            balanced(r"{\b1}hola mundo{\b0}", 6).as_deref(),
            Some(r"{\b1}hola\Nmundo{\b0}")
        );
        for text in [
            r"{\k4}hola mundo",
            r"hola {\b1}mundo",
            r"{\p1}m 4 7 l 6 8",
            r"hola\Nmundo",
        ] {
            assert!(balanced(text, 6).is_none())
        }
    }
    #[test]
    fn review_batch_is_atomic_and_rejects_outdated_proposals() {
        let mut core = AppCore::new();
        core.new_document();
        let ids = core.insert_lines(
            (0..1000)
                .map(|n| SubtitleLine {
                    text: format!("Before {n}"),
                    ..Default::default()
                })
                .collect(),
        );
        let mut rows: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(index, &id)| Finding {
                index,
                id,
                issue: String::new(),
                key: String::new(),
                proposal: Some(format!("After {index}")),
                marked: true,
            })
            .collect();
        rows[417].marked = false;
        let key = core.doc_key();
        assert!(apply(
            &mut core,
            &rows,
            key,
            snapcue_editor::SearchField::Text
        ));
        assert!(!apply(
            &mut core,
            &rows,
            key,
            snapcue_editor::SearchField::Actor
        ));
        for (i, l) in core.document().unwrap().lines.iter().enumerate() {
            assert_eq!(l.id, ids[i]);
            assert_eq!(
                l.text,
                if i == 417 {
                    format!("Before {i}")
                } else {
                    format!("After {i}")
                }
            );
        }
        assert!(core.undo());
        for (i, l) in core.document().unwrap().lines.iter().enumerate() {
            assert_eq!(l.id, ids[i]);
            assert_eq!(l.text, format!("Before {i}"));
        }
    }
    #[test]
    fn reports_loss_and_new_overlaps_without_editing() {
        let lines = vec![
            SubtitleLine {
                id: 1,
                style: "Title".into(),
                text: r"{\pos(10,20)\k8}a".into(),
                start: Time(0),
                end: Time(100),
                ..Default::default()
            },
            SubtitleLine {
                id: 2,
                text: "b".into(),
                style: "Default".into(),
                start: Time(120),
                end: Time(150),
                ..Default::default()
            },
        ];
        assert_eq!(export_losses(&lines), (1, 1, 1));
        assert_eq!(
            shift_risks(&lines, &[(2, Time(90), Time(201))], Some(Time(200))),
            (0, 1, 1)
        );
        assert_eq!(
            shift_risks(&lines, &[(2, Time(150), Time(150))], None),
            (1, 0, 0)
        );
    }
    #[test]
    fn speech_edits_respect_pauses_punctuation_and_exclusions() {
        use snapcue_ai::whisper::WhisperSegment;
        let input: Vec<_> = ["One", "two.", "Three", "four"]
            .iter()
            .enumerate()
            .map(|(i, t)| WhisperSegment {
                start: Time::from_ms(i as i64 * 1100),
                end: Time::from_ms(i as i64 * 1100 + 1000),
                text: (*t).into(),
                confidence: 0.95,
                no_speech_prob: 0.,
            })
            .collect();
        let checks = Checks::default();
        let output = speech_edits(&input, &[true; 4], &checks);
        assert_eq!(output.len(), 2);
        assert_eq!(output[0].text, "One two.");
        assert_eq!(output[1].end, input[3].end);
        let output = speech_edits(&input, &[true, false, true, false], &checks);
        assert_eq!(output.len(), 2);
        assert_eq!(output[1].text, "Three");
    }
    #[test]
    fn exact_memory_preserves_tags_and_is_language_local() {
        let mut p = Profile::default();
        assert!(p.approve(Pair {
            languages: "EN-ES".into(),
            source: "Hi".into(),
            target: "Hola".into(),
            term: false
        }));
        let lines = [SubtitleLine {
            text: r"{\t(0,30,\fs50)}Hi{\r}".into(),
            ..Default::default()
        }];
        assert!(suggestions(&lines, &p, "ES-EN").is_empty());
        assert_eq!(
            suggestions(&lines, &p, "EN-ES")[0].proposal.as_deref(),
            Some(r"{\t(0,30,\fs50)}Hola{\r}")
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.json");
        p.save(&path).unwrap();
        assert_eq!(Profile::load(&path).unwrap().memory.len(), 1);
    }
}
