//! Toolbar: file, edit, tools (tabs of the side panel)
//! and workspaces, all with icons and tooltips with the shortcut.

use super::*;
use crate::t;
use crate::widgets;
use egui_phosphor::regular as icon;

/// Tools that open as tabs of the side panel.
const TOOL_TABS: [(DockTab, Command); 10] = [
    (DockTab::Styles, Command::ToolStyles),
    (DockTab::Layout, Command::ToolLayout),
    (DockTab::Fx, Command::ToolFx),
    (DockTab::Tools, Command::ToolTools),
    (DockTab::Timecodes, Command::ToolTimecodes),
    (DockTab::Fonts, Command::ToolFonts),
    (DockTab::Automation, Command::ToolAutomation),
    (DockTab::Ocr, Command::ToolOcr),
    (DockTab::Voice, Command::ToolVoice),
    (DockTab::Spectrum, Command::ViewToggleSpectrum),
];

impl SnapCueApp {
    pub(super) fn toolbar(&mut self, ctx: &egui::Context) {
        let tokens = theme::current(ctx);
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(tokens.surface)
                    .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(egui::Margin::symmetric(10, 5)),
            )
            .show(ctx, |ui| {
                // What fits decides the shape: with room every tool and area has its own button; with less the
                // tools, then the areas, fold into one menu each, and the workspace switcher shrinks to icons.
                let room = ui.available_width();
                let tools_inline = room >= 1180.0;
                let areas_inline = room >= 860.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let has_project = self.core.has_project();
                    let label = |app: &Self, command: Command| app.shortcuts.label(command);

                    if widgets::icon_button(
                        ui,
                        icon::FILE_PLUS,
                        t!("Nuevo subtítulo"),
                        Some(&label(self, Command::SubtitleNew)),
                        true,
                    )
                    .clicked()
                    {
                        self.run_command(Command::SubtitleNew, ctx);
                    }
                    if widgets::icon_button(
                        ui,
                        icon::FILM_STRIP,
                        t!("Abrir vídeo (o arrástralo sobre la ventana)"),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        self.action_open_video(ctx);
                    }
                    if widgets::icon_button(
                        ui,
                        icon::FOLDER_OPEN,
                        t!("Abrir subtítulos"),
                        Some(&label(self, Command::SubtitleOpen)),
                        true,
                    )
                    .clicked()
                    {
                        self.run_command(Command::SubtitleOpen, ctx);
                    }
                    if widgets::icon_button(
                        ui,
                        icon::FLOPPY_DISK,
                        t!("Guardar"),
                        Some(&label(self, Command::SubtitleSave)),
                        has_project,
                    )
                    .clicked()
                    {
                        self.run_command(Command::SubtitleSave, ctx);
                    }
                    if widgets::icon_button(
                        ui,
                        icon::COPY_SIMPLE,
                        t!("Guardar como…"),
                        Some(&label(self, Command::SubtitleSaveAs)),
                        has_project,
                    )
                    .clicked()
                    {
                        self.run_command(Command::SubtitleSaveAs, ctx);
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    let can_undo = self.command_enabled(Command::EditUndo);
                    if widgets::icon_button(
                        ui,
                        icon::ARROW_COUNTER_CLOCKWISE,
                        t!("Deshacer"),
                        Some(&label(self, Command::EditUndo)),
                        can_undo,
                    )
                    .clicked()
                    {
                        self.run_command(Command::EditUndo, ctx);
                    }
                    let can_redo = self.command_enabled(Command::EditRedo);
                    if widgets::icon_button(
                        ui,
                        icon::ARROW_CLOCKWISE,
                        t!("Rehacer"),
                        Some(&label(self, Command::EditRedo)),
                        can_redo,
                    )
                    .clicked()
                    {
                        self.run_command(Command::EditRedo, ctx);
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    if tools_inline {
                        for (tab, command) in TOOL_TABS {
                            let active = self.tab_open(tab)
                                && self.dock_active == tab
                                && self.settings.settings().panels.edit;
                            let shortcut = label(self, command);
                            let tip = format!("{} — {}", tab.title(), tab.description());
                            if widgets::icon_toggle(ui, tab.icon(), &tip, Some(&shortcut), active)
                                .clicked()
                            {
                                if active {
                                    self.set_tab_open(tab, false);
                                } else {
                                    self.focus_tab(tab);
                                }
                            }
                        }
                    } else {
                        self.tools_menu(ui);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        // With little width the less essential controls are omitted instead of overlapping.
                        let room = ui.available_width();
                        let show_extras = room > 330.0;
                        let show_switcher = room > 200.0;
                        if widgets::icon_button(
                            ui,
                            icon::GEAR,
                            t!("Preferencias"),
                            Some(&label(self, Command::AppOptions)),
                            true,
                        )
                        .clicked()
                        {
                            self.prefs_open = true;
                        }
                        if show_extras
                            && widgets::icon_button(
                                ui,
                                icon::KEYBOARD,
                                t!("Paleta de comandos"),
                                Some("Ctrl+Shift+P"),
                                true,
                            )
                            .clicked()
                        {
                            self.palette_open = true;
                            self.palette_query.clear();
                        }
                        if show_extras
                            && widgets::icon_button(
                                ui,
                                icon::DOWNLOAD_SIMPLE,
                                t!("Importar la galería y los diálogos de SearOCR por copia"),
                                None,
                                true,
                            )
                            .clicked()
                        {
                            self.migrate_prompt = Some(MigratePrompt {
                                path: crate::migrate::default_root().display().to_string(),
                                store_key: false,
                                report: None,
                            });
                        }
                        ui.add_space(4.0);
                        self.area_toggles(ui, !areas_inline);
                        if show_switcher {
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(4.0);
                            self.workspace_switcher(ui);
                        }
                    });
                });
            });
    }

    /// All the tool tabs in one menu, for a toolbar without room for a button each.
    fn tools_menu(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<(DockTab, bool)> = None;
        ui.menu_button(egui::RichText::new(format!("{}  {}", icon::WRENCH, icon::CARET_DOWN)).size(15.0), |ui| {
            for (tab, command) in TOOL_TABS {
                let active = self.tab_open(tab) && self.dock_active == tab && self.settings.settings().panels.edit;
                let mark = if active { icon::CHECK } else { " " };
                let button = egui::Button::new(format!("{mark}  {}  {}", tab.icon(), tab.title()))
                    .shortcut_text(self.shortcuts.label(command));
                if ui.add(button).on_hover_text(tab.description()).clicked() {
                    chosen = Some((tab, active));
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(t!("Herramientas del panel lateral"));
        if let Some((tab, active)) = chosen {
            if active {
                self.set_tab_open(tab, false);
            } else {
                self.focus_tab(tab);
            }
        }
    }

    /// Workspace selector (icons only if width is missing).
    fn workspace_switcher(&mut self, ui: &mut egui::Ui) {
        let room = ui.available_width();
        let compact = room < 430.0;
        let text_only = !compact && room < 620.0;
        let current = self.settings.settings().workspace;
        // right_to_left: they are painted in reverse order so that they read from left to right.
        for workspace in Workspace::ALL.into_iter().rev() {
            let selected = workspace == current;
            // With little width, the active mode keeps its label and the rest stay as icons.
            let clicked = if compact && !selected {
                widgets::icon_toggle(
                    ui,
                    workspace.icon(),
                    &format!("{} — {}", workspace.label(), workspace.description()),
                    None,
                    selected,
                )
                .clicked()
            } else {
                widgets::chip(
                    ui,
                    &if text_only {
                        workspace.label().to_owned()
                    } else {
                        format!("{}  {}", workspace.icon(), workspace.label())
                    },
                    selected,
                )
                .on_hover_text(workspace.description())
                .clicked()
            };
            if clicked {
                self.apply_workspace(workspace);
            }
        }
        if !compact {
            ui.label(
                egui::RichText::new(t!("Modo"))
                    .size(12.0)
                    .color(theme::current(ui.ctx()).text_weak),
            );
        }
    }
}
