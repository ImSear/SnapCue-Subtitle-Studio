//! Per-project review, translation suggestions and scoped replacement preview.
use super::*;
use crate::{core::review::*, subtext::Checks};
use snapcue_editor::SearchField;

#[derive(Default)]
pub(super) struct Review {
    pub open: bool,
    pub profile: Profile,
    references: snapcue_qc::References,
    pub effects: super::win_fx::EffectHistory,
    rows: Vec<Finding>,
    key: Option<(u64, u64)>,
    language: String,
    source: String,
    target: String,
    term: bool,
    field: Option<SearchField>,
    message: String,
    show_ignored: bool,
}

impl Review {
    pub fn checks(&self, global: &Checks) -> Checks {
        self.profile
            .checks
            .clone()
            .unwrap_or_else(|| global.clone())
    }
    pub fn preview(
        &mut self,
        key: (u64, u64),
        lines: &[SubtitleLine],
        changes: Vec<(usize, String, String)>,
        field: SearchField,
    ) {
        self.field = Some(field);
        self.key = Some(key);
        self.open = true;
        self.rows = changes
            .into_iter()
            .map(|(index, old, new)| Finding {
                index,
                id: lines[index].id,
                issue: old,
                proposal: Some(new),
                key: String::new(),
                marked: true,
            })
            .collect();
        self.message = t!("Vista previa del reemplazo").to_owned();
    }

    fn profile_controls(&mut self, ui: &mut egui::Ui, global: &Checks) {
        ui.horizontal_wrapped(|ui| {
            for (name, title) in [("readable", t!("Lectura cómoda")), ("compact", t!("Lectura compacta"))] {
                if ui.button(title).on_hover_text(t!("Usar estos límites como punto de partida del proyecto.")).clicked()
                    && let Some((checks, rules)) = snapcue_qc::preset(name) {
                    self.profile.checks = Some(checks);
                    self.profile.rules = rules;
                    self.key = None;
                }
            }
        });
        let mut local = self.profile.checks.is_some();
        if ui
            .checkbox(
                &mut local,
                t!("Usar límites de lectura propios del proyecto"),
            )
            .changed()
        {
            self.profile.checks = local.then(|| global.clone());
            self.key = None;
        }
        if let Some(c) = self.profile.checks.as_mut() {
            let prior = c.clone();
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut c.enabled, t!("Activar indicadores"));
                ui.checkbox(&mut c.long_line, t!("Caracteres"));
                ui.add(egui::DragValue::new(&mut c.max_chars).range(10..=200));
                ui.checkbox(&mut c.reading_speed, "CPS");
                ui.add(
                    egui::DragValue::new(&mut c.cps_warn)
                        .range(5.0..=60.)
                        .speed(0.5),
                );
                ui.label(t!("Crítico"));
                ui.add(
                    egui::DragValue::new(&mut c.cps_bad)
                        .range(c.cps_warn..=80.)
                        .speed(0.5),
                );
                ui.checkbox(&mut c.short_duration, t!("Mínimo"));
                ui.add(
                    egui::DragValue::new(&mut c.min_duration_ms)
                        .range(50..=5000)
                        .suffix(" ms"),
                );
                ui.checkbox(&mut c.overlap, t!("Solapes"));
            });
            if prior != *c {
                self.key = None
            }
        }
        let rules = &mut self.profile.rules;
        let before = rules.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(t!("Máximo de renglones"));
            ui.add(egui::DragValue::new(&mut rules.max_lines).range(1..=20));
            ui.label(t!("Separación mínima"));
            ui.add(egui::DragValue::new(&mut rules.min_gap_ms).range(0..=10_000).suffix(" ms"));
            ui.label(t!("Duración máxima"));
            ui.add(egui::DragValue::new(&mut rules.max_duration_ms).range(0..=600_000).suffix(" ms"));
        });
        ui.checkbox(&mut rules.check_ass, t!("Comprobar bloques ASS y estilos no definidos"));
        if rules.check_ass {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut rules.check_positions,t!("Posiciones y anclajes compartidos"));
                ui.checkbox(&mut rules.check_karaoke,t!("Duración del karaoke"));
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(t!("Cargar cortes de plano…")).on_hover_text(t!("Un tiempo en milisegundos por línea. Solo se usa en esta pestaña.")).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("TXT",&["txt"]).pick_file() {
                match std::fs::read_to_string(path).map_err(|e|e.to_string()).and_then(|s|snapcue_qc::References::from_cuts_ms(&s)) {
                    Ok(data) => {self.references=data; self.key=None; self.message.clear();}
                    Err(e) => self.message=e,
                }
            }
            if self.references.cut_count() > 0 {
                ui.label(tf!("{n} cortes. Margen", n=self.references.cut_count()));
                ui.add(egui::DragValue::new(&mut rules.cut_margin_ms).range(0..=2000).suffix(" ms"));
                if ui.button(t!("Quitar cortes")).clicked() {
                    self.references=Default::default(); self.key=None;
                }
            }
        });
        ui.small(t!("Un valor de 0 ms desactiva ese límite. Los avisos no modifican el guion."));
        if *rules != before {
            self.key = None;
        }
    }

    fn glossary(
        &mut self,
        ui: &mut egui::Ui,
        lines: &[SubtitleLine],
        active: Option<u64>,
        key: (u64, u64),
    ) {
        ui.label(t!("Las coincidencias exactas siempre se revisan antes de aplicarse. Conserva los saltos y omite las etiquetas ASS al guardar el par."));
        ui.horizontal_wrapped(|ui| {
            ui.label(t!("Idiomas"));
            if ui.add(
                egui::TextEdit::singleline(&mut self.language)
                    .desired_width(85.)
                    .hint_text("EN-ES"),
            ).changed() { self.key = None; }
            if ui.button(t!("Tomar línea activa")).clicked()
                && let Some(l) = lines.iter().find(|l| Some(l.id) == active)
            {
                if let Some((_, text, _)) = untag(&l.text) {
                    self.source = text.to_string();
                    self.target.clear()
                } else {
                    self.message =
                        t!("La línea contiene etiquetas internas. Revisa el texto manualmente.")
                            .to_owned()
                }
            }
            ui.checkbox(&mut self.term, t!("Término de glosario"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.source)
                    .hint_text(t!("Original"))
                    .desired_width(220.),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.target)
                    .hint_text(t!("Traducción aprobada"))
                    .desired_width(220.),
            );
            if ui.button(t!("Aprobar par")).clicked() {
                if self.profile.approve(Pair {
                    languages: self.language.trim().to_owned(),
                    source: self.source.clone(),
                    target: self.target.clone(),
                    term: self.term,
                }) {
                    self.message =
                        t!("Par añadido al perfil. Guarda el perfil para conservarlo.").to_owned();
                    self.key = None;
                } else {
                    self.message =
                        t!("Revisa los idiomas, el texto y los saltos de línea.").to_owned()
                }
            }
            if ui.button(t!("Buscar traducciones aprobadas")).clicked() {
                self.field = None;
                self.key = Some(key);
                self.rows = suggestions(lines, &self.profile, self.language.trim());
                self.message = t!("Sugerencias de la memoria local").to_owned();
            }
        });
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("approved")
            .max_height(94.)
            .show(ui, |ui| {
                for (i, p) in self
                    .profile
                    .memory
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, p)| p.languages == self.language.trim())
                {
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("×").on_hover_text(t!("Eliminar")).clicked() {
                            remove = Some(i)
                        }
                        if p.term {
                            ui.strong(t!("Glosario"));
                        }
                        if p.term && self.source.contains(&p.source) {
                            ui.strong(&p.source);
                        } else {
                            ui.label(&p.source);
                        }
                        ui.label("→");
                        ui.label(&p.target);
                    });
                }
            });
        if let Some(i) = remove {
            self.profile.memory.remove(i);
            self.key = None
        }
    }
}

impl SnapCueApp {
    pub(super) fn switch_project_tools(&mut self, uid: u64) {
        let prev = self.last_doc_uid;
        self.temporal.deactivate();
        self.review.open = false;
        self.review.rows.clear();
        self.review.key = None;
        self.project_tools
            .retain(|id, _| self.core.has_project_uid(*id));
        if prev != 0 && self.core.has_project_uid(prev) {
            self.project_tools.insert(
                prev,
                (
                    std::mem::take(&mut self.temporal),
                    std::mem::take(&mut self.review),
                ),
            );
        }
        if let Some((t, r)) = self.project_tools.remove(&uid) {
            self.temporal = t;
            self.review = r;
        } else {
            self.temporal = Default::default();
            self.review = Default::default();
            if let Some(path) = self
                .core
                .document_path()
                .and_then(|p| Profile::location(&p))
                .filter(|p| p.is_file())
            {
                match Profile::load(&path) {
                    Ok(profile) => self.review.profile = profile,
                    Err(e) => self.review.message = e.to_string(),
                }
            }
        }
    }

    pub(super) fn review_window(&mut self, ctx: &egui::Context) {
        if !self.review.open {
            return;
        }
        let key = self.core.doc_key();
        let Some(doc) = self.core.document() else {
            return;
        };
        let lines = &doc.lines;
        let global = &self.settings.settings().checks;
        let end = self.core.video.as_ref().map(|v| v.duration());
        let mut open = true;
        let mut go = None;
        let mut apply = false;
        let r = &mut self.review;
        egui::Window::new(t!("Revisión inteligente")).id(egui::Id::new("project_review"))
            .open(&mut open).default_width(790.).resizable(true).vscroll(true).show(ctx,|ui|{
            ui.horizontal_wrapped(|ui|{
                if ui.button(t!("Analizar diálogos")).clicked(){
                    r.references.set_terms(r.profile.memory.iter()
                        .filter(|p|p.term && (r.language.trim().is_empty() || p.languages == r.language.trim()))
                        .map(|p|p.target.as_str()));
                    r.rows=inspect_references(doc,&r.checks(global),&r.profile.rules,end,&r.references);
                    r.key=Some(key);r.field=None;r.message.clear();
                }
                if ui.button(t!("Guardar perfil local")).clicked(){
                    r.message=match self.core.document_path().and_then(|p|Profile::location(&p)){
                        Some(path)=>match r.profile.save(&path){
                            Ok(_)=>t!("Perfil guardado en este equipo").to_owned(), Err(e)=>e.to_string()
                        },
                        None=>t!("Guarda primero el proyecto en un archivo.").to_owned()
                    };
                }
                if ui.add_enabled(r.key==Some(key),egui::Button::new(t!("Exportar CSV"))).clicked()
                    && let Some(path)=rfd::FileDialog::new().set_file_name("SnapCue-review.csv").add_filter("CSV",&["csv"]).save_file(){
                    r.message=match std::fs::write(path,csv(lines,&r.rows,&r.profile.exceptions)){
                        Ok(_)=>t!("Informe guardado").to_owned(),Err(e)=>e.to_string()
                    }
                }
            });
            ui.collapsing(t!("Perfil y excepciones"),|ui|{
                r.profile_controls(ui,global);
                ui.label(t!("Los solapes se revisan por tiempo y capa, sin contar comentarios. Las excepciones se aplican a este informe mientras el diálogo y sus avisos sigan iguales."));
                ui.checkbox(&mut r.show_ignored,t!("Mostrar excepciones"));
                if ui.button(t!("Restablecer excepciones")).clicked(){r.profile.exceptions.clear()}
            });
            ui.collapsing(t!("Memoria de traducción y glosario"),|ui|r.glossary(ui,lines,self.core.selection.active,key));
            if !r.message.is_empty(){ui.label(&r.message);}
            if r.key!=Some(key){
                ui.label(t!("Analiza la versión actual para revisar avisos y sugerencias."));return
            }
            ui.separator();
            let ignored=|row:&Finding|!row.key.is_empty() && r.profile.exceptions.contains(&row.key);
            let total=r.rows.iter().filter(|row|!ignored(row)).count();
            let count=r.rows.iter().filter(|row|row.marked && !ignored(row)).count();
            ui.horizontal_wrapped(|ui|{
                ui.strong(tf!("{n} resultados · {c} cambios marcados",n=total,c=count));
                if ui.button(t!("Marcar propuestas")).clicked(){for row in &mut r.rows{row.marked=row.proposal.is_some() && !ignored(row)}}
                if ui.button(t!("Ninguna")).clicked(){for row in &mut r.rows{row.marked=false}}
                if ui.add_enabled(count>0,egui::Button::new(t!("Aplicar en un paso"))).clicked(){apply=true}
            });
            let visible:Vec<_>=r.rows.iter().enumerate().filter_map(|(i,row)|(r.show_ignored || !ignored(row)).then_some(i)).collect();
            egui::ScrollArea::vertical().id_salt("issues").max_height(380.).show_rows(ui,62.,visible.len(),|ui,range|{
                for n in range{
                    let row=&mut r.rows[visible[n]];
                    let Some(l)=lines.get(row.index).filter(|l|l.id==row.id) else{continue};
                    ui.push_id(row.id,|ui|{
                        let except=r.profile.exceptions.contains(&row.key);
                        ui.horizontal(|ui|{
                            if ui.small_button(format!("#{}  {}",row.index+1,l.start.ass())).clicked(){go=Some((l.id,l.start))}
                            if !row.key.is_empty() && ui.small_button(if except{t!("Restaurar")}else{t!("Ignorar")}).clicked(){
                                if except{r.profile.exceptions.remove(&row.key);}else{r.profile.exceptions.insert(row.key.clone());row.marked=false;}
                            }
                            ui.add(egui::Label::new(&row.issue).truncate()).on_hover_text(&row.issue);
                        });
                        let before=if r.field.is_some(){""}else{&l.text};
                        ui.horizontal(|ui|{
                            if let Some(to)=&row.proposal{
                                ui.add_enabled(!except,egui::Checkbox::without_text(&mut row.marked));
                                let diff=format!("{before}  →  {to}");
                                ui.add(egui::Label::new(&diff).truncate()).on_hover_text(diff);
                            }else{ui.add(egui::Label::new(before).truncate()).on_hover_text(before);}
                        });
                    });
                }
            });
        });
        r.open = open;
        if apply
            && crate::core::review::apply(
                &mut self.core,
                &r.rows,
                key,
                r.field.unwrap_or(SearchField::Text),
            )
        {
            r.key = None;
            r.rows.clear();
            r.message = t!("Cambios aplicados. Ctrl+Z deshace el lote.").to_owned();
        }
        if let Some((id, time)) = go {
            self.core.select_line(id);
            self.grid_center_on = Some(id);
            self.apply_transport(Transport::Seek(time));
        }
    }
}
