//! Analysis of a subtitle line's text for the interface: visible text
//! without ASS tags, characters, lines, characters per second (CPS) and
//! quality warnings. Pure functions, no egui.

use serde::{Deserialize, Serialize};
use snapcue_contracts::Time;
use snapcue_contracts::{t, tf};

/// Guideline limits (common subtitling guidelines).
pub const CPS_WARN: f64 = 17.0;
pub const CPS_BAD: f64 = 21.0;
pub const MIN_DURATION_US: i64 = 500_000;
pub const MAX_LINE_CHARS: usize = 42;

/// Which reading indicators are shown, and with which limits (they are stored in the preferences).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checks {
    /// Master switch: when it is off, no line indicator is evaluated or painted.
    pub enabled: bool,
    pub long_line: bool,
    pub reading_speed: bool,
    pub short_duration: bool,
    pub overlap: bool,
    pub max_chars: usize,
    pub cps_warn: f64,
    pub cps_bad: f64,
    pub min_duration_ms: i64,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            enabled: true,
            long_line: true,
            reading_speed: true,
            short_duration: true,
            overlap: true,
            max_chars: MAX_LINE_CHARS,
            cps_warn: CPS_WARN,
            cps_bad: CPS_BAD,
            min_duration_ms: MIN_DURATION_US / 1000,
        }
    }
}

impl Checks {
    /// Level of a reading speed according to the active limits (`Ok` if the indicator is off).
    pub fn cps_level(&self, value: f64) -> Severity {
        if !self.enabled || !self.reading_speed {
            Severity::Ok
        } else if value > self.cps_bad {
            Severity::Bad
        } else if value > self.cps_warn {
            Severity::Warn
        } else {
            Severity::Ok
        }
    }

    /// `true` if the CPS counter must be shown (when the indicator is off, the number is hidden).
    pub fn shows_cps(&self) -> bool {
        self.enabled && self.reading_speed
    }
}

/// Lowercase letters without diacritics (`Qué` → `que`, `Ñandú` → `nandu`, `ß` → `ss`) and typographic
/// quotes and dashes as plain ones, so a search ignores how the text was typed.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(|c| c.to_lowercase()) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
            'ĺ' | 'ļ' | 'ľ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
            'ŕ' | 'ŗ' | 'ř' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' => out.push('s'),
            'ţ' | 'ť' | 'ŧ' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            '‘' | '’' | '‚' | '`' | '´' => out.push('\''),
            '“' | '”' | '„' | '«' | '»' => out.push('"'),
            '–' | '—' | '‐' | '‑' => out.push('-'),
            '\u{300}'..='\u{36f}' => {}
            other => out.push(other),
        }
    }
    out
}

/// Search used by the subtitle filter: every word of `query` must appear in some of `fields`, ignoring case
/// and accents. A word without `\` is matched against the visible text (`{\b1}hola` still matches `hola`).
/// A word that contains `\` is matched against the raw text, so `\pos` keeps lines whose text has `\pos(`.
pub fn matches_all_words(query: &str, fields: &[&str]) -> bool {
    let words: Vec<String> = fold(query).split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return true;
    }
    let visible: Vec<String> = fields
        .iter()
        .map(|field| fold(&visible_text(field).replace('\n', " ")))
        .collect();
    let raw: Vec<String> = fields.iter().map(|field| fold(field)).collect();
    words.iter().all(|word| {
        let haystack = if word.contains('\\') { &raw } else { &visible };
        haystack.iter().any(|field| field.contains(word.as_str()))
    })
}

/// Removes the `{...}` tags and converts `\N`, `\n` and `\h` into what is seen.
pub fn visible_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let last_close = text.rfind('}');
    let mut chars = text.char_indices().peekable();
    while let Some((offset, c)) = chars.next() {
        match c {
            // An unclosed brace is literal text (that is how libass draws it).
            '{' if depth == 0 && last_close.is_none_or(|pos| pos < offset) => out.push('{'),
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '\\' => match chars.peek().map(|&(_, c)| c) {
                Some('N') | Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('h') => {
                    chars.next();
                    out.push(' ');
                }
                _ => out.push('\\'),
            },
            other => out.push(other),
        }
    }
    out
}

/// Visible text on a single line (line breaks shown as « ⏎ ») for the table.
pub fn one_line(text: &str) -> String {
    visible_text(text).replace('\n', " ⏎ ")
}

/// Characters that count toward CPS (without spaces or line breaks).
pub fn counted_chars(text: &str) -> usize {
    visible_text(text)
        .chars()
        .filter(|c| !c.is_whitespace())
        .count()
}

/// Number of visible lines.
pub fn visible_lines(text: &str) -> usize {
    let visible = visible_text(text);
    if visible.is_empty() {
        0
    } else {
        visible.split('\n').count()
    }
}

/// Length of the longest visible line.
pub fn longest_line(text: &str) -> usize {
    visible_text(text)
        .split('\n')
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
}

/// Characters per second; `None` if the duration is not positive.
pub fn cps(text: &str, start: Time, end: Time) -> Option<f64> {
    let duration = end.0.saturating_sub(start.0);
    if duration <= 0 {
        return None;
    }
    Some(counted_chars(text) as f64 / (duration as f64 / 1_000_000.0))
}

/// Severity of a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Ok,
    Warn,
    Bad,
}

/// Quality warning for a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    /// Reading too fast.
    FastReading(Severity),
    /// Duration under 0.5 s.
    ShortDuration,
    /// End before or equal to the start.
    NonPositiveDuration,
    /// Overlaps the next line.
    OverlapsNext,
    /// A visible line exceeds the recommended width.
    LongLine,
}

impl Issue {
    pub fn severity(self) -> Severity {
        match self {
            Issue::FastReading(severity) => severity,
            Issue::NonPositiveDuration | Issue::OverlapsNext => Severity::Bad,
            Issue::ShortDuration | Issue::LongLine => Severity::Warn,
        }
    }

    pub fn label(self) -> String {
        self.label_with(&Checks::default())
    }

    /// Warning text with the configured limits.
    pub fn label_with(self, checks: &Checks) -> String {
        match self {
            Issue::FastReading(Severity::Bad) => t!("Lectura muy rápida").to_owned(),
            Issue::FastReading(_) => t!("Lectura rápida").to_owned(),
            Issue::ShortDuration => tf!(
                "Duración menor de {secs} s",
                secs = format!("{:.1}", checks.min_duration_ms as f64 / 1000.0).replace('.', ",")
            ),
            Issue::NonPositiveDuration => t!("El fin no es posterior al inicio").to_owned(),
            Issue::OverlapsNext => t!("Se solapa con la línea siguiente").to_owned(),
            Issue::LongLine => tf!(
                "Línea demasiado larga (más de {max} caracteres)",
                max = checks.max_chars
            ),
        }
    }
}

/// Checks a line (comment lines are not evaluated).
pub fn check(
    text: &str,
    start: Time,
    end: Time,
    next_start: Option<Time>,
    comment: bool,
) -> Vec<Issue> {
    check_with(text, start, end, next_start, comment, &Checks::default())
}

/// Like [`check`], with the indicators and limits chosen by the user. An end before the start
/// is always flagged (it is a data error, not a style issue) while the master switch is on.
pub fn check_with(
    text: &str,
    start: Time,
    end: Time,
    next_start: Option<Time>,
    comment: bool,
    checks: &Checks,
) -> Vec<Issue> {
    if comment || !checks.enabled {
        return Vec::new();
    }
    check_visible(&visible_text(text), start, end, next_start, checks)
}

pub(crate) fn check_visible(
    plain: &str,
    start: Time,
    end: Time,
    next_start: Option<Time>,
    checks: &Checks,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    if end.0 <= start.0 {
        issues.push(Issue::NonPositiveDuration);
    } else {
        if checks.short_duration
            && end.0.saturating_sub(start.0) < checks.min_duration_ms.saturating_mul(1000)
        {
            issues.push(Issue::ShortDuration);
        }
        if checks.reading_speed {
            let chars = plain.chars().filter(|c| !c.is_whitespace()).count();
            let value = chars as f64 / (end.0.saturating_sub(start.0) as f64 / 1_000_000.0);
            match checks.cps_level(value) {
                Severity::Bad => issues.push(Issue::FastReading(Severity::Bad)),
                Severity::Warn => issues.push(Issue::FastReading(Severity::Warn)),
                Severity::Ok => {}
            }
        }
    }
    if checks.overlap && next_start.is_some_and(|next| end.0 > next.0) {
        issues.push(Issue::OverlapsNext);
    }
    if checks.long_line
        && plain
            .split('\n')
            .any(|s| s.chars().count() > checks.max_chars)
    {
        issues.push(Issue::LongLine);
    }
    issues
}

/// Highest severity in a set of warnings.
pub fn worst(issues: &[Issue]) -> Severity {
    issues
        .iter()
        .map(|issue| issue.severity())
        .max()
        .unwrap_or(Severity::Ok)
}
