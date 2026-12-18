//! Engine-neutral recognition of RGB images and display-oriented TIFF pages.
mod oar;

use fastocr_preprocess::{PageError, pages};
use image::RgbImage;
use serde::Serialize;
use std::io::{Read, Seek};
use thiserror::Error;

pub use oar::{OarEngine, REQUIRED_ASSET_FILES};

/// Incremental progress emitted during single-page OCR recognition.
#[derive(Debug, Clone)]
pub enum OcrProgress {
    /// Text-region detection completed; polygons are ordered top-to-bottom in scan order.
    Detected {
        polygons: Vec<Vec<Point>>,
        chunk_size: usize,
    },
    /// One spatial chunk finished recognition, orientation, fallback, and topology verification.
    Batch {
        regions: Vec<Region>,
        processed: usize,
        total: usize,
    },
}

/// Pixel coordinates in the input image, measured from the top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// None preserves an unread region or a missing score without inventing a value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Region {
    pub text: Option<String>,
    pub polygon: Vec<Point>,
    pub detection_confidence: Option<f32>,
    pub recognition_confidence: Option<f32>,
}

#[derive(Debug, Serialize)]
pub struct OcrPage {
    pub page: usize,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: Option<(f64, f64)>,
    pub regions: Vec<Region>,
}

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("set ORT_DISABLE_TELEMETRY=1 before starting OCR")]
    Telemetry,
    #[error("cannot read local asset {file}: {source}")]
    Asset {
        file: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("SHA-256 mismatch for {0}")]
    Integrity(&'static str),
    #[error("OCR initialization failed: {0}")]
    Initialization(String),
    #[error("OCR prediction failed: {0}")]
    Prediction(String),
}

/// Implementations own their model sessions and can be reused across pages.
pub trait OcrEngine {
    fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError>;

    /// Streaming recognition emitting detection candidates and progressive recognized batches.
    fn recognize_streaming(
        &self,
        image: &RgbImage,
        on_progress: &mut dyn FnMut(OcrProgress),
    ) -> Result<Vec<Region>, OcrError> {
        let regions = self.recognize(image)?;
        let total = regions.len();
        if total > 0 {
            let polygons = regions.iter().map(|r| r.polygon.clone()).collect();
            on_progress(OcrProgress::Detected {
                polygons,
                chunk_size: total,
            });
            on_progress(OcrProgress::Batch {
                regions: regions.clone(),
                processed: total,
                total,
            });
        }
        Ok(regions)
    }
}

#[derive(Debug, Error)]
pub enum DocumentError {
    #[error(transparent)]
    Decode(#[from] PageError),
    #[error("TIFF page {page}: {source}")]
    Recognize {
        page: usize,
        #[source]
        source: OcrError,
    },
}

/// Keep only results across pages. On failure return the page error, never partial success.
pub fn recognize_tiff(
    engine: &dyn OcrEngine,
    reader: impl Read + Seek,
) -> Result<Vec<OcrPage>, DocumentError> {
    pages(reader)?
        .map(|page| {
            let page = page?;
            let regions =
                engine
                    .recognize(&page.image)
                    .map_err(|source| DocumentError::Recognize {
                        page: page.number,
                        source,
                    })?;
            Ok(OcrPage {
                page: page.number,
                width_px: page.image.width(),
                height_px: page.image.height(),
                dpi: page.dpi,
                regions,
            })
        })
        .collect()
}
