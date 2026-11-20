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

