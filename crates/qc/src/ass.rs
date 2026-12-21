//! Static, conservative ASS diagnostics. No transforms are evaluated here.
use crate::{Problem, Row, Rules};
use snapcue_contracts::{SubtitleLine, Time, t, tf};
use std::collections::HashSet;

type Anchor = (u64, u64, Time, usize, Time);

#[derive(Default)]
pub(super) struct Anchors(Vec<Anchor>);

fn coordinates<'a>(tag: &'a str, name: &str) -> Option<Vec<f64>> {
    let body = tag
        .strip_prefix(name)?
        .trim()
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let mut values = vec![];
    for token in body.split(',') {
        if values.len() >= 6 {
            return None;
        }
        let n: f64 = token.trim().parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        values.push(if n == 0.0 { 0.0 } else { n });
    }
    Some(values)
}

impl Anchors {
    pub fn check(
        &mut self,
        idx: usize,
        line: &SubtitleLine,
        styles: &HashSet<String>,
        size: Option<(u32, u32)>,
        rules: &Rules,
        visible: bool,
        mut add: impl FnMut(&'static str, String),
    ) {
        let mut position = None;
        let mut fixed = true;
        let mut outside = false;
        let mut karaoke = 0i64;
        let mut longest = 0;
        let mut unknown_reset = false;
        let mut rest = line.text.as_str();
        while let Some((_, tail)) = rest.split_once('{') {
            let Some((block, tail)) = tail.split_once('}') else {
                break;
            };
            rest = tail;
            let mut level = 0usize;
            let mut start = None;
            // Ignore modifiers nested in \t() and drawing data in \clip().
            for (i, ch) in block
                .char_indices()
                .chain(std::iter::once((block.len(), '\\')))
            {
                match ch {
                    '(' => level += 1,
                    ')' => level = level.saturating_sub(1),
                    '\\' if level == 0 => {
                        let Some(begin) = start.replace(i + 1) else {
                            continue;
                        };
                        let tag = block[begin..i].trim();
                        if let Some(style) = tag
                            .strip_prefix('r')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            unknown_reset |=
                                !styles.is_empty() && !styles.contains(&style.to_lowercase());
                        }
                        if rules.check_karaoke {
                            for prefix in ["kf", "ko", "kt", "K", "k"] {
                                if let Some(value) = tag.strip_prefix(prefix) {
                                    if let Ok(cs) = value.trim().parse::<u64>() {
                                        let us =
                                            cs.saturating_mul(10000).min(i64::MAX as u64) as i64;
                                        karaoke = if prefix == "kt" {
                                            us
                                        } else {
                                            karaoke.saturating_add(us)
                                        };
                                        longest = longest.max(karaoke);
                                    }
                                    break;
                                }
                            }
                        }
                        if !rules.check_positions || !visible {
                            continue;
                        }
                        let beyond = |x: f64, y: f64| {
                            size.is_some_and(|(w, h)| {
                                w > 0
                                    && h > 0
                                    && (x < 0. || y < 0. || x > f64::from(w) || y > f64::from(h))
                            })
                        };
                        if let Some(pos) = coordinates(tag, "pos").filter(|v| v.len() == 2) {
                            outside |= beyond(pos[0], pos[1]);
                            fixed &= position.is_none();
                            position = Some((pos[0].to_bits(), pos[1].to_bits()));
                        } else if let Some(path) =
                            coordinates(tag, "move").filter(|v| matches!(v.len(), 4 | 6))
                        {
                            outside |= beyond(path[0], path[1]) || beyond(path[2], path[3]);
                            fixed = false;
                        } else if tag.starts_with("clip(")
                            || tag.starts_with("iclip(")
                            || tag.starts_with("t(")
                        {
                            fixed = false;
                        }
                    }
                    _ => {}
                }
            }
        }
        if unknown_reset {
            add(
                "missing_reset_style",
                t!("El reinicio de estilo ASS usa un estilo no definido.").into(),
            );
        }
        if line.end > line.start && longest > line.end.0.saturating_sub(line.start.0) {
            add(
                "karaoke_overrun",
                t!("El karaoke termina después del diálogo.").into(),
            );
        }
        if outside {
            add("anchor_outside",t!("La posición o un extremo del movimiento queda fuera de la resolución del guion.").into());
        }
        if let Some((x, y)) = position
            && fixed
            && !outside
            && line.start < line.end
        {
            self.0.push((x, y, line.start, idx, line.end));
        }
    }

    pub fn finish(mut self, rows: &mut Vec<Row>) {
        self.0.sort_unstable();
        let mut active: Option<Anchor> = None;
        let mut by_index = std::collections::HashMap::new();
        for item @ (x, y, start, idx, end) in self.0 {
            if let Some((a, b, _, other, until)) = active
                && a == x
                && b == y
                && until > start
            {
                if by_index.is_empty() {
                    by_index.extend(rows.iter().enumerate().map(|(n, r)| (r.index, n)));
                }
                let n = *by_index.entry(idx).or_insert_with(|| {
                    rows.push(Row {
                        index: idx,
                        problems: vec![],
                        proposal: None,
                    });
                    rows.len() - 1
                });
                rows[n].problems.push(Problem {
                    code: "shared_anchor",
                    message: tf!(
                        "Posible colisión con la fila {row}. Ambas usan el mismo anclaje.",
                        row = other + 1
                    ),
                });
                if until >= end {
                    continue;
                }
            }
            active = Some(item);
        }
    }
}
