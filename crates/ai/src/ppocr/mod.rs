//! Real OCR with PP-OCRv5 on ONNX Runtime, with no Python at runtime.
//!
//! Loads two ONNX models published by PaddleOCR and distributed by
//! RapidOCR 3.10 (`scripts/fetch-ppocrv5.ps1`): `ch_PP-OCRv5_det_mobile.onnx`
//! (DBNet detection) and `ch_PP-OCRv5_rec_mobile.onnx` (CTC recognition). The
//! pre/postprocessing is reimplemented in Rust following RapidOCR's
//! `ch_ppocr_det`/`ch_ppocr_rec`, with the same thresholds; the
//! boxes are axis-aligned (suitable for horizontal subtitles).
//!
//! Model discovery: `SNAPCUE_OCR_MODELS_DIR`, then
//! `%LOCALAPPDATA%/SnapCue/models/ppocrv5`, next to the executable, and
//! finally the development checkout (`runtime/downloads/ppocrv5`).

mod det;
mod image;
mod rec;

pub use image::ColorImage;

use det::DetBox;
use ort::session::Session;
use snapcue_contracts::{t, tf, OcrItem, OcrResult};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const DET_FILE: &str = "ch_PP-OCRv5_det_mobile.onnx";
const REC_FILE: &str = "ch_PP-OCRv5_rec_mobile.onnx";
const DICT_FILE: &str = "ppocrv5_dict.txt";
const MODELS_SUBDIR: &str = "ppocrv5";

/// OCR engine errors.
#[derive(Debug)]
pub enum OcrError {
    ModelsMissing { dir: PathBuf, name: &'static str },
    Ort(ort::Error),
    InvalidImage { width: u32, height: u32, len: usize },
    Shape(String),
    Io { path: PathBuf, source: std::io::Error },
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::ModelsMissing { dir, name } => write!(
                f,
                "{}",
                tf!(
                    "modelos PP-OCRv5 incompletos en {dir} (falta {name}); ejecute scripts/fetch-ppocrv5.ps1 o defina SNAPCUE_OCR_MODELS_DIR",
                    dir = dir.display(),
                    name = name
                )
            ),
            OcrError::Ort(error) => write!(f, "{}", tf!("fallo de ONNX Runtime: {error}", error = error)),
            OcrError::InvalidImage { width, height, len } => write!(
                f,
                "{}",
                tf!("imagen inválida {width}x{height} con {len} bytes", width = width, height = height, len = len)
            ),
            OcrError::Shape(detail) => write!(f, "{}: {detail}", t!("salida inesperada del modelo")),
            OcrError::Io { path, source } => write!(
                f,
                "{}",
                tf!("no se pudo leer {path}: {source}", path = path.display(), source = source)
            ),
        }
    }
}

impl std::error::Error for OcrError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            OcrError::Ort(error) => Some(error),
            OcrError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<ort::Error> for OcrError {
    fn from(value: ort::Error) -> Self { OcrError::Ort(value) }
}

fn read_error(path: &Path) -> impl FnOnce(std::io::Error) -> OcrError + '_ {
    move |source| OcrError::Io { path: path.to_path_buf(), source }
}

/// Global ONNX Runtime environment (one instance per process).
fn environment() -> Result<&'static ort::environment::Environment, OcrError> {
    static ENV: OnceLock<ort::environment::Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init().build()?;
    Ok(ENV.get_or_init(|| env))
}

/// Models directory: environment variable, application data, next to
/// the executable or the development checkout.
pub fn discover_models_dir() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("SNAPCUE_OCR_MODELS_DIR") {
        let path = PathBuf::from(explicit);
        if path.join(DET_FILE).is_file() {
            return Some(path);
        }
    }
    if let Ok(models) = snapcue_platform::paths::models_dir() {
        let path = models.join(MODELS_SUBDIR);
        if path.join(DET_FILE).is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join(MODELS_SUBDIR), dir.join("models").join(MODELS_SUBDIR)] {
                if candidate.join(DET_FILE).is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("downloads")
        .join(MODELS_SUBDIR);
    if dev.join(DET_FILE).is_file() {
        return Some(dev);
    }
    None
}

/// PP-OCRv5 engine (detection + recognition).
pub struct PpOcr {
    det: Session,
    rec: Session,
    det_input: String,
    rec_input: String,
    chars: Vec<String>,
}

impl PpOcr {
    /// Loads the models from the given directory.
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self, OcrError> {
        let dir = dir.as_ref();
        for name in [DET_FILE, REC_FILE, DICT_FILE] {
            if !dir.join(name).is_file() {
                return Err(OcrError::ModelsMissing { dir: dir.to_path_buf(), name });
            }
        }
        let env = environment()?;
        let det = Session::builder(env)?.commit_from_file(dir.join(DET_FILE))?;
        let rec = Session::builder(env)?.commit_from_file(dir.join(REC_FILE))?;

        // Character list: «blank» + dictionary + space, as in
        // RapidOCR's `CTCLabelDecode.get_character`.
        let dict_path = dir.join(DICT_FILE);
        let text = std::fs::read_to_string(&dict_path).map_err(read_error(&dict_path))?;
        let mut chars: Vec<String> = text
            .lines()
            .map(|line| line.trim_end_matches('\r').to_string())
            .filter(|line| !line.is_empty())
            .collect();
        if chars.is_empty() {
            return Err(OcrError::Shape(tf!("diccionario vacío: {path}", path = dict_path.display())));
        }
        chars.insert(0, "blank".to_string());
        chars.push(" ".to_string());

        let det_input = det
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| OcrError::Shape(t!("modelo de detección sin entradas")))?;
        let rec_input = rec
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| OcrError::Shape(t!("modelo de reconocimiento sin entradas")))?;

        Ok(Self { det, rec, det_input, rec_input, chars })
    }

    /// Loads the models from the discovered directory.
    pub fn from_env() -> Result<Self, OcrError> {
        match discover_models_dir() {
            Some(dir) => Self::from_dir(dir),
            None => Err(OcrError::ModelsMissing {
                dir: PathBuf::from("runtime/downloads").join(MODELS_SUBDIR),
                name: DET_FILE,
            }),
        }
    }

    /// Number of recognizer classes (includes «blank» and space).
    pub fn classes(&self) -> usize {
        self.chars.len()
    }

    /// Detects and recognizes the image text in reading order.
    pub fn recognize(&mut self, image: &ColorImage) -> Result<OcrResult, OcrError> {
        let (input, width, height) = det::preprocess(image);
        let tensor = ort::value::Tensor::from_array((
            vec![1i64, 3, height as i64, width as i64],
            input,
        ))?;
        let det_input = self.det_input.clone();
        let outputs = self.det.run(ort::inputs![det_input => tensor])?;
        let (prob_shape, prob) = outputs[0].try_extract_tensor::<f32>()?;
        let expected = (width * height) as usize;
        if prob.len() != expected {
            return Err(OcrError::Shape(tf!(
                "mapa de detección {shape} con {len} valores; se esperaban {expected}",
                shape = format!("{prob_shape:?}"),
                len = prob.len(),
                expected = expected
            )));
        }
        let boxes = det::postprocess(prob, width, height, image.width, image.height);

        drop(outputs);
        self.read_boxes(image, &boxes)
    }

    /// Subtitle pictures already separate foreground and transparent pixels.
    /// A tightly cropped line may fill the detector's receptive field. In that
    /// case read its ink bounds directly, preserving gaps between rows.
    pub fn recognize_bitmap(&mut self, image: &ColorImage) -> Result<OcrResult, OcrError> {
        let result = self.recognize(image)?;
        let mean = |res: &OcrResult| -> f32 {
            res.items.iter().map(|i| i.confidence).sum::<f32>() / res.items.len().max(1) as f32
        };
        if mean(&result) >= 0.85 { return Ok(result); }
        let mut boxes = Vec::<DetBox>::new();
        for (y, row) in image.rgb.chunks_exact(image.width as usize * 3).enumerate() {
            let ink = |p: &[u8]| p.iter().any(|&v| v > 16);
            let Some(l) = row.chunks_exact(3).position(ink) else { continue };
            let r = row.chunks_exact(3).rposition(ink).unwrap_or(l) + 1;
            if let Some(b) = boxes.last_mut().filter(|b| y as f32 <= b.y1 + 4.) {
                b.x0 = b.x0.min(l as f32);
                b.x1 = b.x1.max(r as f32);
                b.y1 = (y + 1) as f32;
            } else if boxes.len() < 64 {
                boxes.push(DetBox {x0:l as f32, x1:r as f32,y0:y as f32,y1:(y+1) as f32,score:1.0});
            }
        }
        boxes.retain(|b| b.y1-b.y0>=4. && b.x1-b.x0>=4.);
        for b in &mut boxes {
            let margin = ((b.y1-b.y0)*0.12).ceil();
            b.x0 -= margin;
            b.x1 += margin;
            b.y0 -= margin;
            b.y1 += margin;
        }
        let lines = self.read_boxes(image, &boxes)?;
        Ok(if mean(&lines) > mean(&result) { lines } else { result })
    }

    fn read_boxes(&mut self, image: &ColorImage, boxes: &[DetBox]) -> Result<OcrResult, OcrError> {
        let mut items = Vec::new();
        for b in boxes {
            let (x0, y0, x1, y1) = clip_box(b, image);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let Some((crop, crop_w)) = rec::preprocess_crop(image, x0, y0, x1, y1) else {
                continue;
            };
            let tensor =
                ort::value::Tensor::from_array((vec![1i64, 3, rec::IMG_H as i64, crop_w as i64], crop))?;
            let rec_input = self.rec_input.clone();
            let outputs = self.rec.run(ort::inputs![rec_input => tensor])?;
            let (logits_shape, logits) = outputs[0].try_extract_tensor::<f32>()?;
            if logits_shape.len() != 3 || logits_shape[0] != 1 {
                return Err(OcrError::Shape(tf!("salida de reconocimiento {shape}", shape = format!("{logits_shape:?}"))));
            }
            let steps = logits_shape[1] as usize;
            let classes = logits_shape[2] as usize;
            if classes != self.chars.len() {
                return Err(OcrError::Shape(tf!(
                    "el reconocedor da {classes} clases y el diccionario tiene {entries}; modelos y diccionario no se corresponden",
                    classes = classes,
                    entries = self.chars.len()
                )));
            }
            let (text, confidence) = rec::decode(logits, steps, classes, &self.chars);
            if text.is_empty() {
                continue;
            }
            items.push(OcrItem {
                text,
                confidence,
                polygon: vec![
                    [x0 as f32, y0 as f32],
                    [x1 as f32, y0 as f32],
                    [x1 as f32, y1 as f32],
                    [x0 as f32, y1 as f32],
                ],
                translation: None,
            });
        }
        Ok(OcrResult { items, width: image.width, height: image.height })
    }
}

fn clip_box(b: &DetBox, image: &ColorImage) -> (u32, u32, u32, u32) {
    let width = image.width as f32;
    let height = image.height as f32;
    let x0 = b.x0.floor().clamp(0.0, width) as u32;
    let y0 = b.y0.floor().clamp(0.0, height) as u32;
    let x1 = b.x1.ceil().clamp(0.0, width) as u32;
    let y1 = b.y1.ceil().clamp(0.0, height) as u32;
    (x0, y0, x1, y1)
}
