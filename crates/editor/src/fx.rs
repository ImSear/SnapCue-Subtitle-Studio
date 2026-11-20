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
use searsub_contracts::{Result, SubtitleLine, error};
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
        params: &[PERIOD_S, p("dx", "Desplazamiento X", -1000.0, 1000.0, 60.0, "px"), p("dy", "Desplazamiento Y", -1000.0, 1000.0, 0.0, "px")], adds: &[K::Move, K::Pos] },
    FxInfo { id: "bob", name_es: "Flotar", category: Category::Movimiento, summary_es: "Sube y baja suavemente.",
        params: &[p("amp", "Altura", 1.0, 200.0, 12.0, "px"), p("period_s", "Periodo", 0.4, 8.0, 2.0, "s")], adds: &[K::Move, K::Pos] },
    FxInfo { id: "sway", name_es: "Balanceo", category: Category::Movimiento, summary_es: "Se balancea de lado a lado y se inclina.",
        params: &[p("amp", "Amplitud", 1.0, 300.0, 20.0, "px"), p("rot", "Inclinación", 0.0, 30.0, 4.0, "°"), p("period_s", "Periodo", 0.4, 8.0, 2.4, "s")], adds: &[K::Move, K::Pos, K::Frz, K::T] },
    FxInfo { id: "circle", name_es: "Órbita", category: Category::Movimiento, summary_es: "Describe un círculo.",
        params: &[p("radius", "Radio", 5.0, 300.0, 40.0, "px"), p("period_s", "Vuelta completa", 1.0, 10.0, 3.0, "s")], adds: &[K::Move, K::Pos] },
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
    let (period_s, seg_target) = match id {
        "move_every" => (ps.get("period_s"), ps.get("period_s")),
        "bob" => (ps.get("period_s"), ps.get("period_s") / 8.0),
        "sway" => (ps.get("period_s"), ps.get("period_s") / 8.0),
        _ => (ps.get("period_s"), ps.get("period_s") / 8.0),
    };
    let mut seg_ms = (seg_target * 1000.0).round().max(40.0) as i32;
    // At most 300 lines: if they do not fit, the segments are lengthened.
    if dur / seg_ms > 300 {
        seg_ms = dur / 300 + 1;
    }
    let period_ms = period_s * 1000.0;
    let (dx, dy) = (ps.get("dx"), ps.get("dy"));
    let (amp, rot, radius) = (ps.get("amp"), ps.get("rot"), ps.get("radius"));
    let position = |t_ms: f32| -> (f32, f32, f32) {
        let phase = std::f32::consts::TAU * t_ms / period_ms.max(1.0);
        match id {
            "move_every" => {
                // Triangle: goes to (dx,dy) in one period and returns in the next.
                let k = (t_ms / period_ms).floor();
                let f = t_ms / period_ms - k;
                let u = if (k as i64) % 2 == 0 { f } else { 1.0 - f };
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
    let mut out = Vec::new();
    let mut t = 0;
    let mut index = 0;
    while t < dur {
        let end = (t + seg_ms).min(dur);
        // In `move_every` segments last one period; otherwise, `seg_ms`.
        let (x1, y1, r1) = position(t as f32);
        let (x2, y2, r2) = position(end as f32);
        let mut piece = base.clone();
        piece.set(Tag::Move { x1: x1.round(), y1: y1.round(), x2: x2.round(), y2: y2.round(), t: None });
        if id == "sway" {
            piece.set(Tag::Frz(r1));
            if let Some(Piece::Tags(items)) = piece.pieces.first_mut() {
                push_t(items, 0, end - t, end - t, vec![Tag::Frz(r2)]);
            }
        }
        let mut seg = line.clone();
        seg.start = searsub_contracts::Time(line.start.0 + t as i64 * 1000);
        seg.end = searsub_contracts::Time(line.start.0 + end as i64 * 1000);
        seg.text = piece.render();
        out.push(seg);
        t = end;
        index += 1;
        let _ = index;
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

