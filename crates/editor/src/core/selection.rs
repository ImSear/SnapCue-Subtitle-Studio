use std::collections::BTreeSet;

#[derive(Debug, Default, Clone)]
pub struct GridSelection {
    pub active: Option<u64>,
    /// Last line chosen with a plain click or Ctrl+click.
    /// Shift extends from here and does not move it.
    pub anchor: Option<u64>,
    pub selected: BTreeSet<u64>,
}

impl GridSelection {
    pub fn select(&mut self, id: u64, add: bool) {
        self.active = Some(id);
        self.anchor = Some(id);
        if add {
            self.selected.insert(id);
        } else {
            self.selected.clear();
            self.selected.insert(id);
        }
    }

    pub fn toggle(&mut self, id: u64) {
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
        self.active = Some(id);
        self.anchor = Some(id);
    }

    /// Replaces the selection with `ids` and moves the focus to `active`. The anchor stays.
    pub fn select_span(&mut self, ids: &[u64], active: u64) {
        self.selected.clear();
        for id in ids {
            self.selected.insert(*id);
        }
        if !self.selected.contains(&active) {
            self.selected.insert(active);
        }
        self.active = Some(active);
        if self.anchor.is_none() {
            self.anchor = Some(active);
        }
    }

    pub fn clear(&mut self) {
        self.active = None;
        self.anchor = None;
        self.selected.clear();
    }

    pub fn visible_on_frame(ids: impl Iterator<Item = (u64, i64, i64)>, time_us: i64) -> Vec<u64> {
        ids.filter(|(_, s, e)| *s <= time_us && time_us < *e).map(|(id, _, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shift_span_keeps_the_anchor_and_ctrl_click_moves_it() {
        let mut selection = GridSelection::default();
        selection.select(1, false);
        assert_eq!(selection.anchor, Some(1));
        selection.select_span(&[1, 2, 3], 3);
        assert_eq!(selection.anchor, Some(1), "the first shift does not move the anchor");
        assert_eq!(selection.active, Some(3));
        selection.select_span(&[1, 2, 3, 4, 5], 5);
        assert_eq!(selection.anchor, Some(1), "a second shift still starts at the original line");
        assert_eq!(selection.selected.iter().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4, 5]);
        selection.toggle(4);
        assert_eq!(selection.anchor, Some(4));
        assert!(!selection.selected.contains(&4));
        assert!(selection.selected.contains(&1));
        selection.clear();
        assert!(selection.anchor.is_none());
        assert!(selection.selected.is_empty());
    }
}