//! Font picker with search: lists all the families installed on the system (plus those already used by the
//! script) and filters as you type. Used by the style editor and the `fn` menu of the editing area.

use crate::{t, tf};
use super::*;
use egui_phosphor::regular as icon;

/// Unique family names, case-insensitive and sorted.
pub(super) type Families = std::sync::Arc<Vec<String>>;

/// Installed families (read from the Windows registry; ~ms). Empty if it fails.
pub(super) fn load_families() -> Vec<String> {
    let mut names: Vec<String> = snapcue_platform::fonts::installed_fonts()
        .map(|faces| faces.into_iter().map(|face| face.family).collect())
        .unwrap_or_default();
    normalize(&mut names);
    names
}

/// Sorts, removes empty and duplicate entries (case-insensitive).
pub(super) fn normalize(names: &mut Vec<String>) {
    names.retain(|n| !n.trim().is_empty());
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
}

/// Those containing `query` (ignoring case and accents), those starting with it first.
pub(super) fn filter<'a>(families: &'a [String], query: &str) -> Vec<&'a String> {
    let q = crate::subtext::fold(query.trim());
    if q.is_empty() {
        return families.iter().collect();
    }
    let (mut starts, mut contains): (Vec<&String>, Vec<&String>) = (Vec::new(), Vec::new());
    for name in families {
        let lower = crate::subtext::fold(name);
        if lower.starts_with(&q) {
            starts.push(name);
        } else if lower.contains(&q) {
            contains.push(name);
        }
    }
    starts.extend(contains);
    starts
}

/// Search box and scrollable list; returns the font chosen this frame.
pub(super) fn font_list(ui: &mut egui::Ui, id: egui::Id, families: &[String], current: &str) -> Option<String> {
    let tokens = theme::current(ui.ctx());
    let query_id = id.with("query");
    let mut query: String = ui.data_mut(|d| d.get_temp(query_id)).unwrap_or_default();
    let search = ui.add(
        egui::TextEdit::singleline(&mut query)
            .hint_text(format!("{}  {}", icon::MAGNIFYING_GLASS, t!("Buscar fuente…")))
            .desired_width(260.0),
    );
    let first_frame = ui.data_mut(|d| d.get_temp::<bool>(id.with("seen")).is_none());
    if first_frame {
        search.request_focus();
        ui.data_mut(|d| d.insert_temp(id.with("seen"), true));
    }
    ui.data_mut(|d| d.insert_temp(query_id, query.clone()));
    let shown = filter(families, &query);
    ui.add_space(4.0);
    if shown.is_empty() {
        ui.label(egui::RichText::new(t!("Ninguna fuente coincide.")).color(tokens.text_weak));
        return None;
    }
    let row = ui.spacing().interact_size.y;
    let mut chosen = None;
    egui::ScrollArea::vertical().id_salt(id.with("list")).max_height(280.0).auto_shrink([false, true]).show_rows(ui, row, shown.len(), |ui, range| {
        for index in range {
            let name = shown[index];
            let selected = name.eq_ignore_ascii_case(current);
            if ui.selectable_label(selected, name).clicked() {
                chosen = Some(name.clone());
            }
        }
    });
    ui.label(egui::RichText::new(tf!("{count} fuentes", count = shown.len())).size(11.0).color(tokens.text_weak));
    chosen
}

/// Font dropdown with search. Returns `true` if the user changed the font.
pub(super) fn font_combo(ui: &mut egui::Ui, id: impl std::hash::Hash, current: &mut String, families: &[String]) -> bool {
    let id = egui::Id::new(id);
    let installed = families.iter().any(|f| f.eq_ignore_ascii_case(current.trim()));
    let label = if installed || current.trim().is_empty() || families.is_empty() {
        current.clone()
    } else {
        format!("{}  {}", icon::WARNING, current)
    };
    let mut changed = false;
    // The dropdown does NOT close when clicking inside (the search box must be able to receive the click): only when choosing
    // a font or clicking outside.
    let response = egui::ComboBox::from_id_salt(id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(ui.available_width())
        .selected_text(label)
        .show_ui(ui, |ui| {
            if let Some(name) = font_list(ui, id, families, current) {
                *current = name;
                changed = true;
                ui.data_mut(|d| d.remove::<bool>(id.with("seen")));
                ui.close();
            }
        });
    let shown_name = current.clone();
    response.response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, tf!("Fuente: {name}", name = shown_name)));
    if !installed && !current.trim().is_empty() && !families.is_empty() {
        response.response.on_hover_text(t!("Esta fuente no está instalada en el sistema: se sustituirá al mostrarla"));
    }
    changed
}

impl SnapCueApp {
    /// Installed families plus those used by the styles of the script (read the first time they are requested).
    pub(super) fn font_families(&mut self) -> Families {
        if self.font_families.is_none() {
            self.font_families = Some(std::sync::Arc::new(load_families()));
        }
        let base = self.font_families.clone().unwrap_or_default();
        let mut from_doc: Vec<String> = self
            .core
            .style_lines()
            .iter()
            .map(|l| win_styles::StyleDraft::from_line(l).font)
            .filter(|f| !base.iter().any(|b| b.eq_ignore_ascii_case(f)))
            .collect();
        if from_doc.is_empty() {
            return base;
        }
        let mut all: Vec<String> = base.as_ref().clone();
        all.append(&mut from_doc);
        normalize(&mut all);
        std::sync::Arc::new(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn names_are_unique_sorted_and_searchable() {
        let mut all = names(&["Verdana", "arial", "Arial", "", "Bebas Neue", "Arial Black"]);
        normalize(&mut all);
        assert_eq!(all, names(&["arial", "Arial Black", "Bebas Neue", "Verdana"]));
        // Those starting with the search come first; then those containing it.
        let found = filter(&all, "ar");
        assert_eq!(found.iter().map(|s| s.as_str()).collect::<Vec<_>>(), ["arial", "Arial Black"]);
        assert_eq!(filter(&all, "NEUE").len(), 1);
        assert_eq!(filter(&all, "").len(), 4);
        assert!(filter(&all, "zzz").is_empty());
    }
}
