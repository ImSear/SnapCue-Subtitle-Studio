use super::selection::GridSelection;
use super::split::split_ass_text;
use crate::LineSort;
use snapcue_contracts::{Document, Result, SubtitleLine, Time, error, t, tf};
use std::collections::BTreeSet;

/// Text, style, actor and effect written by paste-over. Times and the other fields stay.
#[derive(Debug, Clone)]
pub struct PastedContent {
    pub text: String,
    pub style: String,
    pub actor: String,
    pub effect: String,
}

#[derive(Debug, Clone)]
pub struct EditCommand {
    pub description: String,
    pub before: Document,
    pub after: Document,
    pub commit: u64,
    /// Selection to restore on undo, when the edit recorded one (cut and paste).
    pub sel_before: Option<GridSelection>,
    /// Selection to restore on redo.
    pub sel_after: Option<GridSelection>,
    /// Line whose text is being typed into: more typing on it rewrites this step instead of adding another one.
    pub typing: Option<u64>,
}

/// A history step owns only the state on the other side of the edit. Swapping it with the
/// current state works in both directions and never duplicates a document on undo or redo.
#[derive(Debug)]
enum Change {
    Document(Box<Document>),
    // The index is stable: any intervening structural edit is undone before reaching this step.
    Text { index: usize, text: String, revision: u64 },
}

#[derive(Debug)]
struct HistoryEntry {
    description: String,
    change: Change,
    commit: u64,
    sel_before: Option<GridSelection>,
    sel_after: Option<GridSelection>,
    typing: Option<u64>,
}

impl HistoryEntry {
    fn swap(&mut self, doc: &mut Document) {
        self.typing = None;
        match &mut self.change {
            Change::Document(other) => std::mem::swap(doc, other),
            Change::Text { index, text, revision } => {
                std::mem::swap(&mut doc.lines[*index].text, text);
                std::mem::swap(&mut doc.revision, revision);
            }
        }
    }
}

#[derive(Debug)]
pub struct EditorSession {
    doc: Document,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    next_id: u64,
    saved_commit: Option<u64>,
    next_commit: u64,
    current_commit: u64,
}

impl Default for EditorSession {
    fn default() -> Self {
        Self::new(Document::default())
    }
}

impl EditorSession {
    pub fn new(doc: Document) -> Self {
        let next = doc.lines.iter().map(|l| l.id + 1).max().unwrap_or(1);
        let next_commit = doc.revision.wrapping_add(1).max(1);
        Self {
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: next,
            saved_commit: None,
            next_commit,
            current_commit: 0,
        }
    }
    pub fn document(&self) -> &Document {
        &self.doc
    }
    pub fn is_modified(&self) -> bool {
        Some(self.current_commit) != self.saved_commit
    }
    pub fn mark_saved(&mut self) {
        self.end_typing();
        self.saved_commit = Some(self.current_commit);
    }
    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }
    pub fn undo_len(&self) -> usize { self.undo.len() }
    pub fn redo_len(&self) -> usize { self.redo.len() }
    pub fn undo_description(&self) -> Option<&str> { self.undo.last().map(|c| c.description.as_str()) }
    pub fn redo_description(&self) -> Option<&str> { self.redo.last().map(|c| c.description.as_str()) }

    /// Attaches the selection from before and after the last undo step (cut, paste).
    pub fn tag_last_undo_selection(&mut self, before: GridSelection, after: GridSelection) {
        if let Some(cmd) = self.undo.last_mut() {
            cmd.sel_before = Some(before);
            cmd.sel_after = Some(after);
        }
    }

    /// Selection stored on the step that `undo` just moved to the redo stack.
    pub fn undone_selection(&self) -> Option<GridSelection> {
        self.redo.last().and_then(|cmd| cmd.sel_before.clone())
    }

    /// Selection stored on the step that `redo` just moved back to the undo stack.
    pub fn redone_selection(&self) -> Option<GridSelection> {
        self.undo.last().and_then(|cmd| cmd.sel_after.clone())
    }

    /// The document just left by undo or redo, for reconciling selections. A text-only
    /// change cannot add, remove or reorder lines and needs no reconciliation.
    pub fn previous_layout(&self, redo: bool) -> Option<&Document> {
        let entry = if redo { self.undo.last() } else { self.redo.last() }?;
        match &entry.change {
            Change::Document(doc) => Some(doc),
            Change::Text { .. } => None,
        }
    }

    fn advance_revision(&mut self) {
        self.current_commit = self.next_commit;
        self.doc.revision = self.current_commit;
        self.next_commit = self.next_commit.wrapping_add(1).max(1);
    }

    fn record(&mut self, description: impl Into<String>, change: Change) {
        self.advance_revision();
        self.undo.push(HistoryEntry {
            description: description.into(),
            change,
            commit: self.current_commit,
            sel_before: None,
            sel_after: None,
            typing: None,
        });
        self.redo.clear();
    }

    fn commit(&mut self, description: impl Into<String>, next: Document) {
        let previous = std::mem::replace(&mut self.doc, next);
        self.record(description, Change::Document(Box::new(previous)));
    }

    pub fn undo(&mut self) -> bool {
        if let Some(mut cmd) = self.undo.pop() {
            cmd.swap(&mut self.doc);
            self.redo.push(cmd);
            self.current_commit = self.undo.last().map(|c| c.commit).unwrap_or(0);
            self.end_typing();
            true
        } else {
            false
        }
    }
    pub fn redo(&mut self) -> bool {
        if let Some(mut cmd) = self.redo.pop() {
            cmd.swap(&mut self.doc);
            self.current_commit = cmd.commit;
            self.undo.push(cmd);
            true
        } else {
            false
        }
    }
    fn alloc_id(&mut self) -> u64 { let id = self.next_id; self.next_id += 1; id }

    pub fn insert_line(&mut self, mut line: SubtitleLine, index: Option<usize>) -> u64 {
        line.id = self.alloc_id();
        let mut next = self.doc.clone();
        let pos = index.unwrap_or(next.lines.len()).min(next.lines.len());
        next.lines.insert(pos, line.clone());
        self.commit(tf!("Insertar linea {id}", id = line.id), next);
        line.id
    }

    /// Inserts several lines at once, in **a single** undo operation
    /// (used by voice transcription and other batches). Returns the ids.
    pub fn insert_lines(&mut self, lines: Vec<SubtitleLine>) -> Vec<u64> {
        if lines.is_empty() {
            return Vec::new();
        }
        let mut next = self.doc.clone();
        let mut ids = Vec::with_capacity(lines.len());
        for mut line in lines {
            line.id = self.alloc_id();
            ids.push(line.id);
            next.lines.push(line);
        }
        self.commit(tf!("Insertar {count} lineas", count = ids.len()), next);
        ids
    }

    /// Inserts several lines at `index` in a single undo step. Returns the new ids, in order.
    pub fn insert_lines_at(&mut self, lines: Vec<SubtitleLine>, index: usize) -> Vec<u64> {
        if lines.is_empty() {
            return Vec::new();
        }
        let mut next = self.doc.clone();
        let mut ids = Vec::with_capacity(lines.len());
        let mut position = index.min(next.lines.len());
        for mut line in lines {
            line.id = self.alloc_id();
            ids.push(line.id);
            next.lines.insert(position, line);
            position += 1;
        }
        self.commit(tf!("Pegar {count} línea(s)", count = ids.len()), next);
        ids
    }

    /// Replaces text, style, actor and effect of the given lines in one undo step.
    /// Returns how many of the ids existed. No history entry when nothing changed.
    pub fn paste_over_lines(&mut self, edits: &[(u64, PastedContent)]) -> usize {
        let mut next = self.doc.clone();
        let mut applied = 0usize;
        let mut changed = false;
        for (id, content) in edits {
            let Some(line) = next.lines.iter_mut().find(|line| line.id == *id) else {
                continue;
            };
            applied += 1;
            if line.text != content.text
                || line.style != content.style
                || line.actor != content.actor
                || line.effect != content.effect
            {
                line.text = content.text.clone();
                line.style = content.style.clone();
                line.actor = content.actor.clone();
                line.effect = content.effect.clone();
                changed = true;
            }
        }
        if changed {
            self.commit(tf!("Pegar reemplazando {count} línea(s)", count = applied), next);
        }
        applied
    }
    /// Replaces the whole document in **a single** undo operation
    /// (the undo point of an Automation 4 macro). Returns `false`
    /// without touching the history if the lines are identical.
    pub fn replace_document(&mut self, next: Document, description: impl Into<String>) -> bool {
        if next.lines == self.doc.lines {
            return false;
        }
        // Scripts carry their own identifiers: they are kept, and the
        // counter goes up so they are not handed out again.
        if let Some(max) = next.lines.iter().map(|line| line.id).max() {
            self.next_id = self.next_id.max(max + 1);
        }
        self.commit(description, next);
        true
    }

    pub fn remove_lines(&mut self, ids: &BTreeSet<u64>) -> usize {
        let mut next = self.doc.clone();
        let before = next.lines.len();
        next.lines.retain(|l| !ids.contains(&l.id));
        let removed = before - next.lines.len();
        if removed > 0 { self.commit(tf!("Eliminar {removed} lineas", removed = removed), next); }
        removed
    }
    pub fn update_text(&mut self, id: u64, text: String) -> Result<()> {
        let index = self.doc.lines.iter().position(|l| l.id == id).ok_or_else(|| error(t!("Linea no encontrada")))?;
        let previous = std::mem::replace(&mut self.doc.lines[index].text, text);
        let change = Change::Text { index, text: previous, revision: self.doc.revision };
        self.record(tf!("Editar texto {id}", id = id), change);
        Ok(())
    }
    /// `true` if there is anything to undo or redo.
    pub fn has_history(&self) -> bool {
        !self.undo.is_empty() || !self.redo.is_empty()
    }

    /// Changes the document in place without an undo step and without making it «modified»: for what the application
    /// itself decides when it loads something (fitting an SRT to the video). Refused (`false`) once there is history,
    /// because older steps would bring the previous state back. The revision changes, so caches notice it.
    pub fn amend_without_history(&mut self, change: impl FnOnce(&mut Document) -> bool) -> bool {
        if self.has_history() {
            return false;
        }
        let changed = change(&mut self.doc);
        if changed {
            self.doc.revision = self.next_commit;
            self.next_commit = self.next_commit.wrapping_add(1).max(1);
        }
        changed
    }

    /// Text typed into a line, saved in the document with every change. Consecutive calls for the same line are ONE
    /// undo step (`end_typing`, or any other edit, closes it): nothing typed is ever pending, and Ctrl+Z still undoes a
    /// whole stretch of typing at once.
    pub fn update_text_typing(&mut self, id: u64, text: String) -> Result<()> {
        let continuing = self.undo.last().and_then(|cmd| match cmd.change {
            Change::Text { index, .. } if cmd.typing == Some(id) && cmd.commit == self.current_commit => Some(index),
            _ => None,
        });
        let Some(index) = continuing else {
            self.update_text(id, text)?;
            if let Some(last) = self.undo.last_mut() {
                last.typing = Some(id);
            }
            return Ok(());
        };
        self.doc.lines[index].text = text;
        self.advance_revision();
        if let Some(last) = self.undo.last_mut() {
            last.commit = self.current_commit;
            last.sel_after = None;
        }
        Ok(())
    }
    /// Closes the typing step: the next typing starts a new undo step.
    pub fn end_typing(&mut self) {
        if let Some(last) = self.undo.last_mut() {
            // Local undo may already have restored the original text while the box was
            // focused. Do not leave a no-op undo step or a spurious unsaved-changes flag.
            if last.typing.take().is_some()
                && let Change::Text { index, text, revision } = &last.change
                && self.doc.lines[*index].text == *text
            {
                self.doc.revision = *revision;
                self.undo.pop();
                self.current_commit = self.undo.last().map_or(0, |entry| entry.commit);
            }
        }
    }
    /// Changes the text of several lines in a single undo operation.
    pub fn update_texts(&mut self, edits: &[(u64, String)]) -> Result<()> {
        if edits.is_empty() {
            return Ok(());
        }
        let mut next = self.doc.clone();
        for (id, text) in edits {
            let line = next.lines.iter_mut().find(|l| l.id == *id).ok_or_else(|| error(t!("Linea no encontrada")))?;
            line.text = text.clone();
        }
        self.commit(tf!("Editar texto de {count} líneas", count = edits.len()), next);
        Ok(())
    }
    pub fn update_times(&mut self, id: u64, start: Time, end: Time) -> Result<()> {
        if end.0 < start.0 { return Err(error(t!("Fin anterior al inicio"))); }
        let mut next = self.doc.clone();
        let line = next.lines.iter_mut().find(|l| l.id == id).ok_or_else(|| error(t!("Linea no encontrada")))?;
        line.start = start; line.end = end;
        self.commit(tf!("Ajustar tiempos {id}", id = id), next);
        Ok(())
    }
    pub fn update_meta(&mut self, id: u64, style: Option<String>, actor: Option<String>, effect: Option<String>, layer: Option<i32>, comment: Option<bool>) -> Result<()> {
        let mut next = self.doc.clone();
        let line = next.lines.iter_mut().find(|l| l.id == id).ok_or_else(|| error(t!("Linea no encontrada")))?;
        if let Some(v) = style { line.style = v; }
        if let Some(v) = actor { line.actor = v; }
        if let Some(v) = effect { line.effect = v; }
        if let Some(v) = layer { line.layer = v; }
        if let Some(v) = comment { line.comment = v; }
        self.commit(tf!("Editar metadatos {id}", id = id), next);
        Ok(())
    }

    /// Same fields on every id, in one undo step. Lines that already match are left as they are.
    /// Returns how many lines changed. A single id keeps the one-line history entry.
    pub fn update_meta_many(
        &mut self,
        ids: &[u64],
        style: Option<String>,
        actor: Option<String>,
        effect: Option<String>,
        layer: Option<i32>,
        comment: Option<bool>,
    ) -> Result<usize> {
        if ids.len() == 1 {
            self.update_meta(ids[0], style, actor, effect, layer, comment)?;
            return Ok(1);
        }
        let mut next = self.doc.clone();
        let mut changed = 0usize;
        for id in ids {
            let Some(line) = next.lines.iter_mut().find(|line| line.id == *id) else {
                continue;
            };
            let mut this = false;
            if let Some(value) = &style {
                if line.style != *value {
                    line.style = value.clone();
                    this = true;
                }
            }
            if let Some(value) = &actor {
                if line.actor != *value {
                    line.actor = value.clone();
                    this = true;
                }
            }
            if let Some(value) = &effect {
                if line.effect != *value {
                    line.effect = value.clone();
                    this = true;
                }
            }
            if let Some(value) = layer {
                if line.layer != value {
                    line.layer = value;
                    this = true;
                }
            }
            if let Some(value) = comment {
                if line.comment != value {
                    line.comment = value;
                    this = true;
                }
            }
            if this {
                changed += 1;
            }
        }
        if changed > 0 {
            self.commit(tf!("Editar metadatos de {count} líneas", count = ids.len()), next);
        }
        Ok(changed)
    }
    /// Sorts the lines by the given column (stable) as a single undo
    /// operation. The tie-break is always start, end and identifier.
    pub fn sort_lines_by(&mut self, key: LineSort, descending: bool) {
        let mut next = self.doc.clone();
        next.lines.sort_by(|a, b| crate::compare_lines(a, b, key, descending));
        self.commit(tf!("Ordenar por {key}", key = snapcue_contracts::i18n::tr(key.label())), next);
    }

    /// Reorders the lines according to the list of identifiers (those not listed
    /// keep their relative position at the end) in a single undo operation.
    pub fn reorder_lines(&mut self, ids: &[u64]) {
        let mut next = self.doc.clone();
        let position = |id: u64| ids.iter().position(|x| *x == id).unwrap_or(usize::MAX);
        next.lines.sort_by_key(|l| position(l.id));
        self.commit(t!("Aplicar el orden de la vista"), next);
    }

    /// Changes the margins of a line (text stored as is: `0` = the style's).
    pub fn update_margins(&mut self, id: u64, left: &str, right: &str, vertical: &str) -> Result<()> {
        let mut next = self.doc.clone();
        let line = next.lines.iter_mut().find(|l| l.id == id).ok_or_else(|| error(t!("Linea no encontrada")))?;
        line.margin_l = left.to_owned();
        line.margin_r = right.to_owned();
        line.margin_v = vertical.to_owned();
        self.commit(tf!("Editar márgenes {id}", id = id), next);
        Ok(())
    }

    pub fn sort_by_start(&mut self) {
        let mut next = self.doc.clone();
        next.lines.sort_by_key(|l| (l.start.0, l.end.0, l.id));
        self.commit(t!("Ordenar por inicio"), next);
    }

    /// Moves the given lines `delta` positions (negative = up) in a single
    /// undo operation. Returns how many were moved.
    pub fn move_lines(&mut self, ids: &BTreeSet<u64>, delta: i32) -> usize {
        if ids.is_empty() || delta == 0 {
            return 0;
        }
        let mut next = self.doc.clone();
        let mut moved = 0usize;
        if delta < 0 {
            for index in 1..next.lines.len() {
                if ids.contains(&next.lines[index].id) && !ids.contains(&next.lines[index - 1].id) {
                    next.lines.swap(index - 1, index);
                    moved += 1;
                }
            }
        } else {
            for index in (0..next.lines.len().saturating_sub(1)).rev() {
                if ids.contains(&next.lines[index].id) && !ids.contains(&next.lines[index + 1].id) {
                    next.lines.swap(index, index + 1);
                    moved += 1;
                }
            }
        }
        if moved > 0 {
            self.commit(tf!("Mover {moved} linea(s)", moved = moved), next);
        }
        moved
    }

    /// Shifts the start and/or end of the given lines (`None` = all) in a single
    /// undo operation. Returns how many lines changed.
    pub fn shift_times(
        &mut self,
        ids: Option<&BTreeSet<u64>>,
        delta: Time,
        shift_start: bool,
        shift_end: bool,
    ) -> usize {
        if delta.0 == 0 || (!shift_start && !shift_end) {
            return 0;
        }
        let mut next = self.doc.clone();
        let mut changed = 0usize;
        for line in &mut next.lines {
            if let Some(filter) = ids {
                if !filter.contains(&line.id) {
                    continue;
                }
            }
            let new_start = if shift_start {
                Time((line.start.0 + delta.0).max(0))
            } else {
                line.start
            };
            let new_end = if shift_end {
                Time((line.end.0 + delta.0).max(new_start.0))
            } else {
                Time(line.end.0.max(new_start.0))
            };
            if new_start != line.start || new_end != line.end {
                line.start = new_start;
                line.end = new_end;
                changed += 1;
            }
        }
        if changed > 0 {
            self.commit(tf!("Desplazar tiempos ({changed} líneas)", changed = changed), next);
        }
        changed
    }

    /// Applies several time changes `(id, start, end)` in **a single** undo
    /// operation. Returns how many lines changed.
    pub fn set_times_many(&mut self, changes: &[(u64, Time, Time)]) -> usize {
        let mut next = self.doc.clone();
        let mut changed = 0usize;
        for (id, start, end) in changes {
            if let Some(line) = next.lines.iter_mut().find(|l| l.id == *id) {
                if line.start != *start || line.end != *end {
                    line.start = *start;
                    line.end = Time(end.0.max(start.0));
                    changed += 1;
                }
            }
        }
        if changed > 0 {
            self.commit(tf!("Desplazar tiempos ({changed} líneas)", changed = changed), next);
        }
        changed
    }

    /// Duplicates the selected lines right after each original
    /// in a single undo operation. Returns the new IDs.
    pub fn duplicate_lines(&mut self, ids: &BTreeSet<u64>) -> Vec<u64> {
        if ids.is_empty() {
            return Vec::new();
        }
        let mut next = self.doc.clone();
        let mut new_ids = Vec::new();
        let mut out = Vec::with_capacity(next.lines.len() + ids.len());
        for line in next.lines.drain(..) {
            let duplicate = ids.contains(&line.id);
            let mut copy = line.clone();
            out.push(line);
            if duplicate {
                copy.id = self.alloc_id();
                new_ids.push(copy.id);
                out.push(copy);
            }
        }
        next.lines = out;
        if !new_ids.is_empty() {
            self.commit(tf!("Duplicar {count} línea(s)", count = new_ids.len()), next);
        }
        new_ids
    }

    /// Joins 2 or more selected lines in document order (minimum start,
    /// maximum end, texts joined with `separator`) in a single undo step.
    pub fn join_lines(&mut self, ids: &BTreeSet<u64>, separator: &str) -> Option<u64> {
        let selected: Vec<SubtitleLine> = self
            .doc
            .lines
            .iter()
            .filter(|l| ids.contains(&l.id))
            .cloned()
            .collect();
        if selected.len() < 2 {
            return None;
        }
        let keep_id = selected[0].id;
        let min_start = selected.iter().map(|l| l.start).min().unwrap();
        let max_end = selected.iter().map(|l| l.end).max().unwrap();
        let joined_text = selected
            .iter()
            .map(|l| l.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(separator);

        let mut next = self.doc.clone();
        for line in &mut next.lines {
            if line.id == keep_id {
                line.start = min_start;
                line.end = max_end;
                line.text = joined_text;
                break;
            }
        }
        next.lines.retain(|l| l.id == keep_id || !ids.contains(&l.id));
        self.commit(tf!("Unir {count} líneas en {keep_id}", count = selected.len(), keep_id = keep_id), next);
        Some(keep_id)
    }

    /// Splits line `id` into two consecutive lines at `split_at` (or at the
    /// midpoint if `split_at` is outside `(start, end)`). If the text
    /// contains `\N`, it splits at the line break; otherwise at the middle
    /// word. All in a single undo step.
    pub fn split_line(&mut self, id: u64, split_at: Option<Time>) -> Option<(u64, u64)> {
        let pos = self.doc.lines.iter().position(|l| l.id == id)?;
        let orig = self.doc.lines[pos].clone();
        if orig.end.0 <= orig.start.0 + 20_000 {
            return None;
        }
        let mid = match split_at {
            Some(t) if t.0 > orig.start.0 && t.0 < orig.end.0 => t,
            _ => Time((orig.start.0 + orig.end.0) / 2),
        };
        let (first_text, second_text) = if let Some((a, b)) = orig.text.split_once("\\N") {
            (a.trim().to_owned(), b.trim().to_owned())
        } else {
            let words: Vec<&str> = orig.text.split_whitespace().collect();
            if words.len() >= 2 {
                let half = words.len() / 2;
                (words[..half].join(" "), words[half..].join(" "))
            } else {
                (orig.text.clone(), orig.text.clone())
            }
        };
        let second_id = self.alloc_id();
        let mut next = self.doc.clone();
        next.lines[pos].end = mid;
        next.lines[pos].text = first_text;
        let mut second = orig;
        second.id = second_id;
        second.start = mid;
        second.text = second_text;
        next.lines.insert(pos + 1, second);
        self.commit(tf!("Dividir línea {id}", id = id), next);
        Some((id, second_id))
    }

    /// Splits line `id` at `at` (it must fall strictly inside) and
    /// divides the text with [`split_ass_text`]. A single undo step.
    /// Keeps style, actor, layer, margins and effect. The 20 ms margin
    /// from the edge is decided by the caller.
    pub fn split_line_at(&mut self, id: u64, at: Time, cursor: Option<usize>) -> Option<(u64, u64)> {
        let pos = self.doc.lines.iter().position(|l| l.id == id)?;
        let orig = self.doc.lines[pos].clone();
        if at.0 <= orig.start.0 || at.0 >= orig.end.0 {
            return None;
        }
        let duration = orig.end.0 - orig.start.0;
        let fraction = (at.0 - orig.start.0) as f64 / duration as f64;
        let (first_text, second_text) = split_ass_text(&orig.text, cursor, fraction);
        let second_id = self.alloc_id();
        let mut next = self.doc.clone();
        next.lines[pos].end = at;
        next.lines[pos].text = first_text;
        let mut second = orig;
        second.id = second_id;
        second.start = at;
        second.text = second_text;
        next.lines.insert(pos + 1, second);
        self.commit(tf!("Dividir línea {id}", id = id), next);
        Some((id, second_id))
    }

    /// Searches and replaces in the given field (`only = None` applies to all
    /// of the document) in a single undo operation.
    pub fn replace_in_lines(
        &mut self,
        query: &crate::SearchQuery,
        replace_with: &str,
        only: Option<&BTreeSet<u64>>,
        replace_all: bool,
    ) -> Result<usize> {
        let mut next = self.doc.clone();
        let mut count = 0usize;
        for line in &mut next.lines {
            if let Some(filter) = only {
                if !filter.contains(&line.id) {
                    continue;
                }
            }
            let current = match query.field {
                crate::SearchField::Text => &line.text,
                crate::SearchField::Style => &line.style,
                crate::SearchField::Actor => &line.actor,
                crate::SearchField::Effect => &line.effect,
            };
            let (replaced, changed) =
                crate::replace_text(current, query, replace_with, replace_all)?;
            if changed {
                match query.field {
                    crate::SearchField::Text => line.text = replaced,
                    crate::SearchField::Style => line.style = replaced,
                    crate::SearchField::Actor => line.actor = replaced,
                    crate::SearchField::Effect => line.effect = replaced,
                }
                count += 1;
                if !replace_all {
                    break;
                }
            }
        }
        if count > 0 {
            self.commit(tf!("Reemplazar en {count} línea(s)", count = count), next);
        }
        Ok(count)
    }

    /// Applies `f` to a copy of the document and, if anything changes (lines or sections), commits it as
    /// **a single undo step**. Line identifiers returned by `f` are kept.
    /// Returns `false` without touching the history if nothing changed.
    pub fn transform(&mut self, description: impl Into<String>, f: impl FnOnce(&mut Document)) -> bool {
        let mut next = self.doc.clone();
        f(&mut next);
        if next.lines == self.doc.lines && next.sections == self.doc.sections {
            return false;
        }
        if let Some(max) = next.lines.iter().map(|line| line.id).max() {
            self.next_id = self.next_id.max(max + 1);
        }
        self.commit(description, next);
        true
    }

    /// Inserts or updates a `Style:` line in `[V4+ Styles]` as an undoable
    /// operation.
    pub fn upsert_style_entry(&mut self, style_line: String) -> Result<()> {
        let mut next = self.doc.clone();
        crate::upsert_style(&mut next.sections, style_line)?;
        self.commit(t!("Actualizar estilo ASS"), next);
        Ok(())
    }

    /// Removes a style from `[V4+ Styles]` as an undoable operation.
    pub fn remove_style_entry(&mut self, name: &str) -> Result<()> {
        let mut next = self.doc.clone();
        crate::remove_style(&mut next.sections, name)?;
        self.commit(t!("Eliminar estilo ASS"), next);
        Ok(())
    }

    /// Reads `PlayResX` and `PlayResY` from `[Script Info]` (384×288 by default).
    pub fn script_resolution(&self) -> (u32, u32) {
        read_script_resolution(&self.doc)
    }

    /// Resamples the script resolution (`PlayResX`×`PlayResY`), scaling
    /// sizes and margins of `[V4+ Styles]` and line margins in a single undo
    /// step.
    pub fn resample_resolution(&mut self, target_x: u32, target_y: u32) -> Result<()> {
        if target_x == 0 || target_y == 0 {
            return Err(error(t!("La resolución de destino debe ser mayor que cero")));
        }
        let (src_x, src_y) = read_script_resolution(&self.doc);
        let sx = target_x as f64 / src_x.max(1) as f64;
        let sy = target_y as f64 / src_y.max(1) as f64;
        let mut next = self.doc.clone();
        set_script_resolution(&mut next, target_x, target_y);
        for section in &mut next.sections {
            if !section.name.eq_ignore_ascii_case("V4+ Styles")
                && !section.name.eq_ignore_ascii_case("V4 Styles")
            {
                continue;
            }
            for line in &mut section.lines {
                if let Some(rest) = line.strip_prefix("Style:") {
                    let mut cols: Vec<String> =
                        rest.split(',').map(|c| c.trim().to_owned()).collect();
                    if cols.len() >= 22 {
                        // Fontsize (2), Outline (16), Shadow (17), MarginV (21) scale with sy;
                        // MarginL (19), MarginR (20) scale with sx.
                        if let Ok(fs) = cols[2].parse::<f64>() {
                            cols[2] = format!("{}", (fs * sy).round().max(1.0) as i64);
                        }
                        if let Ok(ol) = cols[16].parse::<f64>() {
                            cols[16] = format!("{:.1}", (ol * sy).max(0.0));
                        }
                        if let Ok(sh) = cols[17].parse::<f64>() {
                            cols[17] = format!("{:.1}", (sh * sy).max(0.0));
                        }
                        if let Ok(ml) = cols[19].parse::<f64>() {
                            cols[19] = format!("{}", (ml * sx).round().max(0.0) as i64);
                        }
                        if let Ok(mr) = cols[20].parse::<f64>() {
                            cols[20] = format!("{}", (mr * sx).round().max(0.0) as i64);
                        }
                        if let Ok(mv) = cols[21].parse::<f64>() {
                            cols[21] = format!("{}", (mv * sy).round().max(0.0) as i64);
                        }
                        *line = format!("Style: {}", cols.join(","));
                    }
                }
            }
        }
        for line in &mut next.lines {
            if let Ok(ml) = line.margin_l.parse::<f64>() && ml > 0.0 {
                line.margin_l = format!("{}", (ml * sx).round() as i64);
            }
            if let Ok(mr) = line.margin_r.parse::<f64>() && mr > 0.0 {
                line.margin_r = format!("{}", (mr * sx).round() as i64);
            }
            if let Ok(mv) = line.margin_v.parse::<f64>() && mv > 0.0 {
                line.margin_v = format!("{}", (mv * sy).round() as i64);
            }
        }
        self.commit(
            tf!("Remuestrear resolución a {target_x}×{target_y}", target_x = target_x, target_y = target_y),
            next,
        );
        Ok(())
    }
}

fn read_script_resolution(doc: &Document) -> (u32, u32) {
    let mut rx = 384u32;
    let mut ry = 288u32;
    for section in &doc.sections {
        if !section.name.eq_ignore_ascii_case("Script Info") {
            continue;
        }
        for line in &section.lines {
            if let Some(v) = line.strip_prefix("PlayResX:") {
                if let Ok(parsed) = v.trim().parse::<u32>() && parsed > 0 {
                    rx = parsed;
                }
            } else if let Some(v) = line.strip_prefix("PlayResY:") {
                if let Ok(parsed) = v.trim().parse::<u32>() && parsed > 0 {
                    ry = parsed;
                }
            }
        }
    }
    (rx, ry)
}

fn set_script_resolution(doc: &mut Document, target_x: u32, target_y: u32) {
    let idx = doc
        .sections
        .iter()
        .position(|s| s.name.eq_ignore_ascii_case("Script Info"))
        .unwrap_or_else(|| {
            doc.sections.insert(
                0,
                snapcue_contracts::AssSection {
                    name: "Script Info".to_owned(),
                    lines: vec!["ScriptType: v4.00+".to_owned()],
                },
            );
            0
        });
    let lines = &mut doc.sections[idx].lines;
    let mut has_x = false;
    let mut has_y = false;
    for line in lines.iter_mut() {
        if line.starts_with("PlayResX:") {
            *line = format!("PlayResX: {target_x}");
            has_x = true;
        } else if line.starts_with("PlayResY:") {
            *line = format!("PlayResY: {target_y}");
            has_y = true;
        }
    }
    if !has_x {
        lines.push(format!("PlayResX: {target_x}"));
    }
    if !has_y {
        lines.push(format!("PlayResY: {target_y}"));
    }
}
