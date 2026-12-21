//! ASS animation engine: 36 effects for titles, per-character text, karaoke and periodic movement.
//! Each effect turns a dialogue line into another (or several) using only override tags,
//! keeping the text and the own tags it does not control.
//!
//! Pure logic (no UI). The geometric context (anchor, text box, resolution) is supplied
//! by the caller in [`FxParams`]. The `\t` times are relative to the start of the line.
//!
//! - [`catalog`]: the effects, with their parameters (key, label, range and default value).
//! - [`apply`]: applies an effect; leaves the `snapcue:<id>` mark in the line's *Effect* field.
//! - [`remove_fx`] / [`strip_fx`]: removes a specific effect or, in general, anything animated.

use crate::asstags::{Item, KKind, Line, Piece, SyllableUnit, Tag, TagKind, parse, split_syllables};
use crate::core::style_model::AssColor;
use snapcue_contracts::{Result, SubtitleLine, error};
use std::collections::BTreeMap;

/// Prefix of the mark written to the line's *Effect* field.
pub const MARKER_PREFIX: &str = "snapcue:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Rotulo,
    Texto,
    Karaoke,
    Movimiento,
}

impl Category {
    pub fn label_es(self) -> &'static str {
        match self {
            Category::Rotulo => "Rótulos",
            Category::Texto => "Texto",
            Category::Karaoke => "Karaoke",
            Category::Movimiento => "Movimiento",
        }
    }
}

/// Adjustable parameter of an effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSpec {
    pub key: &'static str,
    pub label_es: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: &'static str,
}

const fn p(key: &'static str, label_es: &'static str, min: f32, max: f32, default: f32, unit: &'static str) -> ParamSpec {
    ParamSpec { key, label_es, min, max, default, unit }
}

/// Description of an effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FxInfo {
    pub id: &'static str,
    pub name_es: &'static str,
    pub category: Category,
    pub summary_es: &'static str,
    pub params: &'static [ParamSpec],
    /// Initial-block tag types that the effect controls (removed by [`remove_fx`]).
    pub adds: &'static [TagKind],
}

const SPEED: ParamSpec = p("speed_ms", "Velocidad", 50.0, 3000.0, 400.0, "ms");
const STEP: ParamSpec = p("step_ms", "Retardo entre letras", 10.0, 600.0, 60.0, "ms");
const UNIT: ParamSpec = p("unit", "Unidad (0 letra · 1 palabra · 2 sílabas con |)", 0.0, 2.0, 0.0, "");
const KEEP: ParamSpec = p("keep_timing", "Respetar los \\k existentes", 0.0, 1.0, 0.0, "");
const KEEP_ON: ParamSpec = p("keep_timing", "Respetar los \\k existentes", 0.0, 1.0, 1.0, "");
const K_SCALE: ParamSpec = p("scale", "Escala", 105.0, 200.0, 125.0, "%");
const K_BLUR: ParamSpec = p("blur", "Brillo", 1.0, 20.0, 4.0, "");
const K_FLASH: ParamSpec = p("flash_ms", "Duración del destello", 40.0, 600.0, 160.0, "ms");
const PERIOD_MS: ParamSpec = p("period_ms", "Periodo", 100.0, 6000.0, 800.0, "ms");
const PERIOD_S: ParamSpec = p("period_s", "Cada", 0.2, 10.0, 1.0, "s");
// Timing shared by the movement effects: the text stays still before and after the movement.
const MOVE_START: ParamSpec = p("start_ms", "Empezar a mover tras", 0.0, 600000.0, 0.0, "ms");
const MOVE_STOP: ParamSpec = p("stop_ms", "Parar antes del final", 0.0, 600000.0, 0.0, "ms");
const MOVE_HOLD: ParamSpec = p("hold_ms", "Pausa en cada extremo", 0.0, 10000.0, 0.0, "ms");
const MOVE_EASE: ParamSpec = p("ease", "Suavizado (0 lineal · 1 suave)", 0.0, 1.0, 0.0, "");
const MOVE_ONE_WAY: ParamSpec = p("one_way", "Recorrido (0 ida y vuelta · 1 solo ida)", 0.0, 1.0, 0.0, "");
const MOVE_REVERSE: ParamSpec = p("reverse", "Sentido (0 horario · 1 antihorario)", 0.0, 1.0, 0.0, "");

use TagKind as K;

/// The 36 effects (30 single effects and 6 karaoke presets).
const CATALOG: &[FxInfo] = &[
    // ---- Titles (15)
    FxInfo { id: "fade", name_es: "Aparecer y desvanecer", category: Category::Rotulo, summary_es: "Entrada y salida con fundido.",
        params: &[p("in_ms", "Entrada", 0.0, 5000.0, 300.0, "ms"), p("out_ms", "Salida", 0.0, 5000.0, 300.0, "ms")], adds: &[K::Fad, K::Fade] },
    FxInfo { id: "pop_in", name_es: "Aparecer con rebote", category: Category::Rotulo, summary_es: "Crece desde cero y rebota un poco.",
        params: &[p("overshoot", "Rebote", 100.0, 160.0, 115.0, "%"), p("speed_ms", "Velocidad", 100.0, 1500.0, 260.0, "ms")], adds: &[K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "slide_in", name_es: "Entrar deslizando", category: Category::Rotulo, summary_es: "Entra desde un lado hasta su posición.",
        params: &[p("distance", "Distancia", 10.0, 2000.0, 300.0, "px"), p("direction", "Dirección (0 ← · 1 → · 2 ↑ · 3 ↓)", 0.0, 3.0, 0.0, ""), p("speed_ms", "Velocidad", 50.0, 3000.0, 300.0, "ms")],
        adds: &[K::Move, K::Pos] },
    FxInfo { id: "slide_out", name_es: "Salir deslizando", category: Category::Rotulo, summary_es: "Sale hacia un lado al final.",
        params: &[p("distance", "Distancia", 10.0, 2000.0, 300.0, "px"), p("direction", "Dirección (0 ← · 1 → · 2 ↑ · 3 ↓)", 0.0, 3.0, 1.0, ""), p("speed_ms", "Velocidad", 50.0, 3000.0, 300.0, "ms")],
        adds: &[K::Move, K::Pos] },
    FxInfo { id: "blur_in", name_es: "Entrar desenfocado", category: Category::Rotulo, summary_es: "Aparece desde un desenfoque fuerte.",
        params: &[p("blur", "Desenfoque", 1.0, 100.0, 20.0, ""), p("speed_ms", "Velocidad", 50.0, 3000.0, 450.0, "ms")], adds: &[K::Blur, K::Alpha(0), K::T] },
    FxInfo { id: "spin_in", name_es: "Entrar girando", category: Category::Rotulo, summary_es: "Gira mientras crece.",
        params: &[p("turns", "Vueltas", 0.25, 4.0, 1.0, ""), p("speed_ms", "Velocidad", 100.0, 3000.0, 520.0, "ms")], adds: &[K::Frz, K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "flip_in", name_es: "Entrar volteando", category: Category::Rotulo, summary_es: "Se voltea sobre su eje horizontal.",
        params: &[p("angle", "Ángulo", 30.0, 180.0, 90.0, "°"), p("speed_ms", "Velocidad", 50.0, 3000.0, 420.0, "ms")], adds: &[K::Frx, K::Alpha(0), K::T] },
    FxInfo { id: "spacing_in", name_es: "Letras que se juntan", category: Category::Rotulo, summary_es: "Las letras empiezan separadas y se juntan.",
        params: &[p("spacing", "Separación", 2.0, 100.0, 30.0, "px"), p("speed_ms", "Velocidad", 100.0, 3000.0, 520.0, "ms")], adds: &[K::Fsp, K::Alpha(0), K::T] },
    FxInfo { id: "wipe_reveal", name_es: "Revelar con barrido", category: Category::Rotulo, summary_es: "Se descubre de izquierda a derecha.",
        params: &[p("speed_ms", "Velocidad", 100.0, 4000.0, 500.0, "ms")], adds: &[K::Clip, K::T] },
    FxInfo { id: "shake", name_es: "Temblor", category: Category::Rotulo, summary_es: "Vibra de forma continua.",
        params: &[p("amount", "Intensidad", 0.2, 15.0, 2.0, "°"), p("rate_ms", "Ritmo", 20.0, 300.0, 60.0, "ms")], adds: &[K::Frz, K::T] },
    FxInfo { id: "pulse", name_es: "Latido", category: Category::Rotulo, summary_es: "Late agrandándose y encogiéndose.",
        params: &[p("scale", "Escala", 101.0, 200.0, 110.0, "%"), PERIOD_MS], adds: &[K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "flicker", name_es: "Parpadeo", category: Category::Rotulo, summary_es: "Parpadea con un patrón irregular.",
        params: &[p("low_alpha", "Transparencia", 16.0, 255.0, 144.0, ""), p("rate_ms", "Ritmo", 30.0, 600.0, 80.0, "ms")], adds: &[K::Alpha(0), K::T] },
    FxInfo { id: "glow", name_es: "Resplandor pulsante", category: Category::Rotulo, summary_es: "Contorno que brilla y se apaga.",
        params: &[p("bord", "Contorno", 0.0, 15.0, 4.0, "px"), PERIOD_MS], adds: &[K::Bord, K::Color(3), K::Blur, K::Alpha(3), K::T] },
    FxInfo { id: "rainbow", name_es: "Arcoíris", category: Category::Rotulo, summary_es: "Recorre los colores del arcoíris.",
        params: &[p("period_ms", "Vuelta completa", 600.0, 10000.0, 2400.0, "ms")], adds: &[K::Color(1), K::T] },
    FxInfo { id: "ken_burns", name_es: "Zoom lento", category: Category::Rotulo, summary_es: "Acerca o aleja suavemente todo el rato.",
        params: &[p("zoom", "Escala final", 70.0, 140.0, 108.0, "%")], adds: &[K::T] },
    // ---- Per-character text (5)
    FxInfo { id: "typewriter", name_es: "Máquina de escribir", category: Category::Texto, summary_es: "Las letras aparecen una a una.",
        params: &[STEP, p("start_ms", "Empezar tras", 0.0, 5000.0, 0.0, "ms"), UNIT], adds: &[K::Alpha(0), K::T] },
    FxInfo { id: "char_fade", name_es: "Aparición escalonada", category: Category::Texto, summary_es: "Cada letra se desvanece con retardo.",
        params: &[STEP, p("fade_ms", "Duración del fundido", 50.0, 1500.0, 250.0, "ms"), UNIT], adds: &[K::Alpha(0), K::T] },
    FxInfo { id: "char_pop", name_es: "Letras que saltan", category: Category::Texto, summary_es: "Cada letra da un salto de escala.",
        params: &[STEP, p("scale", "Escala", 105.0, 250.0, 130.0, "%"), p("pop_ms", "Duración", 60.0, 800.0, 240.0, "ms"), UNIT], adds: &[K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "wave", name_es: "Ola", category: Category::Texto, summary_es: "Una ola recorre las letras.",
        params: &[p("amount", "Altura", 5.0, 100.0, 25.0, "%"), p("period_ms", "Periodo", 300.0, 6000.0, 1200.0, "ms"), p("delay_ms", "Desfase por letra", 10.0, 400.0, 70.0, "ms"), UNIT],
        adds: &[K::Fscy, K::T] },
    FxInfo { id: "char_drop", name_es: "Letras que caen", category: Category::Texto, summary_es: "Cada letra cae a su sitio.",
        params: &[STEP, p("drop_ms", "Duración", 60.0, 1000.0, 200.0, "ms"), UNIT], adds: &[K::Fscy, K::T] },
    // ---- Karaoke (6)
    FxInfo { id: "k_fill", name_es: "Relleno clásico", category: Category::Karaoke, summary_es: "Relleno de color sílaba a sílaba (\\kf).",
        params: &[UNIT, KEEP], adds: &[K::K] },
    FxInfo { id: "k_outline", name_es: "Relleno de contorno", category: Category::Karaoke, summary_es: "El contorno cambia al cantar (\\ko).",
        params: &[UNIT, KEEP], adds: &[K::K] },
    FxInfo { id: "k_flash", name_es: "Destello de color", category: Category::Karaoke, summary_es: "Cada sílaba destella con un color.",
        params: &[UNIT, KEEP, p("flash_ms", "Duración del destello", 40.0, 600.0, 160.0, "ms")], adds: &[K::K, K::Color(1), K::T] },
    FxInfo { id: "k_bounce", name_es: "Salto por sílaba", category: Category::Karaoke, summary_es: "Cada sílaba salta al cantarse.",
        params: &[UNIT, KEEP, p("scale", "Alto del salto", 105.0, 200.0, 125.0, "%")], adds: &[K::K, K::Fscy, K::Fry, K::T] },
    FxInfo { id: "k_pop", name_es: "Pop por sílaba", category: Category::Karaoke, summary_es: "Cada sílaba crece un instante.",
        params: &[UNIT, KEEP, p("scale", "Escala", 105.0, 200.0, 125.0, "%")], adds: &[K::K, K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "k_glow", name_es: "Resplandor por sílaba", category: Category::Karaoke, summary_es: "Cada sílaba brilla al cantarse.",
        params: &[UNIT, KEEP, p("blur", "Brillo", 1.0, 20.0, 4.0, "")], adds: &[K::K, K::Blur, K::Color(3), K::T] },
    // ---- Karaoke presets (6): the single karaoke effects combined; they respect the \k timing of the line by default
    FxInfo { id: "kp_pop_fill", name_es: "Relleno con pop", category: Category::Karaoke, summary_es: "Relleno clásico y cada sílaba crece un instante.",
        params: &[UNIT, KEEP_ON, K_SCALE], adds: &[K::K, K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "kp_neon", name_es: "Neón", category: Category::Karaoke, summary_es: "Relleno clásico con resplandor en cada sílaba.",
        params: &[UNIT, KEEP_ON, K_BLUR], adds: &[K::K, K::Blur, K::Color(3), K::T] },
    FxInfo { id: "kp_bounce_fill", name_es: "Relleno con rebote", category: Category::Karaoke, summary_es: "Relleno clásico y cada sílaba salta al cantarse.",
        params: &[UNIT, KEEP_ON, K_SCALE], adds: &[K::K, K::Fscy, K::Fry, K::T] },
    FxInfo { id: "kp_flash_pop", name_es: "Destello con pop", category: Category::Karaoke, summary_es: "Cada sílaba destella y crece un instante.",
        params: &[UNIT, KEEP_ON, K_SCALE, K_FLASH], adds: &[K::K, K::Color(1), K::Fscx, K::Fscy, K::T] },
    FxInfo { id: "kp_full", name_es: "Completo", category: Category::Karaoke, summary_es: "Relleno clásico, pop y resplandor en cada sílaba.",
        params: &[UNIT, KEEP_ON, K_SCALE, K_BLUR], adds: &[K::K, K::Fscx, K::Fscy, K::Blur, K::Color(3), K::T] },
    FxInfo { id: "kp_party", name_es: "Fiesta", category: Category::Karaoke, summary_es: "Destello, rebote y resplandor en cada sílaba.",
        params: &[UNIT, KEEP_ON, K_SCALE, K_BLUR, K_FLASH], adds: &[K::K, K::Color(1), K::Fscy, K::Fry, K::Blur, K::Color(3), K::T] },
    // ---- Periodic movement (4): these generate several lines
    FxInfo { id: "move_every", name_es: "Mover cada N segundos", category: Category::Movimiento, summary_es: "Va y vuelve cada cierto tiempo.",
        params: &[PERIOD_S, p("dx", "Desplazamiento X", -1000.0, 1000.0, 60.0, "px"), p("dy", "Desplazamiento Y", -1000.0, 1000.0, 0.0, "px"),
            MOVE_START, MOVE_STOP, MOVE_HOLD, MOVE_EASE, MOVE_ONE_WAY], adds: &[K::Move, K::Pos] },
    FxInfo { id: "bob", name_es: "Flotar", category: Category::Movimiento, summary_es: "Sube y baja suavemente.",
        params: &[p("amp", "Altura", 1.0, 200.0, 12.0, "px"), p("period_s", "Periodo", 0.4, 8.0, 2.0, "s"), MOVE_START, MOVE_STOP], adds: &[K::Move, K::Pos] },
    FxInfo { id: "sway", name_es: "Balanceo", category: Category::Movimiento, summary_es: "Se balancea de lado a lado y se inclina.",
        params: &[p("amp", "Amplitud", 1.0, 300.0, 20.0, "px"), p("rot", "Inclinación", 0.0, 30.0, 4.0, "°"), p("period_s", "Periodo", 0.4, 8.0, 2.4, "s"), MOVE_START, MOVE_STOP], adds: &[K::Move, K::Pos, K::Frz, K::T] },
    FxInfo { id: "circle", name_es: "Órbita", category: Category::Movimiento, summary_es: "Describe un círculo.",
        params: &[p("radius", "Radio", 5.0, 300.0, 40.0, "px"), p("period_s", "Vuelta completa", 1.0, 10.0, 3.0, "s"), MOVE_START, MOVE_STOP, MOVE_REVERSE], adds: &[K::Move, K::Pos] },
];

/// All effects, with unique and stable identifiers.
pub fn catalog() -> &'static [FxInfo] {
    CATALOG
}

/// Looks up an effect by identifier.
pub fn info(id: &str) -> Option<&'static FxInfo> {
    CATALOG.iter().find(|f| f.id == id)
}

/// Context and parameters of one application.
#[derive(Debug, Clone, PartialEq)]
pub struct FxParams {
    /// `PlayRes` of the script.
    pub resolution: (f32, f32),
    /// Current anchor point of the line (its `\pos` or its style's).
    pub anchor: (f32, f32),
    pub alignment: u8,
    pub font_size: f32,
    /// Approximate text box `(left, top, right, bottom)` in script coordinates.
    pub bbox: (f32, f32, f32, f32),
    /// Duration of the line in milliseconds.
    pub duration_ms: i32,
    pub values: BTreeMap<String, f32>,
    pub colors: BTreeMap<String, AssColor>,
}

impl Default for FxParams {
    fn default() -> Self {
        Self {
            resolution: (1920.0, 1080.0),
            anchor: (960.0, 980.0),
            alignment: 2,
            font_size: 60.0,
            bbox: (700.0, 920.0, 1220.0, 1000.0),
            duration_ms: 4000,
            values: BTreeMap::new(),
            colors: BTreeMap::new(),
        }
    }
}

/// Result: one line (tag effects) or several (periodic movement).
#[derive(Debug, Clone, PartialEq)]
pub struct FxOutput {
    pub lines: Vec<SubtitleLine>,
}

struct Ps<'a> {
    p: &'a FxParams,
    info: &'static FxInfo,
}

impl Ps<'_> {
    fn get(&self, key: &str) -> f32 {
        let spec = self.info.params.iter().find(|s| s.key == key);
        let default = spec.map(|s| s.default).unwrap_or(0.0);
        let value = self.p.values.get(key).copied().unwrap_or(default);
        match spec {
            Some(s) => value.clamp(s.min, s.max),
            None => value,
        }
    }

    fn ms(&self, key: &str) -> i32 {
        self.get(key).round() as i32
    }

    fn color(&self, key: &str, default: AssColor) -> AssColor {
        self.p.colors.get(key).copied().unwrap_or(default)
    }
}

/// Maximum number of `\t` tags an effect adds to a line.
const MAX_T: usize = 120;

fn t_tag(t1: i32, t2: i32, tags: Vec<Tag>) -> Item {
    Item::new(Tag::T { t1: Some(t1), t2: Some(t2), accel: None, tags: tags.into_iter().map(Item::new).collect() })
}

/// Adds a `\t` clipped to `[0, dur]`; does nothing if it starts outside that range.
fn push_t(items: &mut Vec<Item>, t1: i32, t2: i32, dur: i32, tags: Vec<Tag>) {
    if t1 >= dur || t1 < 0 {
        return;
    }
    let t2 = t2.clamp(t1, dur);
    items.push(t_tag(t1, t2, tags));
}

fn base_num(line: &Line, kind: TagKind, default: f32) -> f32 {
    match line.get(kind) {
        Some(Tag::Fscx(v) | Tag::Fscy(v) | Tag::Fsp(v) | Tag::Blur(v) | Tag::Bord(v) | Tag::Frz(v) | Tag::Frx(v)) => *v,
        _ => default,
    }
}

fn marker_of(line: &SubtitleLine) -> Option<&str> {
    line.effect.strip_prefix(MARKER_PREFIX)
}

/// Removes from the initial block what the effect `id` controls (and the `\t`, `\k` and inline blocks of
/// the effects that generate them). A `\move` is replaced by `\pos` at its destination.
pub fn remove_fx(id: &str, text: &str) -> String {
    let Some(info) = info(id) else { return text.to_owned() };
    let mut line = parse(text);
    if matches!(info.category, Category::Texto | Category::Karaoke) {
        // These effects flattened the text: what remains is the initial block without theirs, plus plain text.
        let body = line.plain_ass();
        let mut items: Vec<Item> = line.leading().cloned().unwrap_or_default();
        items.retain(|i| !info.adds.contains(&i.tag.kind()));
        return render_flat(items, &body);
    }
    // A \move from a sliding effect: the real position is the destination (in) or the origin (out).
    if let Some(Tag::Move { x1, y1, x2, y2, .. }) = line.get(TagKind::Move).cloned() {
        let (x, y) = if id == "slide_out" { (x1, y1) } else { (x2, y2) };
        let _ = (x2, y2);
        line.set(Tag::Pos(x, y));
    }
    if let Some(Piece::Tags(items)) = line.pieces.first_mut() {
        items.retain(|i| i.tag.kind() == TagKind::Pos || !info.adds.contains(&i.tag.kind()));
        if items.is_empty() {
            line.pieces.remove(0);
        }
    }
    line.render()
}

/// Removes animated content in general: `\t`, `\fad`, `\fade`, `\k*` from the initial block, and the inline blocks
/// that contain only animation tags. It does not touch the rest of the user's own tags.
pub fn strip_fx(text: &str) -> String {
    let line = parse(text);
    let animated = |kind: TagKind| matches!(kind, TagKind::T | TagKind::Fad | TagKind::Fade | TagKind::K);
    let mut pieces: Vec<Piece> = Vec::new();
    for (index, piece) in line.pieces.into_iter().enumerate() {
        match piece {
            Piece::Tags(mut items) => {
                items.retain(|i| !animated(i.tag.kind()));
                // Inline blocks left with only transparency or scale from an effect are discarded.
                let only_fx = index > 0
                    && items.iter().all(|i| {
                        matches!(
                            i.tag.kind(),
                            TagKind::Alpha(_) | TagKind::Fscx | TagKind::Fscy | TagKind::Fry | TagKind::Frz | TagKind::Blur | TagKind::Color(_)
                        )
                    });
                if index > 0 && (items.is_empty() || only_fx) {
                    continue;
                }
                if !items.is_empty() {
                    pieces.push(Piece::Tags(items));
                }
            }
            text @ Piece::Text(_) => pieces.push(text),
        }
    }
    Line { pieces }.render()
}

fn render_flat(items: Vec<Item>, body: &str) -> String {
    let mut out = String::new();
    if !items.is_empty() {
        out.push('{');
        for item in &items {
            out.push_str(&item.text());
        }
        out.push('}');
    }
    out.push_str(body);
    out
}

/// Duration (centiseconds) of each syllable: proportional to its character count, summing
/// exactly `total_cs` (remainders go to the largest fractions).
fn split_cs(sylls: &[String], total_cs: i32) -> Vec<i32> {
    let weight = |s: &str| s.replace("\\N", "").replace("\\n", "").replace("\\h", "").chars().filter(|c| !c.is_whitespace()).count().max(1) as f64;
    let weights: Vec<f64> = sylls.iter().map(|s| weight(s)).collect();
    let sum: f64 = weights.iter().sum();
    let exact: Vec<f64> = weights.iter().map(|w| w / sum * total_cs as f64).collect();
    let mut out: Vec<i32> = exact.iter().map(|v| v.floor() as i32).collect();
    let mut left = total_cs - out.iter().sum::<i32>();
    let mut order: Vec<usize> = (0..exact.len()).collect();
    order.sort_by(|a, b| (exact[*b] - exact[*b].floor()).partial_cmp(&(exact[*a] - exact[*a].floor())).unwrap_or(std::cmp::Ordering::Equal));
    for i in order {
        if left <= 0 {
            break;
        }
        out[i] += 1;
        left -= 1;
    }
    out
}

fn unit_of(v: f32) -> SyllableUnit {
    match v.round() as i32 {
        1 => SyllableUnit::Word,
        2 => SyllableUnit::Manual,
        _ => SyllableUnit::Char,
    }
}

/// One start time `ti` per syllable at a fixed step (spaces take no time).
fn char_times(sylls: &[String], start: i32, step: i32) -> Vec<i32> {
    let mut t = start;
    let mut out = Vec::new();
    for s in sylls {
        out.push(t);
        if s.chars().any(|c| !c.is_whitespace()) {
            t += step;
        }
    }
    out
}

fn color_cycle() -> [AssColor; 6] {
    [
        AssColor::rgb(255, 0, 0),
        AssColor::rgb(255, 200, 0),
        AssColor::rgb(0, 220, 60),
        AssColor::rgb(0, 220, 230),
        AssColor::rgb(40, 90, 255),
        AssColor::rgb(200, 0, 255),
    ]
}

/// Number of repetitions that fit without exceeding `MAX_T` tags (each repetition uses `per` `\t`).
fn cycles(dur: i32, period: i32, per: usize) -> i32 {
    let wanted = (dur as f32 / period.max(1) as f32).ceil() as i32;
    wanted.min((MAX_T / per.max(1)) as i32).max(1)
}

/// Applies effect `id` to `line`. Starts from the text without the previous effect that left its mark.
pub fn apply(id: &str, line: &SubtitleLine, params: &FxParams) -> Result<FxOutput> {
    let info = info(id).ok_or_else(|| error(format!("Efecto desconocido: {id}")))?;
    let ps = Ps { p: params, info };
    // Capped at 24 h: an absurd duration must not overflow the millisecond sums.
    let dur = params.duration_ms.clamp(1, 86_400_000);
    // If the line already had a SnapCue effect, remove it first (effects do not stack).
    let mut text = line.text.clone();
    if let Some(previous) = marker_of(line) {
        text = remove_fx(previous, &text);
    }
    let mut out_line = line.clone();
    out_line.text = text.clone();
    if line.effect.is_empty() || marker_of(line).is_some() {
        out_line.effect = format!("{MARKER_PREFIX}{id}");
    }
    let parsed = parse(&text);
    if parsed.plain_text().trim().is_empty() && info.category != Category::Rotulo {
        return Ok(FxOutput { lines: vec![out_line] });
    }
    match info.category {
        Category::Rotulo => {
            out_line.text = rotulo(id, parsed, &ps, dur);
            Ok(FxOutput { lines: vec![out_line] })
        }
        Category::Texto | Category::Karaoke => {
            out_line.text = por_texto(id, &parsed, &ps, dur);
            Ok(FxOutput { lines: vec![out_line] })
        }
        Category::Movimiento => Ok(FxOutput { lines: movimiento(id, &out_line, &parsed, &ps, dur) }),
    }
}

fn rotulo(id: &str, mut line: Line, ps: &Ps, dur: i32) -> String {
    // Input tags are appended to the end of the initial block; first, what the
    // effect controls is removed (leaving the rest of the user's tags alone).
    let adds = ps.info.adds;
    let (ax, ay) = match line.get(TagKind::Pos) {
        Some(Tag::Pos(x, y)) => (*x, *y),
        _ => ps.p.anchor,
    };
    let base_blur = base_num(&line, TagKind::Blur, 0.0);
    let base_fsp = base_num(&line, TagKind::Fsp, 0.0);
    let base_sx = base_num(&line, TagKind::Fscx, 100.0);
    let base_sy = base_num(&line, TagKind::Fscy, 100.0);
    let base_frz = base_num(&line, TagKind::Frz, 0.0);
    for kind in adds {
        if *kind != TagKind::T {
            line.remove(*kind);
        }
    }
    // The \t tags of the effect's earlier passes are removed: here only if the initial block carries them.
    if let Some(Piece::Tags(items)) = line.pieces.first_mut() {
        if adds.contains(&TagKind::T) {
            items.retain(|i| i.tag.kind() != TagKind::T);
        }
    }
    let mut add: Vec<Item> = Vec::new();
    match id {
        "fade" => {
            line.set(Tag::Fad(ps.ms("in_ms"), ps.ms("out_ms")));
        }
        "pop_in" => {
            let speed = ps.ms("speed_ms");
            let over = ps.get("overshoot");
            let split = (speed as f32 * 0.57) as i32;
            add.push(Item::new(Tag::Fscx(0.0)));
            add.push(Item::new(Tag::Fscy(0.0)));
            push_t(&mut add, 0, split, dur, vec![Tag::Fscx(base_sx * over / 100.0), Tag::Fscy(base_sy * over / 100.0)]);
            push_t(&mut add, split, speed, dur, vec![Tag::Fscx(base_sx), Tag::Fscy(base_sy)]);
        }
        "slide_in" | "slide_out" => {
            let d = ps.get("distance");
            let (dx, dy) = match ps.get("direction").round() as i32 {
                1 => (d, 0.0),
                2 => (0.0, -d),
                3 => (0.0, d),
                _ => (-d, 0.0),
            };
            let speed = ps.ms("speed_ms").min(dur);
            let tag = if id == "slide_in" {
                Tag::Move { x1: ax + dx, y1: ay + dy, x2: ax, y2: ay, t: Some((0, speed)) }
            } else {
                Tag::Move { x1: ax, y1: ay, x2: ax + dx, y2: ay + dy, t: Some(((dur - speed).max(0), dur)) }
            };
            line.set(tag);
        }
        "blur_in" => {
            add.push(Item::new(Tag::Blur(ps.get("blur"))));
            add.push(Item::new(Tag::Alpha(0, 0xFF)));
            push_t(&mut add, 0, ps.ms("speed_ms"), dur, vec![Tag::Blur(base_blur), Tag::Alpha(0, 0)]);
        }
        "spin_in" => {
            add.push(Item::new(Tag::Frz(base_frz + 360.0 * ps.get("turns"))));
            add.push(Item::new(Tag::Fscx(0.0)));
            add.push(Item::new(Tag::Fscy(0.0)));
            push_t(&mut add, 0, ps.ms("speed_ms"), dur, vec![Tag::Frz(base_frz), Tag::Fscx(base_sx), Tag::Fscy(base_sy)]);
        }
        "flip_in" => {
            add.push(Item::new(Tag::Frx(ps.get("angle"))));
            add.push(Item::new(Tag::Alpha(0, 0xFF)));
            push_t(&mut add, 0, ps.ms("speed_ms"), dur, vec![Tag::Frx(0.0), Tag::Alpha(0, 0)]);
        }
        "spacing_in" => {
            add.push(Item::new(Tag::Fsp(ps.get("spacing"))));
            add.push(Item::new(Tag::Alpha(0, 0xFF)));
            push_t(&mut add, 0, ps.ms("speed_ms"), dur, vec![Tag::Fsp(base_fsp), Tag::Alpha(0, 0)]);
        }
        "wipe_reveal" => {
            let (l, t, r, b) = ps.p.bbox;
            let pad = ps.p.font_size * 0.15;
            let (l, t, r, b) = (l - pad, t - pad, r + pad, b + pad);
            line.set(Tag::Clip { inverse: false, shape: crate::asstags::ClipShape::Rect(l.round(), t.round(), l.round(), b.round()), scale: None });
            let rect = Tag::Clip { inverse: false, shape: crate::asstags::ClipShape::Rect(l.round(), t.round(), r.round(), b.round()), scale: None };
            push_t(&mut add, 0, ps.ms("speed_ms"), dur, vec![rect]);
        }
        "shake" => {
            let amount = ps.get("amount");
            let mut rate = ps.ms("rate_ms");
            let wanted = dur / rate.max(1);
            if wanted as usize > MAX_T {
                rate = dur / MAX_T as i32 + 1;
            }
            let mut t = 0;
            let mut sign = 1.0;
            while t < dur {
                push_t(&mut add, t, t + rate, dur, vec![Tag::Frz(base_frz + sign * amount)]);
                sign = -sign;
                t += rate;
            }
        }
        "pulse" => {
            let (s, period) = (ps.get("scale"), ps.ms("period_ms"));
            let n = cycles(dur, period, 2);
            let period = if n as f32 * period as f32 + 1.0 < dur as f32 { dur / n + 1 } else { period };
            for k in 0..n {
                let t0 = k * period;
                push_t(&mut add, t0, t0 + period / 2, dur, vec![Tag::Fscx(base_sx * s / 100.0), Tag::Fscy(base_sy * s / 100.0)]);
                push_t(&mut add, t0 + period / 2, t0 + period, dur, vec![Tag::Fscx(base_sx), Tag::Fscy(base_sy)]);
            }
        }
        "flicker" => {
            let low = ps.get("low_alpha").round() as u8;
            let mut rate = ps.ms("rate_ms");
            if (dur / rate.max(1)) as usize > MAX_T {
                rate = dur / MAX_T as i32 + 1;
            }
            // Irregular deterministic pattern (multiples of 1, 2 and 3 beats).
            let pattern = [1, 2, 1, 3, 1, 1, 2];
            let (mut t, mut i, mut dim) = (rate, 0usize, true);
            while t < dur {
                push_t(&mut add, t, t + 1, dur, vec![Tag::Alpha(0, if dim { low } else { 0 })]);
                t += rate * pattern[i % pattern.len()];
                i += 1;
                dim = !dim;
            }
            if !dim {
                push_t(&mut add, dur.saturating_sub(1), dur, dur, vec![Tag::Alpha(0, 0)]);
            }
        }
        "glow" => {
            let period = ps.ms("period_ms");
            let color = ps.color("color", AssColor::rgb(60, 160, 255));
            line.set(Tag::Bord(ps.get("bord").max(0.5)));
            line.set(Tag::Color(3, color));
            line.set(Tag::Blur(1.0));
            let n = cycles(dur, period, 2);
            let period = if n as f32 * period as f32 + 1.0 < dur as f32 { dur / n + 1 } else { period };
            for k in 0..n {
                let t0 = k * period;
                push_t(&mut add, t0, t0 + period / 2, dur, vec![Tag::Blur(8.0), Tag::Alpha(3, 0)]);
                push_t(&mut add, t0 + period / 2, t0 + period, dur, vec![Tag::Blur(1.0), Tag::Alpha(3, 0x60)]);
            }
            add.insert(0, Item::new(Tag::Alpha(3, 0x60)));
        }
        "rainbow" => {
            let period = ps.ms("period_ms");
            let colors = color_cycle();
            line.set(Tag::Color(1, colors[0]));
            let seg = (period / 6).max(1);
            let total = cycles(dur, period, 6);
            let mut count = 0;
            'outer: for cycle in 0..total {
                for (i, _) in colors.iter().enumerate() {
                    let t0 = cycle * period + i as i32 * seg;
                    if t0 >= dur || count >= MAX_T {
                        break 'outer;
                    }
                    push_t(&mut add, t0, t0 + seg, dur, vec![Tag::Color(1, colors[(i + 1) % 6])]);
                    count += 1;
                }
            }
        }
        "ken_burns" => {
            let z = ps.get("zoom");
            push_t(&mut add, 0, dur, dur, vec![Tag::Fscx(base_sx * z / 100.0), Tag::Fscy(base_sy * z / 100.0)]);
        }
        _ => {}
    }
    if !add.is_empty() {
        // Initial tags (not \t) are added with `set` to replace those of the same type.
        let mut plain: Vec<Tag> = Vec::new();
        let mut timed: Vec<Item> = Vec::new();
        for item in add {
            if matches!(item.tag, Tag::T { .. }) {
                timed.push(item);
            } else {
                plain.push(item.tag);
            }
        }
        for tag in plain {
            line.set(tag);
        }
        line.leading_mut().extend(timed);
    }
    line.render()
}

fn por_texto(id: &str, parsed: &Line, ps: &Ps, dur: i32) -> String {
    let adds = ps.info.adds;
    let body = parsed.plain_ass();
    let mut user: Vec<Item> = parsed.leading().cloned().unwrap_or_default();
    user.retain(|i| !adds.contains(&i.tag.kind()) || i.tag.kind() == TagKind::Color(1));
    let unit = unit_of(if ps.info.params.iter().any(|s| s.key == "unit") { ps.get("unit") } else { 0.0 });
    // With "respect the existing \k", syllables and their durations come from the \k tags themselves.
    let mut kept: Option<Vec<i32>> = None;
    let mut sylls = split_syllables(&body, unit);
    if ps.info.params.iter().any(|s| s.key == "keep_timing") && ps.get("keep_timing") >= 1.0 {
        if let Some((texts, cs)) = existing_syllables(parsed) {
            sylls = texts;
            kept = Some(cs);
        }
    }
    if sylls.is_empty() {
        return parsed.render();
    }
    let sx = base_num(parsed, TagKind::Fscx, 100.0);
    let sy = base_num(parsed, TagKind::Fscy, 100.0);
    let mut out = String::new();
    if !user.is_empty() {
        out.push('{');
        for item in &user {
            out.push_str(&item.text());
        }
        out.push('}');
    }
    let block = |tags: Vec<Item>| -> String { format!("{{{}}}", tags.iter().map(Item::text).collect::<String>()) };
    match id {
        "typewriter" | "char_fade" | "char_pop" | "char_drop" => {
            let step = ps.ms("step_ms");
            let start = if id == "typewriter" { ps.ms("start_ms") } else { 0 };
            // With many letters, the step is shortened so that it fits in the line.
            let count = sylls.iter().filter(|s| s.chars().any(|c| !c.is_whitespace())).count() as i32;
            let step = if start + step * count > dur { ((dur - start).max(count) / count.max(1)).max(1) } else { step };
            let times = char_times(&sylls, start, step);
            for (s, ti) in sylls.iter().zip(&times) {
                let ti = (*ti).min(dur - 1).max(0);
                let mut tags: Vec<Item> = Vec::new();
                match id {
                    "typewriter" => {
                        tags.push(Item::new(Tag::Alpha(0, 0xFF)));
                        push_t(&mut tags, ti, ti + 1, dur, vec![Tag::Alpha(0, 0)]);
                    }
                    "char_fade" => {
                        tags.push(Item::new(Tag::Alpha(0, 0xFF)));
                        push_t(&mut tags, ti, ti + ps.ms("fade_ms"), dur, vec![Tag::Alpha(0, 0)]);
                    }
                    "char_pop" => {
                        let (pop, scale) = (ps.ms("pop_ms"), ps.get("scale"));
                        push_t(&mut tags, ti, ti + pop / 2, dur, vec![Tag::Fscx(sx * scale / 100.0), Tag::Fscy(sy * scale / 100.0)]);
                        push_t(&mut tags, ti + pop / 2, ti + pop, dur, vec![Tag::Fscx(sx), Tag::Fscy(sy)]);
                        tags.insert(0, Item::new(Tag::Fscx(sx)));
                        tags.insert(1, Item::new(Tag::Fscy(sy)));
                    }
                    _ => {
                        tags.push(Item::new(Tag::Fscy(0.0)));
                        push_t(&mut tags, ti, ti + ps.ms("drop_ms"), dur, vec![Tag::Fscy(sy)]);
                    }
                }
                out.push_str(&block(tags));
                out.push_str(s);
            }
        }
        "wave" => {
            let (amount, period, delay) = (ps.get("amount"), ps.ms("period_ms"), ps.ms("delay_ms"));
            let n = sylls.len() as i32;
            let per_char = ((MAX_T as i32 * 2) / n.max(1) / 2).max(1); // maximum cycles per letter (2 \t per cycle)
            let cycles_wanted = (dur as f32 / period.max(1) as f32).ceil() as i32;
            let cycles_used = cycles_wanted.min(per_char).max(1);
            let period = if cycles_used < cycles_wanted { dur / cycles_used + 1 } else { period };
            for (i, s) in sylls.iter().enumerate() {
                let d0 = i as i32 * delay;
                let mut tags: Vec<Item> = Vec::new();
                for c in 0..cycles_used {
                    let t0 = d0 + c * period;
                    push_t(&mut tags, t0, t0 + period / 2, dur, vec![Tag::Fscy(sy * (100.0 + amount) / 100.0)]);
                    push_t(&mut tags, t0 + period / 2, t0 + period, dur, vec![Tag::Fscy(sy)]);
                }
                out.push_str(&block(tags));
                out.push_str(s);
            }
        }
        // ---- karaoke
        _ => {
            let total_cs = (dur / 10).max(sylls.len() as i32);
            let mut durations = split_cs(&sylls, total_cs);
            if let Some(existing) = kept {
                durations = existing;
            }
            let mut ts = 0i32;
            let (base, parts) = karaoke_recipe(id);
            for (s, cs) in sylls.iter().zip(&durations) {
                let t0 = ts.min(dur - 1).max(0);
                let mut tags: Vec<Item> = vec![Item::new(Tag::K { kind: base, cs: *cs })];
                for part in parts {
                    match part {
                        KPart::Flash => {
                            let flash = ps.ms("flash_ms");
                            let color = ps.color("color", AssColor::rgb(255, 230, 80));
                            let base_color = match parsed.get(TagKind::Color(1)) {
                                Some(Tag::Color(_, c)) => *c,
                                _ => AssColor::WHITE,
                            };
                            push_t(&mut tags, t0, t0 + flash / 2, dur, vec![Tag::Color(1, color)]);
                            push_t(&mut tags, t0 + flash / 2, t0 + flash, dur, vec![Tag::Color(1, base_color)]);
                        }
                        KPart::Bounce => {
                            let scale = ps.get("scale");
                            push_t(&mut tags, t0, t0 + 100, dur, vec![Tag::Fscy(sy * scale / 100.0), Tag::Fry(-6.0)]);
                            push_t(&mut tags, t0 + 100, t0 + 220, dur, vec![Tag::Fscy(sy), Tag::Fry(0.0)]);
                        }
                        KPart::Pop => {
                            let scale = ps.get("scale");
                            push_t(&mut tags, t0, t0 + 90, dur, vec![Tag::Fscx(sx * scale / 100.0), Tag::Fscy(sy * scale / 100.0)]);
                            push_t(&mut tags, t0 + 90, t0 + 200, dur, vec![Tag::Fscx(sx), Tag::Fscy(sy)]);
                        }
                        KPart::Glow => {
                            let color = ps.color("color", AssColor::rgb(255, 255, 140));
                            push_t(&mut tags, t0, t0 + 120, dur, vec![Tag::Blur(ps.get("blur")), Tag::Color(3, color)]);
                            push_t(&mut tags, t0 + 120, t0 + 300, dur, vec![Tag::Blur(0.0)]);
                        }
                    }
                }
                out.push_str(&block(tags));
                out.push_str(s);
                ts += cs * 10;
            }
        }
    }
    out
}

/// What one syllable of a karaoke effect does besides the `\k` tag.
#[derive(Clone, Copy, PartialEq)]
enum KPart {
    Flash,
    Bounce,
    Pop,
    Glow,
}

/// The `\k` kind and the extra animations of each karaoke effect (single effects and presets alike).
fn karaoke_recipe(id: &str) -> (KKind, &'static [KPart]) {
    match id {
        "k_fill" => (KKind::Kf, &[]),
        "k_outline" => (KKind::Ko, &[]),
        "k_flash" => (KKind::K, &[KPart::Flash]),
        "k_bounce" => (KKind::K, &[KPart::Bounce]),
        "k_pop" => (KKind::K, &[KPart::Pop]),
        "kp_pop_fill" => (KKind::Kf, &[KPart::Pop]),
        "kp_neon" => (KKind::Kf, &[KPart::Glow]),
        "kp_bounce_fill" => (KKind::Kf, &[KPart::Bounce]),
        "kp_flash_pop" => (KKind::K, &[KPart::Flash, KPart::Pop]),
        "kp_full" => (KKind::Kf, &[KPart::Pop, KPart::Glow]),
        "kp_party" => (KKind::K, &[KPart::Flash, KPart::Bounce, KPart::Glow]),
        _ => (KKind::K, &[KPart::Glow]), // k_glow
    }
}

/// Syllables and durations (cs) that the line's `\k` tags already carry: each `\k` opens a syllable with the text that follows it.
fn existing_syllables(parsed: &Line) -> Option<(Vec<String>, Vec<i32>)> {
    let mut texts: Vec<String> = Vec::new();
    let mut durations: Vec<i32> = Vec::new();
    for piece in &parsed.pieces {
        match piece {
            Piece::Tags(items) => {
                for item in items {
                    if let Tag::K { cs, .. } = item.tag {
                        texts.push(String::new());
                        durations.push(cs);
                    }
                }
            }
            Piece::Text(text) => {
                if let Some(last) = texts.last_mut() {
                    last.push_str(text);
                }
            }
        }
    }
    (!texts.is_empty() && texts.iter().all(|s| !s.is_empty())).then_some((texts, durations))
}

fn movimiento(id: &str, line: &SubtitleLine, parsed: &Line, ps: &Ps, dur: i32) -> Vec<SubtitleLine> {
    let (ax, ay) = match parsed.get(TagKind::Pos) {
        Some(Tag::Pos(x, y)) => (*x, *y),
        _ => match parsed.get(TagKind::Move) {
            Some(Tag::Move { x1, y1, .. }) => (*x1, *y1),
            _ => ps.p.anchor,
        },
    };
    // Segments never leave the line, even if the context duration is longer than the real one.
    let line_ms = ((line.end.0 - line.start.0) / 1000).clamp(1, i32::MAX as i64) as i32;
    let dur = dur.min(line_ms);
    // The movement happens between `motion_start` and `motion_end`; before and after, the text stays still.
    let motion_start = ps.ms("start_ms").clamp(0, dur);
    let motion_end = dur - ps.ms("stop_ms").clamp(0, dur - motion_start);
    let period_s = ps.get("period_s");
    let period_ms = period_s * 1000.0;
    let hold_ms = ps.get("hold_ms");
    let ease = ps.get("ease");
    let one_way = ps.get("one_way") >= 0.5;
    let direction = if ps.get("reverse") >= 0.5 { -1.0 } else { 1.0 };
    // `move_every` goes straight in one segment per trip, unless easing or pauses need finer steps.
    let straight = id == "move_every" && hold_ms <= 0.0 && ease <= 0.0;
    let seg_target = if straight { period_s } else { period_s / 8.0 };
    let mut seg_ms = (seg_target * 1000.0).round().max(40.0) as i32;
    // At most 300 lines: if they do not fit, the segments are lengthened.
    let motion_ms = (motion_end - motion_start).max(0);
    if motion_ms / seg_ms > 300 {
        seg_ms = motion_ms / 300 + 1;
    }
    let (dx, dy) = (ps.get("dx"), ps.get("dy"));
    let (amp, rot, radius) = (ps.get("amp"), ps.get("rot"), ps.get("radius"));
    // `t_ms` counts from the start of the movement.
    let position = |t_ms: f32| -> (f32, f32, f32) {
        let phase = direction * std::f32::consts::TAU * t_ms / period_ms.max(1.0);
        match id {
            "move_every" => {
                // Goes to (dx,dy) in one period, waits `hold_ms`, comes back, waits… (or only goes once).
                let period = period_ms.max(1.0);
                let cycle = period + hold_ms.max(0.0);
                let u = if one_way {
                    (t_ms / period).min(1.0)
                } else {
                    let k = (t_ms / cycle).floor();
                    let f = ((t_ms - k * cycle) / period).min(1.0);
                    if (k as i64) % 2 == 0 { f } else { 1.0 - f }
                };
                let smooth = u * u * (3.0 - 2.0 * u);
                let u = u + ease * (smooth - u);
                (ax + dx * u, ay + dy * u, 0.0)
            }
            "bob" => (ax, ay + amp * phase.sin(), 0.0),
            "sway" => (ax + amp * phase.sin(), ay, rot * phase.sin()),
            _ => (ax + radius * phase.sin(), ay + radius * (1.0 - phase.cos()), 0.0),
        }
    };
    let mut base = parsed.clone();
    base.remove(TagKind::Pos);
    base.remove(TagKind::Move);
    base.remove(TagKind::Frz);
    // Segment boundaries: still before, moving in steps, still after.
    let mut cuts = vec![0];
    if motion_start > 0 {
        cuts.push(motion_start);
    }
    let mut t = motion_start;
    while t < motion_end {
        t = (t + seg_ms).min(motion_end);
        cuts.push(t);
    }
    if *cuts.last().unwrap() < dur {
        cuts.push(dur);
    }
    let local = |t: i32| (t.clamp(motion_start, motion_end) - motion_start) as f32;
    let mut out = Vec::new();
    for pair in cuts.windows(2) {
        let (t, end) = (pair[0], pair[1]);
        let (x1, y1, r1) = position(local(t));
        let (x2, y2, r2) = position(local(end));
        let mut piece = base.clone();
        piece.set(Tag::Move { x1: x1.round(), y1: y1.round(), x2: x2.round(), y2: y2.round(), t: None });
        if id == "sway" {
            piece.set(Tag::Frz(r1));
            if (r2 - r1).abs() > 1e-3 {
                if let Some(Piece::Tags(items)) = piece.pieces.first_mut() {
                    push_t(items, 0, end - t, end - t, vec![Tag::Frz(r2)]);
                }
            }
        }
        let mut seg = line.clone();
        seg.start = snapcue_contracts::Time(line.start.0 + t as i64 * 1000);
        seg.end = snapcue_contracts::Time(line.start.0 + end as i64 * 1000);
        seg.text = piece.render();
        out.push(seg);
    }
    // The last line ends exactly where the original ended.
    if let Some(last) = out.last_mut() {
        last.end = line.end;
    }
    if out.is_empty() {
        out.push(line.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn line(text: &str) -> SubtitleLine {
        SubtitleLine { id: 7, start: snapcue_contracts::Time::from_ms(10_000), end: snapcue_contracts::Time::from_ms(14_000), text: text.into(), actor: "Ana".into(), layer: 3, ..SubtitleLine::default() }
    }

    fn samples() -> Vec<SubtitleLine> {
        vec![
            line("Hola mundo"),
            line("黑暗收网 正面"),
            line(r"{\an8\pos(200,100)\i1}Dos\Nlíneas con tags"),
            line(r"{\fad(100,100)\blur2}♪al destino frío que me exige rendir ♪"),
        ]
    }

    fn all_params() -> FxParams {
        FxParams::default()
    }

    /// All tags in the text (including those inside `\t`).
    fn every_tag(text: &str) -> Vec<Tag> {
        fn walk(items: &[Item], out: &mut Vec<Tag>) {
            for i in items {
                out.push(i.tag.clone());
                if let Tag::T { tags, .. } = &i.tag {
                    walk(tags, out);
                }
            }
        }
        let mut out = Vec::new();
        for piece in parse(text).pieces {
            if let Piece::Tags(items) = piece {
                walk(&items, &mut out);
            }
        }
        out
    }

    fn balanced(text: &str) -> bool {
        let (mut depth, mut ok) = (0i32, true);
        for c in text.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            ok &= (0..=1).contains(&depth);
        }
        ok && depth == 0
    }

    #[test]
    fn the_catalog_has_thirty_six_effects_with_unique_ids_and_sane_parameters() {
        let all = catalog();
        assert_eq!(all.len(), 36);
        let ids: BTreeSet<&str> = all.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), 36, "ids únicos");
        let count = |c| all.iter().filter(|f| f.category == c).count();
        assert_eq!((count(Category::Rotulo), count(Category::Texto), count(Category::Karaoke), count(Category::Movimiento)), (15, 5, 12, 4));
        for f in all {
            assert!(!f.name_es.is_empty() && !f.summary_es.is_empty(), "{}", f.id);
            let keys: BTreeSet<&str> = f.params.iter().map(|s| s.key).collect();
            assert_eq!(keys.len(), f.params.len(), "claves únicas en {}", f.id);
            for s in f.params {
                assert!(s.min <= s.default && s.default <= s.max, "{}.{}", f.id, s.key);
            }
        }
        assert!(info("pop_in").is_some() && info("no_existe").is_none());
    }

    #[test]
    fn every_effect_keeps_the_visible_text_and_produces_valid_tags() {
        let params = all_params();
        for fx in catalog() {
            for original in samples() {
                let out = apply(fx.id, &original, &params).unwrap_or_else(|e| panic!("{}: {e}", fx.id));
                assert!(!out.lines.is_empty(), "{}", fx.id);
                let original_text = parse(&original.text).plain_text();
                let joined: String = out.lines.iter().map(|l| parse(&l.text).plain_text()).collect::<Vec<_>>().join("|");
                for l in &out.lines {
                    let plain = parse(&l.text).plain_text();
                    if fx.category == Category::Movimiento {
                        assert_eq!(plain, original_text, "{} cambió el texto: {}", fx.id, l.text);
                    }
                    assert!(balanced(&l.text), "{}: llaves mal: {}", fx.id, l.text);
                    assert!(!l.text.contains("NaN") && !l.text.contains("inf"), "{}: {}", fx.id, l.text);
                    assert_eq!(parse(&l.text).render(), l.text, "{} no es estable", fx.id);
                    assert_eq!((l.actor.as_str(), l.layer, l.style.as_str()), ("Ana", 3, "Default"));
                    for tag in every_tag(&l.text) {
                        if let Tag::T { t1, t2, .. } = tag {
                            let (t1, t2) = (t1.unwrap_or(0), t2.unwrap_or(0));
                            let line_ms = ((l.end.0 - l.start.0) / 1000) as i32;
                            assert!(0 <= t1 && t1 <= t2 && t2 <= line_ms, "{}: tiempos {t1}-{t2} fuera de 0-{line_ms} en {}", fx.id, l.text);
                        }
                        assert_ne!(tag.kind(), TagKind::Unknown, "{}: etiqueta rara en {}", fx.id, l.text);
                    }
                }
                if fx.category != Category::Movimiento {
                    // The visible text is kept (except the spaces that separate manual syllables).
                    assert_eq!(joined.replace(' ', ""), original_text.replace(' ', ""), "{} cambió el texto de {:?}", fx.id, original.text);
                    assert_eq!(out.lines.len(), 1, "{}", fx.id);
                    assert!(out.lines[0].effect == format!("{MARKER_PREFIX}{}", fx.id));
                }
            }
        }
    }

    #[test]
    fn applying_twice_gives_the_same_result_and_switching_does_not_stack() {
        let params = all_params();
        for fx in catalog().iter().filter(|f| f.category != Category::Movimiento) {
            let once = apply(fx.id, &line(r"{\an8}Hola mundo"), &params).unwrap().lines.remove(0);
            let twice = apply(fx.id, &once, &params).unwrap().lines.remove(0);
            assert_eq!(once.text, twice.text, "{} apilado", fx.id);
            let switched = apply("fade", &once, &params).unwrap().lines.remove(0);
            if fx.id.starts_with("slide_") {
                // Removing a slide leaves the real position as \pos.
                assert_eq!(switched.text, r"{\an8\pos(960,980)\fad(300,300)}Hola mundo", "cambiar de {} a fade", fx.id);
            } else {
                assert_eq!(switched.text, r"{\an8\fad(300,300)}Hola mundo", "cambiar de {} a fade", fx.id);
            }
        }
    }

    #[test]
    fn removing_an_effect_restores_the_original_visible_text_and_user_tags() {
        let params = all_params();
        for fx in catalog().iter().filter(|f| f.category == Category::Rotulo) {
            let original = line(r"{\an8\pos(300,200)\i1}Hola");
            let applied = apply(fx.id, &original, &params).unwrap().lines.remove(0);
            let restored = remove_fx(fx.id, &applied.text);
            let line = parse(&restored);
            assert_eq!(line.plain_text(), "Hola", "{}", fx.id);
            assert_eq!(line.get(TagKind::An), Some(&Tag::An(8)), "{}: {restored}", fx.id);
            assert_eq!(line.get(TagKind::I), Some(&Tag::I(true)), "{}: {restored}", fx.id);
            assert_eq!(line.get(TagKind::Pos), Some(&Tag::Pos(300.0, 200.0)), "{}: {restored}", fx.id);
            assert_eq!(line.get(TagKind::Move), None, "{}: {restored}", fx.id);
        }
        // In text and karaoke, the result is plain text with the user's block.
        for id in ["typewriter", "wave", "k_fill", "k_glow"] {
            let applied = apply(id, &line(r"{\an8}Hola mundo"), &params).unwrap().lines.remove(0);
            assert_eq!(remove_fx(id, &applied.text), r"{\an8}Hola mundo", "{id}");
        }
    }

    #[test]
    fn strip_fx_removes_animation_but_keeps_the_users_own_formatting() {
        let animated = apply("typewriter", &line(r"{\an8\blur40}Hola"), &all_params()).unwrap().lines.remove(0).text;
        assert_eq!(strip_fx(&animated), r"{\an8\blur40}Hola");
        assert_eq!(strip_fx(r"{\fad(300,300)\blur40}Hola"), r"{\blur40}Hola");
        assert_eq!(strip_fx(r"{\k20}ka{\k30}ra"), "kara");
        assert_eq!(strip_fx("Sin nada"), "Sin nada");
        assert_eq!(strip_fx(r"{\i1}a{\i0}b"), r"{\i1}a{\i0}b");
    }

    #[test]
    fn recipes_match_the_catalog_table() {
        let p = all_params();
        let one = |id: &str, text: &str| apply(id, &line(text), &p).unwrap().lines.remove(0).text;
        assert_eq!(one("fade", "Hola"), r"{\fad(300,300)}Hola");
        assert_eq!(one("pop_in", "Hola"), r"{\fscx0\fscy0\t(0,148,\fscx115\fscy115)\t(148,260,\fscx100\fscy100)}Hola");
        assert_eq!(one("blur_in", "Hola"), r"{\blur20\alpha&HFF&\t(0,450,\blur0\alpha&H00&)}Hola");
        assert_eq!(one("spin_in", "Hola"), r"{\frz360\fscx0\fscy0\t(0,520,\frz0\fscx100\fscy100)}Hola");
        assert_eq!(one("flip_in", "Hola"), r"{\frx90\alpha&HFF&\t(0,420,\frx0\alpha&H00&)}Hola");
        assert_eq!(one("spacing_in", "Hola"), r"{\fsp30\alpha&HFF&\t(0,520,\fsp0\alpha&H00&)}Hola");
        assert_eq!(one("ken_burns", "Hola"), r"{\t(0,4000,\fscx108\fscy108)}Hola");
        assert_eq!(one("slide_in", r"{\pos(500,400)}Hola"), r"{\move(200,400,500,400,0,300)}Hola");
        assert_eq!(one("slide_out", r"{\pos(500,400)}Hola"), r"{\move(500,400,800,400,3700,4000)}Hola");
        assert_eq!(one("wipe_reveal", "Hola"), r"{\clip(691,911,691,1009)\t(0,500,\clip(691,911,1229,1009))}Hola");
        // For per-character and karaoke.
        assert_eq!(one("typewriter", "Hi"), r"{\alpha&HFF&\t(0,1,\alpha&H00&)}H{\alpha&HFF&\t(60,61,\alpha&H00&)}i");
        assert_eq!(one("k_fill", "ab"), r"{\kf200}a{\kf200}b");
        assert_eq!(one("k_outline", "ab"), r"{\ko200}a{\ko200}b");
        assert_eq!(one("k_pop", "ab"), r"{\k200\t(0,90,\fscx125\fscy125)\t(90,200,\fscx100\fscy100)}a{\k200\t(2000,2090,\fscx125\fscy125)\t(2090,2200,\fscx100\fscy100)}b");
        assert_eq!(one("char_drop", "a"), r"{\fscy0\t(0,200,\fscy100)}a");
    }

    #[test]
    fn karaoke_durations_sum_exactly_to_the_line_duration() {
        let p = all_params();
        for text in ["Hola mundo", "黑暗收网", "a b c", "uno dos tres cuatro cinco", r"Hola\Nmundo"] {
            for unit in [0.0, 1.0] {
                let mut params = p.clone();
                params.values.insert("unit".into(), unit);
                let out = apply("k_fill", &line(text), &params).unwrap().lines.remove(0).text;
                let total: i32 = every_tag(&out).iter().filter_map(|t| if let Tag::K { cs, .. } = t { Some(*cs) } else { None }).sum();
                assert_eq!(total, 400, "{text} unidad {unit}: {out}");
            }
        }
        let mut manual = p.clone();
        manual.values.insert("unit".into(), 2.0);
        let out = apply("k_fill", &line("ka|ra|o|ke"), &manual).unwrap().lines.remove(0).text;
        assert_eq!(parse(&out).plain_text(), "karaoke");
        assert_eq!(every_tag(&out).iter().filter(|t| matches!(t, Tag::K { .. })).count(), 4);
    }

    #[test]
    fn karaoke_can_keep_the_existing_timing() {
        let mut params = all_params();
        params.values.insert("keep_timing".into(), 1.0);
        params.values.insert("unit".into(), 2.0);
        let out = apply("k_fill", &line(r"{\k10}ka{\k90}ra"), &params).unwrap().lines.remove(0).text;
        assert_eq!(out, r"{\kf10}ka{\kf90}ra");
    }

    #[test]
    fn karaoke_presets_combine_the_single_effects_and_respect_the_timing() {
        let params = all_params();
        let text = r"{\k10}ka{\k90}ra";
        for (id, wanted) in [
            ("kp_pop_fill", vec![r"\kf10", r"\fscx", r"\fscy"]),
            ("kp_neon", vec![r"\kf10", r"\blur", r"\3c"]),
            ("kp_bounce_fill", vec![r"\kf10", r"\fry"]),
            ("kp_flash_pop", vec![r"\k10", r"\1c", r"\fscx"]),
            ("kp_full", vec![r"\kf10", r"\fscx", r"\blur"]),
            ("kp_party", vec![r"\k10", r"\1c", r"\fry", r"\blur"]),
        ] {
            let out = apply(id, &line(text), &params).unwrap().lines.remove(0).text;
            for tag in wanted {
                assert!(out.contains(tag), "{id}: missing {tag} in {out}");
            }
            assert!(out.contains("ka") && out.contains("ra"), "{id}: {out}");
            // The preset leaves nothing of itself behind when removed.
            let cleaned = remove_fx(id, &out);
            assert!(!cleaned.contains(r"\kf") && !cleaned.contains(r"\t("), "{id}: {cleaned}");
            assert_eq!(apply(id, &line(text), &params).unwrap().lines.remove(0).text, out, "{id} is deterministic");
        }
    }

    #[test]
    fn the_syllable_timing_offsets_the_per_syllable_transforms() {
        let out = apply("k_flash", &line("ab"), &all_params()).unwrap().lines.remove(0).text;
        // 2 syllables of 200 cs: the second starts at 2000 ms.
        assert!(out.contains(r"{\k200\t(2000,2080,\1c&H50E6FF&)\t(2080,2160,\1c&HFFFFFF&)}b"), "{out}");
    }

    #[test]
    fn long_lines_stay_under_the_tag_budget() {
        let mut params = all_params();
        params.duration_ms = 600_000; // 10 minutes
        for id in ["shake", "pulse", "flicker", "glow", "rainbow", "wave"] {
            let out = apply(id, &line("Hola mundo largo"), &params).unwrap().lines.remove(0);
            let timed = every_tag(&out.text).iter().filter(|t| matches!(t, Tag::T { .. })).count();
            assert!(timed <= 400, "{id}: {timed} etiquetas \\t");
        }
        let mut fast = all_params();
        fast.values.insert("step_ms".into(), 600.0);
        let long = "a".repeat(200);
        let out = apply("typewriter", &line(&long), &fast).unwrap().lines.remove(0).text;
        let last = every_tag(&out).iter().filter_map(|t| if let Tag::T { t2: Some(t2), .. } = t { Some(*t2) } else { None }).max().unwrap();
        assert!(last <= 4000, "la última letra aparece dentro de la línea: {last}");
    }

    #[test]
    fn motion_effects_split_the_line_into_contiguous_segments() {
        let params = all_params();
        let original = line(r"{\an5\pos(960,540)}Hola");
        for id in ["move_every", "bob", "sway", "circle"] {
            let out = apply(id, &original, &params).unwrap().lines;
            assert!(out.len() >= 2, "{id}");
            assert_eq!(out[0].start, original.start);
            assert_eq!(out.last().unwrap().end, original.end);
            for pair in out.windows(2) {
                assert_eq!(pair[0].end, pair[1].start, "{id}: tramos contiguos");
                // Continuity: where one \move ends, the next one starts.
                let end = match parse(&pair[0].text).get(TagKind::Move) { Some(Tag::Move { x2, y2, .. }) => (*x2, *y2), other => panic!("{id}: {other:?}") };
                let start = match parse(&pair[1].text).get(TagKind::Move) { Some(Tag::Move { x1, y1, .. }) => (*x1, *y1), other => panic!("{id}: {other:?}") };
                assert_eq!(end, start, "{id}");
            }
            let total: i64 = out.iter().map(|l| l.end.0 - l.start.0).sum();
            assert_eq!(total, original.end.0 - original.start.0, "{id}: duraciones suman la original");
            assert!(out.iter().all(|l| parse(&l.text).get(TagKind::An) == Some(&Tag::An(5))), "{id} conserva \\an5");
        }
        // Move every 1 s toward (+60,0): segment 1 from 960 to 1020, and segment 2 back.
        let every = apply("move_every", &original, &params).unwrap().lines;
        assert_eq!(every.len(), 4);
        assert!(every[0].text.contains(r"\move(960,540,1020,540)"), "{}", every[0].text);
        assert!(every[1].text.contains(r"\move(1020,540,960,540)"), "{}", every[1].text);
        // The orbit returns to the starting point after one full turn.
        let mut circle = params.clone();
        circle.values.insert("period_s".into(), 2.0);
        let ring = apply("circle", &line(r"{\pos(500,500)}x"), &circle).unwrap().lines;
        let (first, last) = (ring[0].text.clone(), ring[ring.len() / 2 - 1].text.clone());
        assert!(first.contains(r"\move(500,500,"), "{first}");
        assert!(last.contains(",500,500)"), "{last}");
    }

    /// Start delay, stop before the end, pauses at the ends, easing, one-way and the orbit's direction.
    #[test]
    fn motion_timing_settings_shape_the_movement() {
        let mv = |text: &str| match parse(text).get(TagKind::Move) {
            Some(Tag::Move { x1, y1, x2, y2, .. }) => (*x1, *y1, *x2, *y2),
            other => panic!("{other:?}"),
        };
        let original = line(r"{\pos(960,540)}Hola");
        let total = original.end.0 - original.start.0;
        let mut params = all_params();
        params.values.insert("start_ms".into(), 500.0);
        params.values.insert("stop_ms".into(), 1000.0);
        let out = apply("move_every", &original, &params).unwrap().lines;
        assert_eq!(mv(&out[0].text), (960.0, 540.0, 960.0, 540.0), "still until the movement starts");
        assert_eq!(out[0].end.0 - out[0].start.0, 500_000);
        let last = out.last().unwrap();
        let (x1, y1, x2, y2) = mv(&last.text);
        assert_eq!((x1, y1), (x2, y2), "still after it stops");
        assert_eq!(last.end.0 - last.start.0, 1_000_000);
        assert_eq!(out.iter().map(|l| l.end.0 - l.start.0).sum::<i64>(), total);

        // One way: it reaches (+60,0) after one period and stays there.
        let mut once = all_params();
        once.values.insert("one_way".into(), 1.0);
        let out = apply("move_every", &original, &once).unwrap().lines;
        assert_eq!(mv(&out[0].text), (960.0, 540.0, 1020.0, 540.0));
        assert!(out[1..].iter().all(|l| mv(&l.text) == (1020.0, 540.0, 1020.0, 540.0)));

        // Pauses at each end: after arriving it waits before coming back.
        let mut hold = all_params();
        hold.values.insert("hold_ms".into(), 1000.0);
        let out = apply("move_every", &original, &hold).unwrap().lines;
        let at_end: Vec<_> = out.iter().filter(|l| mv(&l.text) == (1020.0, 540.0, 1020.0, 540.0)).collect();
        assert!(!at_end.is_empty(), "segments standing still at the far end");

        // Easing: the first step moves less than a linear one.
        let mut eased = all_params();
        eased.values.insert("ease".into(), 1.0);
        let out = apply("move_every", &original, &eased).unwrap().lines;
        let (x1, _, x2, _) = mv(&out[0].text);
        assert!(x2 - x1 < 60.0 / 8.0, "a soft start: {x1} → {x2}");

        // The orbit turns the other way.
        let mut reverse = all_params();
        reverse.values.insert("reverse".into(), 1.0);
        let cw = mv(&apply("circle", &original, &all_params()).unwrap().lines[0].text);
        let ccw = mv(&apply("circle", &original, &reverse).unwrap().lines[0].text);
        assert!((cw.2 - 960.0) * (ccw.2 - 960.0) < 0.0, "{cw:?} vs {ccw:?}");
    }

    #[test]
    fn sway_adds_a_tilt_that_blends_over_each_segment() {
        let out = apply("sway", &line(r"{\pos(960,540)}Hola"), &all_params()).unwrap().lines;
        let first = parse(&out[0].text);
        assert!(matches!(first.get(TagKind::Frz), Some(Tag::Frz(v)) if v.abs() < 0.01));
        assert!(every_tag(&out[0].text).iter().any(|t| matches!(t, Tag::T { .. })));
    }

    #[test]
    fn unknown_effects_and_empty_text_are_handled() {
        assert!(apply("no_existe", &line("x"), &all_params()).is_err());
        // Empty text in text/karaoke effects: the line stays as it was.
        let out = apply("typewriter", &line(r"{\an8}"), &all_params()).unwrap();
        assert_eq!(out.lines.len(), 1);
        assert_eq!(out.lines[0].text, r"{\an8}");
    }

    #[test]
    fn parameters_are_clamped_to_their_range() {
        let mut params = all_params();
        params.values.insert("in_ms".into(), 999_999.0);
        params.values.insert("out_ms".into(), -50.0);
        let out = apply("fade", &line("Hola"), &params).unwrap().lines.remove(0).text;
        assert_eq!(out, r"{\fad(5000,0)}Hola");
    }

    #[test]
    fn an_effect_marker_is_not_written_over_an_unrelated_effect_field() {
        let mut original = line("Hola");
        original.effect = "karaoke".into();
        let out = apply("fade", &original, &all_params()).unwrap().lines.remove(0);
        assert_eq!(out.effect, "karaoke", "no se pisa un Efecto de otra herramienta");
    }
}
