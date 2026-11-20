//! OCR engine selection behind a single interface.
//!
//! The OCR panel consumes an engine that recognizes a [`ColorImage`] and returns
//! an [`OcrResult`] (the same contract `PpOcr` already used). [`OcrEngine`]
//! wraps the available engines —local PP-OCRv5 and Google Lens— so the
//! interface can switch between them without knowing each one's details.

use crate::lens::LensClient;
use crate::ppocr::{ColorImage, PpOcr};
use searsub_contracts::{t, tf, Cancellation, OcrResult};

/// Available OCR engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrEngineKind {
    /// Local PP-OCRv5 on ONNX Runtime (offline).
    PpOcrV5,
    /// Google Lens via its unofficial protobuf endpoint (requires network).
    GoogleLens,
}

impl OcrEngineKind {
    /// All engines, in the order they are offered in the interface.
    pub fn all() -> [Self; 2] {
        [Self::PpOcrV5, Self::GoogleLens]
    }

    /// Stable name (the one stored in preferences).
    pub fn name(self) -> &'static str {
        match self {
            Self::PpOcrV5 => "ppocrv5",
            Self::GoogleLens => "lens",
        }
    }

    /// Human-readable name for the interface.
    pub fn label(self) -> String {
        match self {
            Self::PpOcrV5 => "PP-OCRv5 (local)".to_owned(),
            Self::GoogleLens => t!("Google Lens (en línea)"),
        }
    }

    /// Interprets a preference name (`ppocrv5`, `ppocr`, `pp-ocrv5`,
    /// `lens`, `google-lens`, `googlelens`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ppocrv5" | "ppocr" | "pp-ocrv5" | "paddleocr" => Some(Self::PpOcrV5),
            "lens" | "google-lens" | "googlelens" | "google_lens" => Some(Self::GoogleLens),
            _ => None,
        }
    }
}

/// OCR engine loaded and ready to recognize.
pub enum OcrEngine {
    PpOcrV5(PpOcr),
    GoogleLens(LensClient),
}

impl OcrEngine {
    /// Loads the given engine (Lens does not require local models).
    pub fn from_kind(kind: OcrEngineKind) -> Result<Self, String> {
        match kind {
            OcrEngineKind::PpOcrV5 => {
                Ok(Self::PpOcrV5(PpOcr::from_env().map_err(|e| e.to_string())?))
            }
            OcrEngineKind::GoogleLens => Ok(Self::GoogleLens(LensClient::from_environment())),
        }
    }

    /// Loads the engine named in preferences; unknown or empty name
    /// falls back to PP-OCRv5.
    pub fn from_name(name: &str) -> Result<Self, String> {
        let kind = OcrEngineKind::from_name(name).unwrap_or(OcrEngineKind::PpOcrV5);
        Self::from_kind(kind)
    }

    pub fn kind(&self) -> OcrEngineKind {
        match self {
            Self::PpOcrV5(_) => OcrEngineKind::PpOcrV5,
            Self::GoogleLens(_) => OcrEngineKind::GoogleLens,
        }
    }

    /// Recognizes the image with the active engine (no cancellation).
    pub fn recognize(&mut self, image: &ColorImage) -> Result<OcrResult, String> {
        self.recognize_cancellable(image, &Cancellation::default())
    }

    /// Recognizes the image with the active engine; `cancel` stops Lens before
    /// each attempt (PP-OCRv5 is not cancellable mid-inference).
    pub fn recognize_cancellable(
        &mut self,
        image: &ColorImage,
        cancel: &Cancellation,
    ) -> Result<OcrResult, String> {
        match self {
            Self::PpOcrV5(ocr) => ocr.recognize(image).map_err(|e| tf!("inferencia OCR: {e}", e = e)),
            Self::GoogleLens(client) => {
                let png = encode_png(image)?;
                client
                    .recognize(&png, image.width, image.height, cancel)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// Encodes the engine's RGB image to PNG (what Lens uploads, like the
/// reference that saved a temporary PNG).
fn encode_png(image: &ColorImage) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &image.rgb,
            image.width,
            image.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| tf!("PNG para Lens: {e}", e = e))?;
    Ok(png)
}

