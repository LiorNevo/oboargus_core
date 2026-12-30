//! Local OCR abstraction with a pure-Rust `ocrs` backend and a deterministic test engine.

use std::path::Path;
use std::sync::Arc;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::tax::error::{TaxError, TaxResult};

/// Output of one OCR pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrOutput {
    /// Recognized text, line-separated.
    pub text: String,
    /// Overall confidence estimate (0..1).
    pub confidence: Option<Decimal>,
    /// Model/engine identifier recorded in document metadata.
    pub engine: String,
    /// Region metadata (page/coordinates, never image bytes).
    pub regions: Vec<serde_json::Value>,
}

/// Pluggable local OCR engine.
pub trait OcrEngine: Send + Sync {
    /// Engine/model identifier.
    fn name(&self) -> &str;
    /// Whether models are available.
    fn is_available(&self) -> bool {
        true
    }
    /// Recognize text from image bytes.
    fn recognize(&self, bytes: &[u8], mime_type: &str) -> TaxResult<OcrOutput>;
}

/// Deterministic in-process engine for tests and offline fallback checks.
#[derive(Debug, Clone)]
pub struct FakeOcrEngine {
    text: String,
    available: bool,
}

impl FakeOcrEngine {
    /// Build an engine returning fixed text for any image.
    pub fn with_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            available: true,
        }
    }

    /// Build an intentionally unavailable engine (models missing behavior).
    pub fn unavailable() -> Self {
        Self {
            text: String::new(),
            available: false,
        }
    }
}

impl Default for FakeOcrEngine {
    fn default() -> Self {
        Self::with_text("")
    }
}

impl OcrEngine for FakeOcrEngine {
    fn name(&self) -> &str {
        "fake-ocr-v1"
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn recognize(&self, _bytes: &[u8], _mime_type: &str) -> TaxResult<OcrOutput> {
        if !self.available {
            return Err(TaxError::OcrUnavailable(
                "OCR models are unavailable".to_string(),
            ));
        }
        Ok(OcrOutput {
            text: self.text.clone(),
            confidence: Some(Decimal::new(92, 2)),
            engine: self.name().to_string(),
            regions: vec![serde_json::json!({"page": 1, "region": [0, 0, 1, 1]})],
        })
    }
}

/// Pure-Rust `ocrs` engine using local model files.
pub struct OcrsEngine {
    engine: ocrs::OcrEngine,
    model_version: String,
}

impl OcrsEngine {
    /// Load OCR models from `models_dir` (`text-detection.rten`, `text-recognition.rten`).
    pub fn from_dir(models_dir: &Path) -> TaxResult<Self> {
        let detection_path = models_dir.join("text-detection.rten");
        let recognition_path = models_dir.join("text-recognition.rten");
        if !detection_path.is_file() || !recognition_path.is_file() {
            return Err(TaxError::OcrUnavailable(
                "OCR model files are missing from TAX_OCR_MODELS_DIR".to_string(),
            ));
        }
        let detection_model = rten::Model::load_file(&detection_path)
            .map_err(|error| TaxError::OcrUnavailable(format!("detection model: {error}")))?;
        let recognition_model = rten::Model::load_file(&recognition_path)
            .map_err(|error| TaxError::OcrUnavailable(format!("recognition model: {error}")))?;
        let engine = ocrs::OcrEngine::new(ocrs::OcrEngineParams {
            detection_model: Some(detection_model),
            recognition_model: Some(recognition_model),
            ..Default::default()
        })
        .map_err(|error| TaxError::OcrUnavailable(format!("ocr engine: {error}")))?;
        Ok(Self {
            engine,
            model_version: format!(
                "ocrs-0.14/detection:{}:recognition:{}",
                detection_path.display(),
                recognition_path.display()
            ),
        })
    }
}

impl OcrEngine for OcrsEngine {
    fn name(&self) -> &str {
        &self.model_version
    }

    fn recognize(&self, bytes: &[u8], _mime_type: &str) -> TaxResult<OcrOutput> {
        let image = image::load_from_memory(bytes)
            .map_err(|error| TaxError::Unreadable(format!("image decode failed: {error}")))?
            .into_rgb8();
        let dimensions = image.dimensions();
        let source = ocrs::ImageSource::from_bytes(image.as_raw(), dimensions)
            .map_err(|error| TaxError::Unreadable(format!("image source: {error}")))?;
        let input = self
            .engine
            .prepare_input(source)
            .map_err(|error| TaxError::Unreadable(format!("ocr prepare: {error}")))?;
        let text = self
            .engine
            .get_text(&input)
            .map_err(|error| TaxError::Unreadable(format!("ocr recognition: {error}")))?;
        Ok(OcrOutput {
            text,
            confidence: Some(Decimal::new(80, 2)),
            engine: self.model_version.clone(),
            regions: vec![
                serde_json::json!({"page": 1, "region": [0, 0, dimensions.0, dimensions.1]}),
            ],
        })
    }
}

/// Default engine factory: real local models when configured, otherwise an
/// unavailable placeholder that forces manual review.
pub fn engine_from_models_dir(models_dir: Option<&str>) -> Arc<dyn OcrEngine> {
    match models_dir {
        Some(dir) if !dir.trim().is_empty() => match OcrsEngine::from_dir(Path::new(dir.trim())) {
            Ok(engine) => Arc::new(engine),
            Err(_) => Arc::new(FakeOcrEngine::unavailable()),
        },
        _ => Arc::new(FakeOcrEngine::unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_engine_returns_text_and_unavailable_errors() {
        let engine = FakeOcrEngine::with_text("W-2 2025\nWages 100000");
        let out = engine.recognize(b"image", "image/png").expect("ocr");
        assert!(out.text.contains("Wages"));
        assert_eq!(out.engine, "fake-ocr-v1");

        let missing = FakeOcrEngine::unavailable();
        assert!(!missing.is_available());
        let error = missing
            .recognize(b"image", "image/png")
            .expect_err("unavailable");
        assert!(matches!(error, TaxError::OcrUnavailable(_)));
    }

    struct MinimalEngine;

    impl OcrEngine for MinimalEngine {
        fn name(&self) -> &str {
            "minimal"
        }

        fn recognize(&self, _bytes: &[u8], _mime_type: &str) -> TaxResult<OcrOutput> {
            Err(TaxError::Unreadable("minimal".to_string()))
        }
    }

    #[test]
    fn default_trait_availability_is_true() {
        assert!(MinimalEngine.is_available());
    }

    #[test]
    fn ocrs_engine_reports_missing_and_invalid_models_without_panicking() {
        let missing = std::env::temp_dir().join(format!("ocr-missing-{}", uuid::Uuid::new_v4()));
        let error = OcrsEngine::from_dir(&missing)
            .err()
            .expect("missing models");
        assert!(matches!(error, TaxError::OcrUnavailable(_)));

        let bad = std::env::temp_dir().join(format!("ocr-bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&bad).expect("temp dir");
        std::fs::write(bad.join("text-detection.rten"), b"not a model").expect("detection");
        std::fs::write(bad.join("text-recognition.rten"), b"not a model").expect("recognition");
        let error = OcrsEngine::from_dir(&bad).err().expect("invalid models");
        assert!(matches!(error, TaxError::OcrUnavailable(_)));
        let engine = engine_from_models_dir(Some(bad.to_string_lossy().as_ref()));
        assert!(!engine.is_available());
        let _ = std::fs::remove_dir_all(&bad);
    }

    #[test]
    fn factory_handles_unset_and_empty_model_directories() {
        assert!(!engine_from_models_dir(None).is_available());
        assert!(!engine_from_models_dir(Some("   ")).is_available());
    }
}
