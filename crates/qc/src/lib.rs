//! Read-only quality checks shared by the desktop and the command line.
#![forbid(unsafe_code)]

mod ass;
mod context;
pub use context::{References, preset};
pub mod reading;
use reading::{Checks, Issue};
use serde::{Deserialize, Serialize};
use snapcue_contracts::{Document, SubtitleLine, Time, t, tf};
use std::collections::{HashMap, HashSet};

/// Optional timing thresholds use milliseconds. Zero disables a threshold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub min_gap_ms: u32,
    pub max_duration_ms: u32,
    pub max_lines: usize,
    pub check_ass: bool,
    pub check_positions: bool,
    pub check_karaoke: bool,
    pub cut_margin_ms: u32,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            min_gap_ms: 0,
            max_duration_ms: 0,
            max_lines: 2,
            check_ass: true,
            check_positions: true,
            check_karaoke: true,
            cut_margin_ms: 80,
        }
    }
}

/// Stable codes are independent of the application's display language.
#[derive(Debug, Serialize)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Row {
    /// Zero-based index in the source document, including comments.
    pub index: usize,
    pub problems: Vec<Problem>,
    #[serde(skip_serializing)]
    pub proposal: Option<String>,
}

/// Only a wholly contiguous visible span can be replaced. Never guess where
/// internal formatting should move in a translated sentence.
pub fn untag(text: &str) -> Option<(&str, &str, &str)> {
    let mut body = text;
    while body.starts_with('{') {
        body = &body[body.find('}')? + 1..]
    }
    let prefix = &text[..text.len() - body.len()];
    while body.ends_with('}') {
        body = &body[..body.rfind('{')?]
    }
    if body.contains(['{', '}']) || drawing(text) {
        return None;
    }
    Some((prefix, body, &text[prefix.len() + body.len()..]))
}
pub fn drawing(text: &str) -> bool {
    text.split("\\p").skip(1).any(|p| {
        p.trim_start()
            .starts_with(['1', '2', '3', '4', '5', '6', '7', '8', '9'])
    })
}

/// Suggest a balanced break, preferring punctuation. Never split a word or
/// silently discard an existing hard break, karaoke timing or vector data.
pub fn balanced(text: &str, width: usize) -> Option<String> {
    let (prefix, body, suffix) = untag(text)?;
    if body.contains(['\\', '\n']) || prefix.contains("\\k") || prefix.contains("\\K") {
        return None;
    }
    let length = body.chars().count();
    if length <= width || length > width.saturating_mul(2).saturating_add(1) {
        return None;
    }
    let mut best = None;
    for (i, (at, ch)) in body.char_indices().enumerate() {
        if ch != ' ' || i == 0 || i + 1 == length {
            continue;
        }
        let right = length - i - 1;
        if i > width
            || right > width
            || body[..at].ends_with(' ')
            || body[at + 1..].starts_with(' ')
        {
            continue;
        }
        let score = i.abs_diff(right)
            + if body[..at].ends_with(['.', '!', '?', ',', '…', '。', ';']) {
                0
            } else {
                6
            };
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, at))
        }
    }
    best.map(|(_, at)| format!("{prefix}{}\\N{}{suffix}", &body[..at], &body[at + 1..]))
}

// Only interpret actual override blocks. Literal braces and comments
// are not syntax errors. Allow nested transform and clip arguments.
fn malformed_override(text: &str) -> bool {
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else {
            return rest.trim_start().starts_with('\\');
        };
        let block = rest[..close].trim_start();
        if block.starts_with('\\') {
            let mut depth = 0usize;
            for c in block.chars() {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => return true,
                    ')' => depth -= 1,
                    '{' => return true,
                    _ => {}
                }
            }
            if depth != 0 {
                return true;
            }
        }
        rest = &rest[close + 1..];
    }
    false
}

/// Inspect the document using the declared styles and optional video end time.
pub fn review(doc: &Document, checks: &Checks, rules: &Rules, video_end: Option<Time>) -> Vec<Row> {
    review_with(doc, checks, rules, video_end, &References::default())
}

pub fn review_with(
    doc: &Document,
    checks: &Checks,
    rules: &Rules,
    video_end: Option<Time>,
    references: &References,
) -> Vec<Row> {
    let styles = if rules.check_ass {
        snapcue_editor::style_names(&doc.sections)
    } else {
        Vec::new()
    };
    inspect_with(
        &doc.lines,
        checks,
        rules,
        video_end,
        &styles,
        snapcue_editor::play_res(doc),
        references,
    )
}

pub fn inspect(
    lines: &[SubtitleLine],
    checks: &Checks,
    rules: &Rules,
    video_end: Option<Time>,
    styles: &[String],
) -> Vec<Row> {
    inspect_with(
        lines,
        checks,
        rules,
        video_end,
        styles,
        None,
        &References::default(),
    )
}

fn inspect_with(
    lines: &[SubtitleLine],
    checks: &Checks,
    rules: &Rules,
    video_end: Option<Time>,
    styles: &[String],
    size: Option<(u32, u32)>,
    references: &References,
) -> Vec<Row> {
    let mut anchors = ass::Anchors::default();
    let styles: HashSet<_> = styles.iter().map(|s| s.trim().to_lowercase()).collect();
    let mut order: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.comment)
        .collect();
    order.sort_unstable_by_key(|(i, l)| (l.layer, l.start, *i));
    // Find exact repeats even if an unrelated simultaneous line lies between
    // them. Only retain signatures at a single timestamp on one layer.
    let mut duplicates = HashMap::new();
    let mut previous = None;
    let mut rows = Vec::new();
    for (n, (idx, line)) in order.iter().copied().enumerate() {
        let next = order
            .get(n + 1)
            .copied()
            .filter(|(_, l)| l.layer == line.layer);
        let draw = drawing(&line.text);
        let plain = if draw {
            String::new()
        } else {
            reading::visible_text(&line.text)
        };
        let mut problems = Vec::new();
        let mut add = |code, message| problems.push(Problem { code, message });
        for issue in reading::check_visible(
            &plain,
            line.start,
            line.end,
            next.map(|(_, l)| l.start),
            checks,
        ) {
            let code = match issue {
                Issue::FastReading(_) => "reading_speed",
                Issue::ShortDuration => "short_duration",
                Issue::NonPositiveDuration => "invalid_duration",
                Issue::OverlapsNext => "overlap",
                Issue::LongLine => "line_length",
            };
            let label = if issue == Issue::OverlapsNext {
                tf!("Solape con la fila {n}", n = order[n + 1].0 + 1)
            } else {
                issue.label_with(checks)
            };
            add(code, label);
        }
        let time = (line.layer, line.start);
        if previous != Some(time) {
            duplicates.clear();
            previous = Some(time);
        }
        let malformed = rules.check_ass && malformed_override(&line.text);
        if malformed {
            add(
                "ass_syntax",
                t!("Bloque ASS sin cerrar o paréntesis desparejados").into(),
            );
        }
        if rules.check_ass
            && !styles.is_empty()
            && !line.style.trim().is_empty()
            && !styles.contains(&line.style.trim().to_lowercase())
        {
            add(
                "missing_style",
                tf!("Estilo no definido: {style}", style = line.style),
            );
        }
        if rules.check_ass && !malformed && line.text.contains('{') {
            anchors.check(
                idx,
                line,
                &styles,
                size,
                rules,
                !draw && !plain.trim().is_empty(),
                &mut add,
            );
        }
        if !draw {
            if references.inconsistent_case(&plain) {
                add(
                    "glossary_case",
                    t!("Las mayúsculas no coinciden con el glosario aprobado.").into(),
                );
            }
            if let Some(ms) = references.near_cut(line.start, rules.cut_margin_ms) {
                add(
                    "start_near_cut",
                    tf!("Inicio a {ms} ms del cambio de plano.", ms = ms),
                );
            }
            if let Some(ms) = references.near_cut(line.end, rules.cut_margin_ms) {
                add(
                    "end_near_cut",
                    tf!("Final a {ms} ms del cambio de plano.", ms = ms),
                );
            }
            if plain.trim().is_empty() {
                add("empty", t!("Diálogo sin texto visible").into())
            }
            if rules.max_lines > 0 && plain.split('\n').count() > rules.max_lines {
                add(
                    "line_count",
                    if rules.max_lines == 2 {
                        t!("Más de dos renglones").into()
                    } else {
                        tf!("Más de {max} renglones", max = rules.max_lines)
                    },
                );
            }
            if plain.contains("  ") {
                add("double_space", t!("Espacio duplicado").into())
            }
            let key = (
                line.end.0,
                &line.text,
                &line.style,
                &line.actor,
                &line.effect,
                &line.margin_l,
                &line.margin_r,
                &line.margin_v,
            );
            if duplicates.insert(key, idx).is_some() {
                add("duplicate", t!("Diálogo duplicado").into());
            }
            if rules.max_duration_ms > 0
                && line.end.0.saturating_sub(line.start.0) > i64::from(rules.max_duration_ms) * 1000
            {
                add(
                    "long_duration",
                    tf!("Duración superior a {ms} ms", ms = rules.max_duration_ms),
                );
            }
            if rules.min_gap_ms > 0
                && line.end > line.start
                && let Some((i, other)) = next
                && other.end > other.start
                && other.start >= line.end
                && !drawing(&other.text)
            {
                let gap = other.start.0.saturating_sub(line.end.0);
                if gap < i64::from(rules.min_gap_ms) * 1000 {
                    add(
                        "short_gap",
                        tf!(
                            "Separación de {ms} ms con la fila {row}",
                            ms = gap / 1000,
                            row = i + 1
                        ),
                    );
                }
            }
        }
        if line.start.0 < 0 || video_end.is_some_and(|v| line.end > v) {
            add("outside_video", t!("Fuera del vídeo").into())
        }
        if !problems.is_empty() {
            let proposal = if checks.enabled
                && checks.long_line
                && rules.max_lines != 1
                && !malformed
                && !draw
            {
                balanced(&line.text, checks.max_chars)
            } else {
                None
            };
            rows.push(Row {
                index: idx,
                problems,
                proposal,
            });
        }
    }
    anchors.finish(&mut rows);
    rows.sort_unstable_by_key(|row| row.index);
    rows
}
