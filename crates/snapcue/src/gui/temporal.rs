//! Review local OCR in a non-modal window. Nothing is committed until Insert.
use super::*;
use crate::core::temporal::{Options, Report, Scan};

#[derive(Default)]
pub(super) struct Temporal {
    pub open: bool,
    pub picking: bool,
    pub region: Option<[f32; 4]>,
    start: f64,
    end: f64,
    contrast: bool,
    tolerant: bool,
    slope_degrees: f32,
    scan: Option<Scan>,
    report: Option<Report>,
    message: String,
    style: String,
    source: Option<PathBuf>,
}

impl Temporal {
    pub fn matches_source(&self, path: Option<&std::path::Path>) -> bool {
        path.is_some() && self.source.as_deref() == path
    }

    pub fn deactivate(&mut self) {
        self.scan = None;
        self.picking = false;
        self.open = false;
    }

    pub fn busy(&self) -> bool {
        self.scan.is_some()
    }

    pub fn pick(&mut self, rect: egui::Rect, selection: egui::Rect) {
        let a = (selection.min - rect.min) / rect.size();
        let b = (selection.max - rect.min) / rect.size();
        self.region = Some([a.x, a.y, b.x, b.y].map(|v| v.clamp(0., 1.)));
        self.picking = false;
        self.open = true;
    }

    fn poll(&mut self) {
        if let Some(outcome) = self.scan.as_ref().and_then(Scan::poll) {
            self.scan = None;
            match outcome {
                Ok(report) => {
                    self.message = tf!(
                        "{frames} fotogramas · {reads} lecturas · {count} rótulos",
                        frames = report.frames,
                        reads = report.reads,
                        count = report.cues.len()
                    );
                    self.report = (!report.cues.is_empty()).then_some(report);
                }
                Err(e) => self.message = e.to_string(),
            }
        }
    }
}

impl SnapCueApp {
    pub(super) fn open_temporal(&mut self) {
        let Some(video) = &self.core.video else {
            return;
        };
        if self.temporal.source.as_deref() != Some(&video.info().path) {
            let start = video.position().seconds();
            let duration = video.duration().seconds();
            self.temporal = Temporal {
                source: Some(video.info().path.clone()),
                start: if start >= duration { 0. } else { start },
                end: (start + 10.).min(duration),
                style: self
                    .core
                    .styles()
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "Default".into()),
                ..Default::default()
            };
        }
        self.temporal.open = true;
    }

    pub(super) fn open_bitmap_ocr(&mut self, dvd: bool, ordinal: usize) {
        self.open_temporal();
        let Some(video) = &self.core.video else {
            return;
        };
        let t = &mut self.temporal;
        if t.busy() || t.report.is_some() {
            t.message =
                t!("Termina o descarta la revisión actual antes de leer otra pista.").to_string();
            return;
        }
        t.picking = false;
        t.message.clear();
        match Scan::bitmap(video, dvd, ordinal) {
            Ok(scan) => t.scan = Some(scan),
            Err(e) => t.message = e.to_string(),
        }
    }
    pub(super) fn temporal_window(&mut self, ctx: &egui::Context) {
        self.temporal.poll();
        if !self.temporal.open {
            return;
        }
        let Some(video) = self.core.video.as_ref() else {
            return;
        };
        let path = &video.info().path;
        if self.temporal.source.as_ref() != Some(path) {
            self.temporal.deactivate();
            return;
        }
        let duration = video.duration().seconds();
        let now = video.position().seconds();
        let styles = self.core.styles();
        let line = self
            .core
            .document()
            .and_then(|doc| {
                doc.lines
                    .iter()
                    .find(|l| Some(l.id) == self.core.selection.active)
            })
            .map(|l| (l.start, l.end));
        let checks=self.review.checks(&self.settings.settings().checks);
        let state = &mut self.temporal;
        let mut open = true;
        let mut arm = false;
        let mut seek = None;
        let mut batch = Vec::new();
        egui::Window::new(t!("OCR temporal")).id(egui::Id::new("temporal_ocr")).open(&mut open)
            .default_width(720.).resizable(true).show(ctx,|ui|{
            ui.strong(t!("PP-OCRv5 local · todos los fotogramas"));
            ui.add_enabled_ui(!state.busy(),|ui|{
                ui.horizontal_wrapped(|ui|{
                    if ui.button(t!("Elegir zona en el vídeo")).clicked(){arm=true}
                    if ui.button(t!("Franja inferior")).clicked(){state.region=Some([0.,0.67,1.,1.])}
                    if ui.button(t!("Fotograma completo")).clicked(){state.region=Some([0.,0.,1.,1.])}
                    if let Some([x,y,r,b])=state.region{
                        ui.monospace(format!("{}%, {}% → {}%, {}%",(x*100.).round(),(y*100.).round(),(r*100.).round(),(b*100.).round()));
                    }
                });
                ui.horizontal_wrapped(|ui|{
                    ui.label(t!("Inicio"));
                    ui.add(egui::DragValue::new(&mut state.start).range(0.0..=duration).speed(0.04).suffix(" s"));
                    if ui.button(t!("Desde aquí")).clicked(){state.start=now}
                    ui.label(t!("Fin"));
                    ui.add(egui::DragValue::new(&mut state.end).range(0.0..=duration).speed(0.04).suffix(" s"));
                    if ui.button(t!("Hasta aquí")).clicked(){state.end=now}
                    if let Some((a,b))=line && ui.button(t!("Línea activa")).clicked(){state.start=a.seconds().clamp(0.,duration);state.end=b.seconds().clamp(0.,duration)}
                    if ui.button(t!("Todo el vídeo")).clicked(){state.start=0.;state.end=duration}
                });
                ui.horizontal_wrapped(|ui|{
                    ui.checkbox(&mut state.contrast,t!("Aumentar contraste del recorte"));
                    ui.label(t!("Inclinación del texto"));
                    ui.add(egui::DragValue::new(&mut state.slope_degrees).range(-20.0..=20.0).speed(0.1).suffix("°"))
                        .on_hover_text(t!("Positivo si el texto baja hacia la derecha. Cero conserva la imagen original."));
                    ui.checkbox(&mut state.tolerant,t!("Tolerar ruido leve")).on_hover_text(t!("Reutiliza lecturas seguras hasta 350 ms. Desactívalo para comparar cada píxel."));
                });
                let ready=state.start<state.end && state.region.is_some() && state.report.as_ref().is_none_or(|r|r.cues.is_empty());
                if ui.add_enabled(ready,egui::Button::new(t!("Analizar intervalo"))).clicked(){
                    let opts=Options{region:state.region.unwrap(),start:Time((state.start*1e6).round() as i64),end:Time((state.end*1e6).round() as i64),contrast:state.contrast,tolerant:state.tolerant,slope_degrees:state.slope_degrees};
                    state.message.clear();
                    match Scan::start(video,opts,self.core.tone_mapping){Ok(scan)=>state.scan=Some(scan),Err(e)=>state.message=e.to_string()}
                }
            });
            if let Some(scan)=&state.scan{
                ui.add(egui::ProgressBar::new(scan.progress()).show_percentage());
                if ui.button(t!("Cancelar")).clicked(){state.scan=None;state.message=t!("Análisis cancelado").to_owned()}
                ctx.request_repaint_after(Duration::from_millis(120));
            }
            if !state.message.is_empty(){ui.label(&state.message);}
            let Some(report)=state.report.as_mut().filter(|r|!r.cues.is_empty()) else{return};
            ui.separator();
            ui.horizontal_wrapped(|ui|{
                egui::ComboBox::from_id_salt("temporal_style").selected_text(&state.style).show_ui(ui,|ui|{
                    for s in &styles{ui.selectable_value(&mut state.style,s.clone(),s);}
                });
                if ui.button(t!("Todas")).clicked(){for c in &mut report.cues {c.selected=true}}
                if ui.button(t!("Ninguna")).clicked(){for c in &mut report.cues {c.selected=false}}
                if ui.button(t!("Solo confianza ≥ 90 %")).clicked(){for c in &mut report.cues{c.selected=c.confidence>=0.9}}
            });
            ui.label(t!("Revisa el texto y los tiempos en segundos antes de insertar."));
            egui::ScrollArea::vertical().max_height(350.).show_rows(ui,26.,report.cues.len(),|ui,range|{
                for i in range{
                    let next=report.cues.get(i+1).map(|c|c.start);
                    let cue=&mut report.cues[i];
                    ui.push_id(i,|ui|ui.horizontal(|ui|{
                        ui.checkbox(&mut cue.selected,"");
                        if ui.small_button("▶").on_hover_text(t!("Ir al inicio")).clicked(){seek=Some(cue.start)}
                        for t in [&mut cue.start,&mut cue.end]{
                            let mut v=t.seconds();
                            if ui.add(egui::DragValue::new(&mut v).range(0.0..=duration).speed(0.01).fixed_decimals(3)).changed(){*t=Time((v*1e6).round() as i64)}
                        }
                        let issues=crate::subtext::check_with(&cue.text,cue.start,cue.end,next,false,&checks);
                        let score=format!("{:.0} %",100.*cue.confidence);
                        if issues.is_empty(){ui.label(score);}else{
                            let hint=issues.into_iter().map(|i|i.label_with(&checks)).collect::<Vec<_>>().join("\n");
                            ui.colored_label(theme::current(ui.ctx()).warning,format!("⚠ {score}")).on_hover_text(hint);
                        }
                        ui.add(egui::TextEdit::singleline(&mut cue.text).desired_width(f32::INFINITY));
                    }));
                }
            });
            let valid=report.cues.iter().filter(|c|c.selected).all(|c|c.end>c.start && !c.text.trim().is_empty());
            if !valid{ui.label(t!("Corrige el texto vacío o los tiempos de los rótulos marcados."));}
            let count=report.cues.iter().filter(|c|c.selected).count();
            let mut discard=false;
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(valid && count>0 && self.core.has_project(),egui::Button::new(tf!("Insertar {n} en un paso",n=count))).clicked(){
                    batch=report.cues.iter().filter(|c|c.selected).map(|c|SubtitleLine{start:c.start,end:c.end,text:c.text.clone(),style:state.style.clone(),..Default::default()}).collect();
                }
                ui.menu_button(t!("Descartar resultados"),|ui|{
                    if ui.button(t!("Confirmar descarte")).clicked(){discard=true;ui.close()}
                });
            });
            if discard{state.report=None;state.message.clear()}
        });
        state.open = open && !arm;
        if !batch.is_empty() && !self.core.insert_lines(batch).is_empty() {
            if let Some(r) = &mut state.report {
                r.cues.retain(|c| !c.selected);
                if r.cues.is_empty() {
                    state.report = None
                }
            }
            state.message = t!("Rótulos insertados. Puedes deshacer el lote.").to_owned();
        }
        if arm {
            self.temporal.picking = true;
            self.arm_video_region()
        }
        if let Some(t) = seek {
            self.apply_transport(Transport::Seek(t))
        }
    }
}
