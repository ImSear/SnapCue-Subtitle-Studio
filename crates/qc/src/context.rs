//! Project-specific references. Cut positions are confirmed shot boundaries,
//! never inferred from codec keyframes.
use crate::{Rules, reading::Checks};
use snapcue_contracts::{Time, t};
use std::collections::HashMap;

#[derive(Default, Clone, Debug)]
pub struct References {
    cuts: Vec<Time>,
    // First folded word -> possible approved spellings. Match whole tokens.
    terms: HashMap<String, Vec<Vec<String>>>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

impl References {
    pub fn from_cuts_ms(text: &str) -> Result<Self, String> {
        let mut cuts = vec![];
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let value = raw.split('#').next().unwrap_or_default().trim();
            if value.is_empty() {
                continue;
            }
            let Some(us) = value
                .parse::<i64>()
                .ok()
                .filter(|ms| *ms >= 0)
                .and_then(|v| v.checked_mul(1000))
            else {
                return Err(t!(
                    "El archivo de cortes requiere un tiempo en milisegundos por línea."
                )
                .into());
            };
            cuts.push(Time(us));
        }
        cuts.sort_unstable();
        cuts.dedup();
        Ok(Self {
            cuts,
            ..Default::default()
        })
    }
    pub fn cut_count(&self) -> usize {
        self.cuts.len()
    }

    pub fn set_terms<'a>(&mut self, terms: impl IntoIterator<Item = &'a str>) {
        self.terms.clear();
        for term in terms {
            let parts: Vec<_> = words(term).map(str::to_owned).collect();
            if let Some(first) = parts.first() {
                self.terms
                    .entry(first.to_lowercase())
                    .or_default()
                    .push(parts);
            }
        }
    }
    pub(crate) fn near_cut(&self, instant: Time, ms: u32) -> Option<i64> {
        if ms == 0 || self.cuts.is_empty() {
            return None;
        }
        let right = self.cuts.partition_point(|v| *v < instant);
        self.cuts[right.saturating_sub(1)..(right + 1).min(self.cuts.len())]
            .iter()
            .map(|cut| instant.0.abs_diff(cut.0))
            .min()
            .filter(|d| *d != 0 && *d <= u64::from(ms) * 1000)
            .map(|d| d.div_ceil(1000) as i64)
    }
    pub(crate) fn inconsistent_case(&self, text: &str) -> bool {
        if self.terms.is_empty() {
            return false;
        }
        let parts: Vec<_> = words(text).collect();
        for (i, first) in parts.iter().enumerate() {
            let Some(candidates) = self.terms.get(&first.to_lowercase()) else {
                continue;
            };
            for term in candidates {
                let Some(actual) = parts.get(i..i + term.len()) else {
                    continue;
                };
                if actual != term
                    && actual
                        .iter()
                        .zip(term)
                        .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
                    && !candidates.iter().any(|approved| actual == approved)
                {
                    return true;
                }
            }
        }
        false
    }
}

/// Adjustable starting limits. These are editorial presets, not certification.
pub fn preset(name: &str) -> Option<(Checks, Rules)> {
    let (chars, cps, minimum, gap, maximum) = match name {
        "readable" => (37, 15., 1000, 100, 7000),
        "compact" => (42, 20., 800, 80, 7000),
        "default" => return Some((Checks::default(), Rules::default())),
        _ => return None,
    };
    Some((
        Checks {
            max_chars: chars,
            cps_warn: cps,
            cps_bad: cps + 3.,
            min_duration_ms: minimum,
            ..Checks::default()
        },
        Rules {
            min_gap_ms: gap,
            max_duration_ms: maximum,
            ..Rules::default()
        },
    ))
}
