//! All oar-ocr and ONNX Runtime types stay behind this adapter.
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

use image::RgbImage;
use oar_ocr::{
    core::inference::set_ort_environment,
    prelude::{OAROCR, OAROCRBuilder, TextRegion},
};
use sha2::{Digest, Sha256};

use crate::{OcrEngine, OcrError, Point, Region};

const DLL: &str = "onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll";
const DIGESTS: &str = include_str!("../assets.sha256");

/// CPU sessions for the local PP-OCRv5 mobile detector and recognizer.
pub struct OarEngine {
    model: OAROCR,
}

impl OarEngine {
    /// Verify the four local assets before loading native code. No fallback or download.
    pub fn load(root: impl AsRef<Path>) -> Result<Self, OcrError> {
        if env::var("ORT_DISABLE_TELEMETRY").as_deref() != Ok("1") {
            return Err(OcrError::Telemetry);
        }
        let root = root.as_ref();
        let asset = |name| verified_bytes(&root.join(name), name);
        let detector = asset("det.onnx")?;
        let recognizer = asset("rec.onnx")?;
        let dictionary = String::from_utf8(asset("ppocrv5_dict.txt")?).map_err(init_error)?;
        let dll = root
            .join(DLL)
            .canonicalize()
            .map_err(|source| OcrError::Asset { file: DLL, source })?;
        verified_bytes(&dll, DLL)?;
        install_runtime(dll)?;
        let model = OAROCRBuilder::new(detector, recognizer, "")
            .character_dict_content(dictionary)
            .build()
            .map_err(init_error)?;
        Ok(Self { model })
    }
}

fn init_error(error: impl std::fmt::Display) -> OcrError {
    OcrError::Initialization(error.to_string())
}

fn verified_bytes(path: &Path, file: &'static str) -> Result<Vec<u8>, OcrError> {
    let expected = DIGESTS
        .lines()
        .filter_map(|line| line.split_once("  "))
        .find_map(|(sha, name)| (name == file).then_some(sha))
        .ok_or(OcrError::Integrity(file))?;
    let mut bytes = Vec::new();
    // Every pinned asset is smaller than 32 MiB. Bound reads even on a corrupt file.
    fs::File::open(path)
        .and_then(|f| f.take(32 * 1024 * 1024).read_to_end(&mut bytes))
        .map_err(|source| OcrError::Asset { file, source })?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(OcrError::Integrity(file));
    }
    Ok(bytes)
}

fn install_runtime(dll: PathBuf) -> Result<(), OcrError> {
    // ORT and oar-ocr each allow only one process-wide environment.
    static INSTALLED: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut path = INSTALLED.lock().map_err(init_error)?;
    if let Some(active) = path.as_ref() {
        if active != &dll {
            return Err(init_error("a different runtime path is already in use"));
        }
        return Ok(());
    }
    let runtime = ort::init_from(&dll)
        .map_err(init_error)?
        .with_telemetry(false)
        .build()
        .map_err(init_error)?;
    set_ort_environment(runtime).map_err(init_error)?;
    *path = Some(dll);
    Ok(())
}

impl OcrEngine for OarEngine {
    fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        let pages = self
            .model
            .predict_with_rows(std::slice::from_ref(image))
            .map_err(|error| OcrError::Prediction(error.to_string()))?;
        let [result] = pages.as_slice() else {
            return Err(OcrError::Prediction("expected one OCR page".into()));
        };
        let regions = &result.page.text_regions;
        if regions.len() != result.detection_scores.len() {
            return Err(OcrError::Prediction("unaligned detection scores".into()));
        }
        Ok(regions
            .iter()
            .zip(&result.detection_scores)
            .map(|(region, score)| convert(region, *score))
            .collect())
    }
}

fn convert(region: &TextRegion, detection_confidence: Option<f32>) -> Region {
    Region {
        text: region.text.as_deref().map(str::to_owned),
        polygon: region
            .bounding_box
            .points
            .iter()
            .map(|p| Point { x: p.x, y: p.y })
            .collect(),
        detection_confidence,
        recognition_confidence: region.confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oar_ocr::processors::{BoundingBox, Point as OarPoint};

    #[test]
    fn missing_or_wrong_assets_are_rejected_before_runtime_setup() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let missing = verified_bytes(&dir.join("Cargo.toml/missing"), "det.onnx");
        assert!(matches!(
            missing,
            Err(OcrError::Asset {
                file: "det.onnx",
                ..
            })
        ));
        for name in ["det.onnx", "rec.onnx", "ppocrv5_dict.txt", DLL] {
            let invalid = verified_bytes(&dir.join("Cargo.toml"), name);
            assert!(matches!(invalid, Err(OcrError::Integrity(file)) if file == name));
        }
    }

    #[test]
    fn preserves_polygon_and_separate_scores_even_when_recognition_is_missing() {
        let mut region = TextRegion::new(BoundingBox::new(vec![
            OarPoint::new(1.5, 2.0),
            OarPoint::new(8.0, 2.0),
            OarPoint::new(8.0, 5.0),
            OarPoint::new(1.5, 5.0),
        ]));
        let missing = convert(&region, Some(0.75));
        assert_eq!(missing.polygon[0], Point { x: 1.5, y: 2.0 });
        assert_eq!(missing.detection_confidence, Some(0.75));
        assert_eq!(missing.text, None);
        assert_eq!(missing.recognition_confidence, None);
        region.text = Some("Ø20".into());
        region.confidence = Some(0.5);
        let read = convert(&region, Some(0.75));
        assert_eq!(read.text.as_deref(), Some("Ø20"));
        assert_eq!(read.recognition_confidence, Some(0.5));
        assert_eq!(read.detection_confidence, Some(0.75));
    }
}
