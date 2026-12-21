//! Choose several subtitle lines by style, actor, effect, text, layer or warnings.
//! The table decides whether the candidates are the filtered view or the whole document.

use crate::subtext::{self, fold};
use crate::t;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectField {
    Style,
    Actor,
    Effect,
    Text,
    Layer,
}

impl SelectField {
    pub const ALL: [Self; 5] = [Self::Style, Self::Actor, Self::Effect, Self::Text, Self::Layer];

    pub fn label(self) -> &'static str {
        match self {
            Self::Style => t!("Estilo"),
            Self::Actor => t!("Actor"),
            Self::Effect => t!("Efecto"),
            Self::Text => t!("Texto o etiqueta"),
            Self::Layer => t!("Capa"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectMode {
    Replace,
    Add,
    Remove,
    Intersect,
}

impl SelectMode {
    pub const ALL: [Self; 4] = [Self::Replace, Self::Add, Self::Remove, Self::Intersect];

    pub fn label(self) -> &'static str {
        match self {
            Self::Replace => t!("Reemplazar selección"),
            Self::Add => t!("Añadir a la selección"),
            Self::Remove => t!("Quitar de la selección"),
            Self::Intersect => t!("Intersecar con la selección"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectSpec {
    pub field: SelectField,
    pub query: String,
    pub exact: bool,
    pub comments_only: bool,
    pub with_warnings: bool,
}

impl Default for SelectSpec {
    fn default() -> Self {
        Self {
            field: SelectField::Style,
            query: String::new(),
            exact: false,
            comments_only: false,
            with_warnings: false,
        }
    }
}

/// One line the criterion can see. `has_warning` is already decided by the caller's checks.
#[derive(Debug, Clone)]
pub struct SelectLine {
    pub id: u64,
    pub style: String,
    pub actor: String,
    pub effect: String,
    pub text: String,
    pub layer: i32,
    pub comment: bool,
    pub has_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectByState {
    pub open: bool,
    pub spec: SelectSpec,
    pub mode: SelectMode,
    /// When set, the caller passes every line. Otherwise it passes the filtered view.
    pub whole_document: bool,
}

impl Default for SelectByState {
    fn default() -> Self {
        Self {
            open: false,
            spec: SelectSpec::default(),
            mode: SelectMode::Replace,
            whole_document: false,
        }
    }
}

/// `None` when the query is empty and no flag is set, or when a layer query is not a number.
/// `Some` is the matching ids (possibly empty).
pub fn matching_ids(lines: &[SelectLine], spec: &SelectSpec) -> Option<BTreeSet<u64>> {
    let query = spec.query.trim();
    if query.is_empty() && !spec.comments_only && !spec.with_warnings {
        return None;
    }
    if spec.field == SelectField::Layer && !query.is_empty() && query.parse::<i32>().is_err() {
        return None;
    }
    Some(
        lines
            .iter()
            .filter(|line| line_matches(line, spec))
            .map(|line| line.id)
            .collect(),
    )
}

pub fn apply_mode(current: &BTreeSet<u64>, hits: &BTreeSet<u64>, mode: SelectMode) -> BTreeSet<u64> {
    match mode {
        SelectMode::Replace => hits.clone(),
        SelectMode::Add => current.union(hits).copied().collect(),
        SelectMode::Remove => current.difference(hits).copied().collect(),
        SelectMode::Intersect => current.intersection(hits).copied().collect(),
    }
}

fn line_matches(line: &SelectLine, spec: &SelectSpec) -> bool {
    if spec.comments_only && !line.comment {
        return false;
    }
    if spec.with_warnings && !line.has_warning {
        return false;
    }
    let query = spec.query.trim();
    if query.is_empty() {
        return true;
    }
    match spec.field {
        SelectField::Style => style_matches(&line.style, query, spec.exact),
        SelectField::Actor => text_matches(&line.actor, query, spec.exact),
        SelectField::Effect => text_matches(&line.effect, query, spec.exact),
        SelectField::Text => {
            if spec.exact {
                fold(&subtext::visible_text(&line.text)) == fold(&subtext::visible_text(query))
            } else {
                subtext::matches_all_words(query, &[&line.text])
            }
        }
        SelectField::Layer => query.parse::<i32>().is_ok_and(|layer| line.layer == layer),
    }
}

fn style_matches(style: &str, query: &str, exact: bool) -> bool {
    let shown = if style.is_empty() { "Default" } else { style };
    if exact {
        fold(shown) == fold(query)
    } else {
        fold(shown).contains(&fold(query))
    }
}

fn text_matches(value: &str, query: &str, exact: bool) -> bool {
    if exact {
        fold(value) == fold(query)
    } else {
        !query.is_empty() && fold(value).contains(&fold(query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: u64, style: &str, actor: &str, text: &str) -> SelectLine {
        SelectLine {
            id,
            style: style.into(),
            actor: actor.into(),
            effect: String::new(),
            text: text.into(),
            layer: 0,
            comment: false,
            has_warning: false,
        }
    }

    #[test]
    fn style_actor_text_and_flags_match_and_modes_combine() {
        let mut sign = line(1, "Sign", "Ana", "cartel");
        sign.layer = 2;
        let mut tagged = line(2, "Default", "Luis", "{\\pos(10,20)}hola");
        tagged.comment = true;
        tagged.has_warning = true;
        let other = line(3, "Default", "Ana", "nada");
        let lines = [sign, tagged, other];

        let hits = matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Style, query: "sign".into(), exact: true, ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![1]);

        let hits = matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Style, query: "def".into(), exact: false, ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![2, 3]);

        let hits = matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Text, query: "\\pos".into(), ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![2]);
        let hits = matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Text, query: "hola".into(), ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![2]);
        assert!(matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Text, query: "pos".into(), ..SelectSpec::default() },
        )
        .unwrap()
        .is_empty());

        let hits = matching_ids(
            &lines,
            &SelectSpec { comments_only: true, with_warnings: true, ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![2]);

        let hits = matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Layer, query: "2".into(), ..SelectSpec::default() },
        )
        .unwrap();
        assert_eq!(hits.iter().copied().collect::<Vec<_>>(), vec![1]);
        assert!(matching_ids(
            &lines,
            &SelectSpec { field: SelectField::Layer, query: "no".into(), ..SelectSpec::default() },
        )
        .is_none());
        assert!(matching_ids(&lines, &SelectSpec::default()).is_none());

        let current = BTreeSet::from([1, 3]);
        let found = BTreeSet::from([2, 3]);
        assert_eq!(apply_mode(&current, &found, SelectMode::Replace), BTreeSet::from([2, 3]));
        assert_eq!(apply_mode(&current, &found, SelectMode::Add), BTreeSet::from([1, 2, 3]));
        assert_eq!(apply_mode(&current, &found, SelectMode::Remove), BTreeSet::from([1]));
        assert_eq!(apply_mode(&current, &found, SelectMode::Intersect), BTreeSet::from([3]));
    }
}
