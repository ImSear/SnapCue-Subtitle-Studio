use regex::{Regex, RegexBuilder};
use snapcue_contracts::{Result, SubtitleLine, error, t, tf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField { Text, Style, Actor, Effect }

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub find: String,
    pub field: SearchField,
    pub match_case: bool,
    pub use_regex: bool,
    pub skip_tags: bool,
    pub exact: bool,
    /// The match must not sit inside a longer word. A boundary is the start or end of the text,
    /// or a character that is not a letter, a digit or `_`. This also treats `\pos` as a word
    /// inside `{\pos(1,2)}`, which `\b` does not.
    pub whole_word: bool,
    /// Letters match with or without accents. A regular expression cannot use this and returns an error.
    pub ignore_accents: bool,
}

pub fn strip_ass_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut depth = 0;
    for ch in input.chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    out.push(ch);
                }
            }
            _ => if depth == 0 { out.push(ch); },
        }
    }
    out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ")
}

fn field_text(line: &SubtitleLine, field: SearchField, skip_tags: bool) -> String {
    let raw = match field { SearchField::Text => line.text.clone(), SearchField::Style => line.style.clone(), SearchField::Actor => line.actor.clone(), SearchField::Effect => line.effect.clone() };
    if skip_tags && field == SearchField::Text { strip_ass_tags(&raw) } else { raw }
}

pub fn find_all(lines: &[SubtitleLine], query: &SearchQuery, only: Option<&[u64]>) -> Result<Vec<u64>> {
    let re = compile(query)?;
    Ok(lines
        .iter()
        .filter(|line| only.map(|ids| ids.contains(&line.id)).unwrap_or(true))
        .filter(|line| text_matches(&re, &field_text(line, query.field, query.skip_tags), query.whole_word))
        .map(|line| line.id)
        .collect())
}

pub fn replace_first(text: &str, query: &SearchQuery, replace_with: &str) -> Result<(String, bool)> {
    replace_text(text, query, replace_with, false)
}

pub fn replace_text(
    text: &str,
    query: &SearchQuery,
    replace_with: &str,
    all: bool,
) -> Result<(String, bool)> {
    let re = compile(query)?;

    replace_compiled(&re, text, query, replace_with, all)
}

/// Share the commit matcher, compiling the regex just once per preview.
pub fn preview_changes(lines: &[SubtitleLine], query: &SearchQuery, replacement: &str, scope: Option<&[u64]>) -> Result<Vec<(usize,String,String)>> {
    let re = compile(query)?;
    let subset = scope.map(|ids| ids.iter().copied().collect::<std::collections::HashSet<_>>());
    let mut changes = Vec::new();
    for (i,line) in lines.iter().enumerate() {
        if subset.as_ref().is_some_and(|ids| !ids.contains(&line.id)) { continue }
        let old = field_text(line, query.field, false);
        let (new, changed) = replace_compiled(&re, &old, query, replacement, true)?;
        if changed && new != old { changes.push((i,old,new)) }
    }
    Ok(changes)
}

fn replace_compiled(re: &Regex, text: &str, query: &SearchQuery, replace_with: &str, all: bool) -> Result<(String,bool)> {
    if !(query.skip_tags && query.field == SearchField::Text) {
        return Ok(apply_replace(&re, text, replace_with, all, query.whole_word));
    }

    // skip_tags: only replaces outside `{...}` blocks, so as not to break ASS tags.
    let mut out = String::with_capacity(text.len());
    let mut plain = String::new();
    let mut depth = 0usize;
    let mut changed = false;
    let flush_plain = |buf: &mut String, out: &mut String, changed: &mut bool| {
        if buf.is_empty() {
            return;
        }
        // One replacement stops after the first plain span that changes. Replace-all visits every span.
        let (replaced, did) = if all || !*changed {
            apply_replace(&re, buf, replace_with, all, query.whole_word)
        } else {
            (buf.clone(), false)
        };
        if did {
            *changed = true;
        }
        out.push_str(&replaced);
        buf.clear();
    };
    for ch in text.chars() {
        match ch {
            '{' => {
                if depth == 0 {
                    flush_plain(&mut plain, &mut out, &mut changed);
                }
                depth += 1;
                out.push(ch);
            }
            '}' if depth > 0 => {
                depth -= 1;
                out.push(ch);
            }
            _ => {
                if depth == 0 {
                    plain.push(ch);
                } else {
                    out.push(ch);
                }
            }
        }
    }
    flush_plain(&mut plain, &mut out, &mut changed);
    Ok((out, changed))
}

/// Lowercase letters that fold together, copied from the filter's accent folding.
const ACCENT_GROUPS: &[&str] = &[
    "aàáâãäåāăą",
    "cçćĉċč",
    "dďđ",
    "eèéêëēĕėęě",
    "gĝğġģ",
    "iìíîïĩīĭįı",
    "lĺļľł",
    "nñńņň",
    "oòóôõöøōŏő",
    "rŕŗř",
    "sśŝşš",
    "tţťŧ",
    "uùúûüũūŭůűų",
    "yýÿŷ",
    "zźżž",
];

fn compile(query: &SearchQuery) -> Result<Regex> {
    if query.find.is_empty() {
        return Err(error(t!("Busqueda vacia")));
    }
    if query.use_regex && query.ignore_accents {
        return Err(error(t!("Regex no puede ignorar acentos")));
    }
    let mut pattern = if query.use_regex {
        query.find.clone()
    } else {
        literal_pattern(&query.find, query.match_case, query.ignore_accents)
    };
    if query.exact {
        pattern = format!("^(?:{pattern})$");
    }
    // Accent classes already contain both cases, so the engine must not fold them again.
    let case_insensitive = !query.match_case && !query.ignore_accents;
    RegexBuilder::new(&pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|err| error(tf!("La expresión regular no es válida: {e}", e = err)))
}

fn literal_pattern(find: &str, match_case: bool, ignore_accents: bool) -> String {
    if !ignore_accents {
        return regex::escape(find);
    }
    let mut out = String::new();
    for ch in find.chars() {
        match accent_class(ch, match_case) {
            Some(class) => out.push_str(&class),
            None => out.push_str(&regex::escape(&ch.to_string())),
        }
    }
    out
}

fn group_of(ch: char) -> Option<&'static str> {
    let lower: Vec<char> = ch.to_lowercase().collect();
    if lower.len() != 1 {
        return None;
    }
    ACCENT_GROUPS
        .iter()
        .copied()
        .find(|group| group.chars().any(|item| item == lower[0]))
}

fn accent_class(ch: char, match_case: bool) -> Option<String> {
    if !ch.is_alphabetic() {
        return None;
    }
    let lower: Vec<char> = ch.to_lowercase().collect();
    if lower.len() != 1 {
        return None;
    }
    let mut bases: Vec<char> = Vec::new();
    if let Some(group) = group_of(ch) {
        bases.extend(group.chars());
    } else {
        bases.push(lower[0]);
    }
    let mut class = String::from("[");
    let want_upper = match_case && ch.is_uppercase();
    for base in bases {
        if match_case {
            if want_upper {
                push_single_upper(&mut class, base);
            } else {
                push_class_char(&mut class, base);
            }
        } else {
            push_class_char(&mut class, base);
            push_single_upper(&mut class, base);
        }
    }
    class.push(']');
    Some(class)
}

fn push_single_upper(class: &mut String, ch: char) {
    let upper: Vec<char> = ch.to_uppercase().collect();
    if upper.len() == 1 && upper[0] != ch {
        push_class_char(class, upper[0]);
    }
}

fn push_class_char(class: &mut String, ch: char) {
    if matches!(ch, '\\' | ']' | '^' | '-') {
        class.push('\\');
    }
    class.push(ch);
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn match_is_whole(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back().map(|ch| !is_word_char(ch)).unwrap_or(true);
    let after = text[end..].chars().next().map(|ch| !is_word_char(ch)).unwrap_or(true);
    before && after
}

fn text_matches(re: &Regex, text: &str, whole: bool) -> bool {
    if !whole {
        return re.is_match(text);
    }
    re.find_iter(text).any(|found| match_is_whole(text, found.start(), found.end()))
}

fn apply_replace(re: &Regex, text: &str, replace_with: &str, all: bool, whole: bool) -> (String, bool) {
    if !whole {
        if all {
            if !re.is_match(text) {
                return (text.to_string(), false);
            }
            return (re.replace_all(text, replace_with).into_owned(), true);
        }
        if re.find(text).is_none() {
            return (text.to_string(), false);
        }
        return (re.replacen(text, 1, replace_with).into_owned(), true);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut changed = false;
    for caps in re.captures_iter(text) {
        let Some(found) = caps.get(0) else { continue };
        if !match_is_whole(text, found.start(), found.end()) {
            continue;
        }
        out.push_str(&text[last..found.start()]);
        caps.expand(replace_with, &mut out);
        last = found.end();
        changed = true;
        if !all {
            break;
        }
    }
    if !changed {
        return (text.to_string(), false);
    }
    out.push_str(&text[last..]);
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EditorSession;
    use snapcue_contracts::{Document, SubtitleLine};
    use std::collections::BTreeSet;

    fn query(find: &str) -> SearchQuery {
        SearchQuery {
            find: find.into(),
            field: SearchField::Text,
            match_case: false,
            use_regex: false,
            skip_tags: true,
            exact: false,
            whole_word: false,
            ignore_accents: false,
        }
    }

    fn line(id: u64, text: &str) -> SubtitleLine {
        SubtitleLine { id, text: text.into(), ..SubtitleLine::default() }
    }

    #[test]
    fn whole_word_skips_a_longer_word_and_still_matches_a_tag() {
        let mut q = query("gato");
        q.whole_word = true;
        q.skip_tags = false;
        let lines = vec![line(1, "un gato"), line(2, "gatito"), line(3, "gato.")];
        assert_eq!(find_all(&lines, &q, None).unwrap(), vec![1, 3]);

        let mut tag = query(r"\pos");
        tag.whole_word = true;
        tag.skip_tags = false;
        let tagged = vec![line(1, r"{\pos(1,2)}hola"), line(2, r"{\posx(1,2)}hola")];
        assert_eq!(find_all(&tagged, &tag, None).unwrap(), vec![1]);
        tag.skip_tags = true;
        assert!(find_all(&tagged, &tag, None).unwrap().is_empty(), "visible text hides \\pos");
    }

    #[test]
    fn ignore_accents_matches_folded_letters_until_a_regex_asks_for_it() {
        let mut q = query("gato");
        let lines = vec![line(1, "un gatón"), line(2, "un perro")];
        assert!(find_all(&lines, &q, None).unwrap().is_empty(), "accents stay significant");
        q.ignore_accents = true;
        assert_eq!(find_all(&lines, &q, None).unwrap(), vec![1]);
        q.match_case = true;
        q.find = "Gato".into();
        let capital = vec![line(1, "un Gatón")];
        assert_eq!(find_all(&capital, &q, None).unwrap(), vec![1]);
        q.find = "gato".into();
        assert!(find_all(&capital, &q, None).unwrap().is_empty(), "case still matters");
        q.use_regex = true;
        let err = find_all(&lines, &q, None).unwrap_err().to_string();
        assert_eq!(err, "Regex no puede ignorar acentos");
    }

    #[test]
    fn an_invalid_regex_is_reported_in_spanish() {
        let mut q = query("(");
        q.use_regex = true;
        let err = find_all(&[line(1, "hola")], &q, None).unwrap_err().to_string();
        assert!(err.contains("no es válida"), "{err}");
    }

    #[test]
    fn replace_all_in_a_scope_is_one_undo_and_keeps_order() {
        let mut session = EditorSession::new(Document::default());
        let ids = session.insert_lines(vec![
            line(0, r"{\i1}Hola{\i0} gato"),
            line(0, "gatito"),
            line(0, "otro gato"),
        ]);
        let before = session.undo_len();
        let mut q = query("gato");
        q.whole_word = true;
        q.skip_tags = true;
        let only: BTreeSet<u64> = [ids[0], ids[2]].into_iter().collect();
        let count = session.replace_in_lines(&q, "perro", Some(&only), true).unwrap();
        assert_eq!(count, 2);
        assert_eq!(session.undo_len(), before + 1);
        assert_eq!(session.document().lines[0].text, r"{\i1}Hola{\i0} perro");
        assert_eq!(session.document().lines[1].text, "gatito");
        assert_eq!(session.document().lines[2].text, "otro perro");
        assert_eq!(
            session.document().lines.iter().map(|line| line.id).collect::<Vec<_>>(),
            ids
        );
        assert!(session.undo());
        assert_eq!(session.document().lines[0].text, r"{\i1}Hola{\i0} gato");

        let one = BTreeSet::from([ids[2]]);
        assert_eq!(session.replace_in_lines(&q, "perro", Some(&one), false).unwrap(), 1);
        assert_eq!(session.document().lines[0].text, r"{\i1}Hola{\i0} gato");
        assert_eq!(session.document().lines[2].text, "otro perro");
        assert_eq!(session.undo_len(), before + 1);
    }

    #[test]
    fn regex_groups_still_expand_and_raw_tags_can_be_replaced() {
        let mut q = query(r"(\w+)");
        q.use_regex = true;
        q.skip_tags = false;
        let (text, changed) = replace_text("hola", &q, "[$1]", true).unwrap();
        assert!(changed);
        assert_eq!(text, "[hola]");

        let mut tag = query(r"\pos");
        tag.skip_tags = false;
        let (text, changed) = replace_text(r"{\pos(1,2)}", &tag, r"\move", false).unwrap();
        assert!(changed);
        assert_eq!(text, r"{\move(1,2)}");
    }
}