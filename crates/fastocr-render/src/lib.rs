//! Overlay rendering, CSV export, and review-session JSON schema without OCR dependencies.
pub mod export;
pub mod font;
pub mod overlay;

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use fastocr_parse::{Kind, ParsedDimension, Tolerance};
use fastocr_rules::{Decision, DecisionReason, MatchedBy, ReviewStatus};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use export::{CSV_HEADERS, write_csv, write_csv_file, write_numbering_csv_file};
pub use font::{FontFace, read_system_malgun_bytes, system_malgun_path};
pub use overlay::{
    NumberingOverlayItem, NumberingRenderOptions, NumberingStyle, RenderOptions, gauge_rgb,
    render_numbering_overlay, render_page_overlay,
};

pub const SCHEMA_VERSION: u32 = 1;

/// Stream lossless RGB rows. A fixed left predictor avoids scoring filters
/// for every scanline. Explicit flush propagates late filesystem errors.
pub fn save_png(path: &Path, image: &image::RgbImage) -> image::ImageResult<()> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};
    use std::io::{BufWriter, Write};

    let mut writer = BufWriter::with_capacity(256 * 1024, File::create(path)?);
    PngEncoder::new_with_quality(&mut writer, CompressionType::Fast, FilterType::Sub).write_image(
        image,
        image.width(),
        image.height(),
        ExtendedColorType::Rgb8,
    )?;
    writer.flush()?;
    Ok(())
}

#[test]
fn saved_png_preserves_rgb_pixels() -> image::ImageResult<()> {
    let path = std::env::temp_dir().join(format!("metromark-rgb-{}.png", std::process::id()));
    let im = image::RgbImage::from_fn(257, 43, |x, y| image::Rgb([x as u8, y as u8, 173]));
    save_png(&path, &im)?;
    let decoded = image::open(&path)?;
    fs::remove_file(&path)?;
    assert_eq!(decoded.into_rgb8(), im);
    Ok(())
}
pub const ADVISORY_NOTICE: &str =
    "자동 판정은 참고용이며 최종 확정은 검사 담당자 승인이 필요합니다.";
const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("font file not found: {0}")]
    FontNotFound(PathBuf),
    #[error("font file exceeds {0} byte limit")]
    FontTooLarge(u64),
    #[error("invalid font file")]
    InvalidFont,
    #[error("annotation JSON exceeds {0} byte limit")]
    JsonTooLarge(u64),
    #[error("invalid annotation JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("CSV write failed: {0}")]
    Csv(#[from] csv::Error),
    #[error("unsupported annotation schema version {0}; expected 1")]
    UnsupportedSchemaVersion(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectionStatus {
    Auto,
    NeedsReview,
    Confirmed,
}

impl InspectionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::NeedsReview => "NeedsReview",
            Self::Confirmed => "Confirmed",
        }
    }
}

impl From<ReviewStatus> for InspectionStatus {
    fn from(value: ReviewStatus) -> Self {
        match value {
            ReviewStatus::Auto => Self::Auto,
            ReviewStatus::NeedsReview => Self::NeedsReview,
        }
    }
}

/// Persisted annotation item shared by the CLI renderer and GUI review tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationItem {
    pub id: usize,
    pub page: usize,
    pub polygon: Vec<Point>,
    pub raw_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_source: Option<String>,
    pub kind: Kind,
    pub nominal: Option<f64>,
    pub tolerance: Option<Tolerance>,
    pub thread_pitch: Option<f64>,
    pub chamfer_angle_deg: Option<f64>,
    pub detection_confidence: Option<f32>,
    pub recognition_confidence: Option<f32>,
    pub auto_gauge: Option<String>,
    pub gauge: Option<String>,
    pub matched_by: MatchedBy,
    pub applied_tolerance_plus_minus: Option<f64>,
    pub status: InspectionStatus,
    pub review_reasons: Vec<DecisionReason>,
    pub manual_override: bool,
    pub inspector_note: Option<String>,
}

impl AnnotationItem {
    pub fn with_ocr_source(mut self, source: Option<String>) -> Self {
        self.ocr_source = source;
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_evaluated(
        id: usize,
        page: usize,
        polygon: Vec<Point>,
        raw_text: Option<String>,
        detection_confidence: Option<f32>,
        recognition_confidence: Option<f32>,
        parsed: &ParsedDimension<'_>,
        decision: &Decision,
    ) -> Self {
        Self {
            id,
            page,
            polygon,
            raw_text,
            ocr_source: None,
            kind: parsed.kind,
            nominal: parsed.nominal,
            tolerance: parsed.tolerance,
            thread_pitch: parsed.thread_pitch,
            chamfer_angle_deg: parsed.chamfer_angle_deg,
            detection_confidence,
            recognition_confidence,
            auto_gauge: decision.gauge.clone(),
            gauge: decision.gauge.clone(),
            matched_by: decision.matched_by,
            applied_tolerance_plus_minus: decision.applied_tolerance_plus_minus,
            status: InspectionStatus::from(decision.status),
            review_reasons: decision.review_reasons.clone(),
            manual_override: false,
            inspector_note: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageAnnotation {
    pub page: usize,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: Option<(f64, f64)>,
    pub image_file: Option<String>,
    pub items: Vec<AnnotationItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentAnnotation {
    pub schema_version: u32,
    pub notice: String,
    pub source_file: String,
    pub rules_file: String,
    pub pages: Vec<PageAnnotation>,
}

impl DocumentAnnotation {
    pub fn new(
        source_file: impl Into<String>,
        rules_file: impl Into<String>,
        pages: Vec<PageAnnotation>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            notice: ADVISORY_NOTICE.to_owned(),
            source_file: source_file.into(),
            rules_file: rules_file.into(),
            pages,
        }
    }

    pub fn write_json_file(&self, path: impl AsRef<Path>) -> Result<(), RenderError> {
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, format!("{json}\n").as_bytes())?;
        Ok(())
    }

    pub fn from_json_file(path: impl AsRef<Path>) -> Result<Self, RenderError> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_JSON_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_JSON_BYTES {
            return Err(RenderError::JsonTooLarge(MAX_JSON_BYTES));
        }
        let doc: Self = serde_json::from_slice(&bytes)?;
        if doc.schema_version != SCHEMA_VERSION {
            return Err(RenderError::UnsupportedSchemaVersion(doc.schema_version));
        }
        Ok(doc)
    }
}
