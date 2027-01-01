//! Engine-neutral recognition of RGB images and display-oriented TIFF pages.
mod drawing;
mod oar;
pub use drawing::{
    IncrementalAnalysis, IncrementalRegionAnalyzer, analyze_regions, keep_dimension,
    parse_drawing_region,
};

use fastocr_preprocess::{PageError, pages};
use image::RgbImage;
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::{Read, Seek},
};
use thiserror::Error;

pub use oar::{OarEngine, REQUIRED_ASSET_FILES};

/// Optional wall-clock diagnostics. Never include drawing names or OCR text.
#[derive(Default)]
pub struct StageTimer(Option<std::time::Instant>);

impl StageTimer {
    pub fn start() -> Self {
        Self(
            (std::env::var_os("FASTOCR_TIMING").as_deref() == Some(std::ffi::OsStr::new("1")))
                .then(std::time::Instant::now),
        )
    }

    pub fn mark(&mut self, stage: &'static str) {
        if let Some(start) = &mut self.0 {
            eprintln!("fastocr_us {stage} {}", start.elapsed().as_micros());
            *start = std::time::Instant::now();
        }
    }
}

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
    /// Original token(s) before scan notation normalization or fragment recovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr_source: Option<String>,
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

    /// Recognize a single pre-cropped text region directly, bypassing full-page detection
    /// when supported by the engine.
    fn recognize_crop(&self, crop: &RgbImage) -> Result<Option<(String, f32)>, OcrError> {
        let regions = self.recognize(crop)?;
        let best = regions
            .into_iter()
            .filter_map(|r| {
                let text = r.text?;
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let score = r.recognition_confidence.unwrap_or(0.0);
                Some((trimmed.to_owned(), score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        Ok(best)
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

/// Merge a clean nominal region (e.g., `9.5`) with two vertically stacked tolerance deviation
/// regions immediately to its right (`0.0` above `-0.3`) into one `9.5 0.0/-0.3` region.
pub fn merge_adjacent_stacked_tolerances(regions: Vec<Region>) -> Vec<Region> {
    struct DevCandidate {
        idx: usize,
        bbox: (f32, f32, f32, f32),
        text: String,
        val: f64,
    }
    struct StackedPair {
        up_idx: usize,
        lo_idx: usize,
        up_text: String,
        lo_text: String,
        union: (f32, f32, f32, f32),
    }

    let n = regions.len();
    if n < 3 {
        return regions;
    }
    let bboxes: Vec<Option<(f32, f32, f32, f32)>> = regions
        .iter()
        .map(|r| polygon_raw_bbox(&r.polygon))
        .collect();
    let mut consumed = vec![false; n];
    let mut merged_into: Vec<Option<Region>> = vec![None; n];

    for i in 0..n {
        if consumed[i] {
            continue;
        }
        let (Some(nom_text), Some((nx0, ny0, nx1, ny1))) = (regions[i].text.as_deref(), bboxes[i])
        else {
            continue;
        };
        let Some(nom_clean) = parse_nominal_only(nom_text) else {
            continue;
        };
        let nh = (ny1 - ny0).max(8.0);
        let mut dev_candidates: Vec<DevCandidate> = Vec::new();
        for j in 0..n {
            if j == i || consumed[j] {
                continue;
            }
            let (Some(dtext), Some((dx0, dy0, dx1, dy1))) = (regions[j].text.as_deref(), bboxes[j])
            else {
                continue;
            };
            let dh = (dy1 - dy0).max(1.0);
            let dcy = (dy0 + dy1) * 0.5;
            if dh > nh * 0.78
                || dx0 < nx1 - nh * 0.35
                || dx0 > nx1 + nh * 0.95
                || dcy < ny0 - nh * 0.35
                || dcy > ny1 + nh * 0.35
            {
                continue;
            }
            if let Some((clean, val)) = parse_deviation_only(dtext) {
                dev_candidates.push(DevCandidate {
                    idx: j,
                    bbox: (dx0, dy0, dx1, dy1),
                    text: clean,
                    val,
                });
            }
        }
        if dev_candidates.len() < 2 {
            continue;
        }
        dev_candidates.sort_by(|a, b| {
            let ca = (a.bbox.1 + a.bbox.3) * 0.5;
            let cb = (b.bbox.1 + b.bbox.3) * 0.5;
            ca.total_cmp(&cb)
        });
        let mut found_pair: Option<StackedPair> = None;
        for a in 0..dev_candidates.len() {
            for b in (a + 1)..dev_candidates.len() {
                let up = &dev_candidates[a];
                let lo = &dev_candidates[b];
                let ucy = (up.bbox.1 + up.bbox.3) * 0.5;
                let lcy = (lo.bbox.1 + lo.bbox.3) * 0.5;
                let h_overlap = up.bbox.2.min(lo.bbox.2) - up.bbox.0.max(lo.bbox.0);
                let min_w = (up.bbox.2 - up.bbox.0).min(lo.bbox.2 - lo.bbox.0).max(1.0);
                if ucy < lcy && h_overlap >= min_w * 0.35 && lo.val < up.val {
                    found_pair = Some(StackedPair {
                        up_idx: up.idx,
                        lo_idx: lo.idx,
                        up_text: up.text.clone(),
                        lo_text: lo.text.clone(),
                        union: (
                            nx0.min(up.bbox.0).min(lo.bbox.0),
                            ny0.min(up.bbox.1).min(lo.bbox.1),
                            nx1.max(up.bbox.2).max(lo.bbox.2),
                            ny1.max(up.bbox.3).max(lo.bbox.3),
                        ),
                    });
                    break;
                }
            }
            if found_pair.is_some() {
                break;
            }
        }
        if let Some(pair) = found_pair {
            let (ux0, uy0, ux1, uy1) = pair.union;
            consumed[pair.up_idx] = true;
            consumed[pair.lo_idx] = true;
            let min_opt = |a: Option<f32>, b: Option<f32>, c: Option<f32>| match (a, b, c) {
                (Some(x), Some(y), Some(z)) => Some(x.min(y).min(z)),
                _ => None,
            };
            merged_into[i] = Some(Region {
                ocr_source: regions[i].ocr_source.clone(),
                text: Some(format!("{nom_clean} {}/{}", pair.up_text, pair.lo_text)),
                polygon: vec![
                    Point { x: ux0, y: uy0 },
                    Point { x: ux1, y: uy0 },
                    Point { x: ux1, y: uy1 },
                    Point { x: ux0, y: uy1 },
                ],
                detection_confidence: min_opt(
                    regions[i].detection_confidence,
                    regions[pair.up_idx].detection_confidence,
                    regions[pair.lo_idx].detection_confidence,
                ),
                recognition_confidence: min_opt(
                    regions[i].recognition_confidence,
                    regions[pair.up_idx].recognition_confidence,
                    regions[pair.lo_idx].recognition_confidence,
                ),
            });
        }
    }

    regions
        .into_iter()
        .zip(merged_into)
        .enumerate()
        .filter_map(|(idx, (orig, repl))| {
            if consumed[idx] {
                None
            } else {
                Some(repl.unwrap_or(orig))
            }
        })
        .collect()
}

fn polygon_raw_bbox(polygon: &[Point]) -> Option<(f32, f32, f32, f32)> {
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    let mut any = false;
    for p in polygon {
        if p.x.is_finite() && p.y.is_finite() {
            any = true;
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
    }
    any.then_some((x0, y0, x1, y1))
}

fn parse_nominal_only(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_prefix(['Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ', 'R', 'r', 'C', 'c'])
        .unwrap_or(trimmed)
        .trim_start();
    if digits.is_empty()
        || digits.starts_with('.')
        || digits.ends_with('.')
        || digits.bytes().filter(|&b| b == b'.').count() > 1
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    let val = digits.parse::<f64>().ok()?;
    (val.is_finite() && val > 0.0).then(|| trimmed.to_owned())
}

fn parse_deviation_only(text: &str) -> Option<(String, f64)> {
    let normalized = text.trim().replace('−', "-").replace(['O', 'o'], "0");
    if normalized.is_empty() {
        return None;
    }
    let (sign, rest) = if let Some(r) = normalized.strip_prefix('+') {
        (Some('+'), r.trim_start())
    } else if let Some(r) = normalized.strip_prefix('-') {
        (Some('-'), r.trim_start())
    } else {
        (None, normalized.as_str())
    };
    if rest.is_empty()
        || rest.ends_with('.')
        || rest.bytes().filter(|&b| b == b'.').count() > 1
        || !rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    let mag = rest.parse::<f64>().ok()?;
    if !mag.is_finite() || (sign.is_none() && mag != 0.0) {
        return None;
    }
    if mag == 0.0 {
        Some((rest.to_owned(), 0.0))
    } else if sign == Some('-') {
        Some((format!("-{rest}"), -mag))
    } else {
        Some((format!("+{rest}"), mag))
    }
}

/// Detect non-dimension CAD drawing graphics (solid triangular section arrows `↓ ↑ ← →`,
/// circled part balloons `③`/`⑤`, or severely truncated wide banners misread as 1-2 digits)
/// when OCR returns a bare 1-2 digit ASCII integer.
pub fn is_non_dimension_cad_graphic(
    image: &RgbImage,
    polygon: &[Point],
    raw_text: Option<&str>,
) -> bool {
    let raw = raw_text.map(str::trim).unwrap_or_default();
    if raw.is_empty() || raw.len() > 2 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let (img_w, img_h) = image.dimensions();
    let Some((x0, y0, x1, y1)) = polygon_clamped_bbox(polygon, img_w, img_h) else {
        return false;
    };
    let bw = x1.saturating_sub(x0);
    let bh = y1.saturating_sub(y0);
    if bw < 4 || bh < 4 {
        return false;
    }

    if (bw as f32) >= (bh as f32) * 2.5 {
        return true;
    }

    has_solid_section_arrow(image, x0, y0, x1, y1)
        || (has_circled_balloon(image, x0, y0, x1, y1) && enclosing_cell(image, polygon).is_none())
}

/// Returns `true` when OCR text is explicitly wrapped in critical-dimension brackets (`[310.0]`
/// or fullwidth `［310.0］`) containing at least one ASCII digit.
pub fn is_bracketed_critical_text(raw_text: Option<&str>) -> bool {
    let trimmed = raw_text.map(str::trim).unwrap_or_default();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .or_else(|| {
            trimmed
                .strip_prefix('［')
                .and_then(|s| s.strip_suffix('］'))
        });
    inner.is_some_and(|s| s.chars().any(|ch| ch.is_ascii_digit()))
}

/// Detects CAD basic/critical dimensions enclosed in a closed 4-sided rectangular border
/// (or explicitly bracketed `[...]`) so coarse tape-measure rules do not override V.C/M.M.
pub fn is_boxed_critical_dimension(
    image: &RgbImage,
    polygon: &[Point],
    raw_text: Option<&str>,
) -> bool {
    is_bracketed_critical_text(raw_text) || enclosing_cell(image, polygon).is_some()
}

#[derive(Clone, Copy)]
struct Cell {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

fn enclosing_cell(image: &RgbImage, polygon: &[Point]) -> Option<Cell> {
    search_cell(image, polygon, None)
}

// Only the GDT path may search beyond the normal critical-box margin.
// A wide tolerance cell still needs a separate inked symbol compartment.
fn search_cell(
    image: &RgbImage,
    polygon: &[Point],
    margin_half_heights: Option<u32>,
) -> Option<Cell> {
    let wide = margin_half_heights.is_some();
    let (img_w, img_h) = image.dimensions();
    let (x0, y0, x1, y1) = polygon_clamped_bbox(polygon, img_w, img_h)?;
    let bw = x1.saturating_sub(x0);
    let bh = y1.saturating_sub(y0);
    if bw < 12 || bh < 12 {
        return None;
    }

    // Last resort for skewed feature-control frames only. The caller also
    // verifies the closed, inked symbol compartment alongside this cell.
    let skew = margin_half_heights == Some(5);
    let pad = if skew {
        bh
    } else {
        4_u32.max(((bw.min(bh) as f32) * 0.50).round() as u32)
    };
    let xpad = margin_half_heights.map_or(pad, |m| bh.saturating_mul(m) / 2);
    let cx0 = x0.saturating_sub(xpad);
    let cy0 = y0.saturating_sub(pad);
    let cx1 = x1.saturating_add(xpad).min(img_w);
    let cy1 = (y1 + pad).min(img_h);
    let cw = cx1.saturating_sub(cx0) as usize;
    let ch = cy1.saturating_sub(cy0) as usize;
    if cw < 16 || ch < 16 || u64::from(cw as u32) * u64::from(ch as u32) > 500_000 {
        return None;
    }

    let mut dark = Vec::with_capacity(cw * ch);
    let raw_img = image.as_raw();
    let img_stride = img_w as usize * 3;
    let byte_x0 = cx0 as usize * 3;
    let byte_len = cw * 3;
    for ry in 0..ch {
        let row_off = (cy0 as usize + ry) * img_stride + byte_x0;
        for px in raw_img[row_off..row_off + byte_len].as_chunks::<3>().0 {
            let luma =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8;
            dark.push(luma < 180);
        }
    }

    let drift = if skew {
        (bh as usize / 16).clamp(2, 5)
    } else {
        1
    };
    let row_stride = cw + 1;
    let col_stride = ch + 1;
    let mut h_prefix = vec![0_u32; ch * row_stride];
    let mut dark_row_prefix = vec![0_u32; ch * row_stride];
    for y in 0..ch {
        let mut h_acc = 0_u32;
        let mut d_acc = 0_u32;
        for x in 0..cw {
            let y_lo = y.saturating_sub(drift);
            let y_hi = (y + drift).min(ch - 1);
            let h_on = (y_lo..=y_hi).any(|yy| dark[yy * cw + x]);
            if h_on {
                h_acc += 1;
            }
            if dark[y * cw + x] {
                d_acc += 1;
            }
            h_prefix[y * row_stride + x + 1] = h_acc;
            dark_row_prefix[y * row_stride + x + 1] = d_acc;
        }
    }

    let mut v_prefix = vec![0_u32; cw * col_stride];
    for x in 0..cw {
        let mut v_acc = 0_u32;
        for y in 0..ch {
            let x_lo = x.saturating_sub(drift);
            let x_hi = (x + drift).min(cw - 1);
            let v_on = (x_lo..=x_hi).any(|xx| dark[y * cw + xx]);
            if v_on {
                v_acc += 1;
            }
            v_prefix[x * col_stride + y + 1] = v_acc;
        }
    }

    let h_cov = |y: usize, xs: usize, xe: usize| -> f32 {
        if xe < xs {
            return 0.0;
        }
        let base = y * row_stride;
        let hits = h_prefix[base + xe + 1] - h_prefix[base + xs];
        hits as f32 / (xe - xs + 1) as f32
    };
    let v_cov = |x: usize, ys: usize, ye: usize| -> f32 {
        if ye < ys {
            return 0.0;
        }
        let base = x * col_stride;
        let hits = v_prefix[base + ye + 1] - v_prefix[base + ys];
        hits as f32 / (ye - ys + 1) as f32
    };

    let lx0 = (x0 - cx0) as usize;
    let ly0 = (y0 - cy0) as usize;
    let lx1 = (x1 - cx0).saturating_sub(1) as usize;
    let ly1 = (y1 - cy0).saturating_sub(1) as usize;
    let cx = (lx0 + lx1) / 2;
    let cy = (ly0 + ly1) / 2;

    let bw_us = bw as usize;
    let mid_x0 = (lx0 + (bw_us * 12) / 100).min(cw - 1);
    let mid_x1 = lx1.saturating_sub((bw_us * 12) / 100).min(cw - 1);
    if mid_x1 <= mid_x0 {
        return None;
    }

    let min_half_h = ((bh as f32 * 0.18).round() as usize).max(4);
    let min_half_w = ((bw as f32 * 0.15).round() as usize).max(4);
    let top_end = cy.saturating_sub(min_half_h);
    let bot_start = (cy + min_half_h).min(ch - 1);

    let top_ys: Vec<usize> = (0..=top_end)
        .filter(|&y| h_cov(y, mid_x0, mid_x1) >= 0.84)
        .collect();
    let bot_ys: Vec<usize> = (bot_start..ch)
        .filter(|&y| h_cov(y, mid_x0, mid_x1) >= 0.84)
        .collect();
    if top_ys.is_empty() || bot_ys.is_empty() {
        return None;
    }

    let min_fh = ((bh as f32 * 0.45).round() as usize).max(10);
    let max_fh = if skew {
        bh as usize * 5 / 2
    } else if wide {
        bh as usize * 2
    } else {
        ((bh as f32 * 1.65).round() as usize).max(min_fh)
    };
    let min_fw = ((bw as f32 * 0.50).round() as usize).max(10);
    let max_fw = if skew {
        bw_us * 4
    } else if wide {
        bw_us * 3
    } else {
        ((bw as f32 * 1.65).round() as usize).max(min_fw)
    };
    let left_end = cx.saturating_sub(min_half_w);
    let right_start = (cx + min_half_w).min(cw - 1);

    for &ty in &top_ys {
        for &by in &bot_ys {
            if by <= ty {
                continue;
            }
            let fh = by - ty;
            if fh < min_fh || fh > max_fh {
                continue;
            }

            let mut best_lx = None;
            let mut best_lc = 0.0_f32;
            for x in 0..=left_end {
                let c = v_cov(x, ty, by);
                // An unrelated extension line can have the same coverage.
                // Break ties toward the text boundary, not the search margin.
                if c > best_lc
                    || (c == best_lc
                        && best_lx.is_some_and(|old: usize| x.abs_diff(lx0) < old.abs_diff(lx0)))
                {
                    best_lc = c;
                    best_lx = Some(x);
                }
            }
            if best_lc < 0.88 {
                continue;
            }

            let mut best_rx = None;
            let mut best_rc = 0.0_f32;
            for x in right_start..cw {
                let c = v_cov(x, ty, by);
                if c > best_rc
                    || (c == best_rc
                        && best_rx.is_some_and(|old: usize| x.abs_diff(lx1) < old.abs_diff(lx1)))
                {
                    best_rc = c;
                    best_rx = Some(x);
                }
            }
            if best_rc < 0.88 {
                continue;
            }

            let (Some(lx), Some(rx)) = (best_lx, best_rx) else {
                continue;
            };
            if rx <= lx {
                continue;
            }
            let fw = rx - lx;
            if fw < min_fw || fw > max_fw {
                continue;
            }
            if h_cov(ty, lx, rx) < 0.88 || h_cov(by, lx, rx) < 0.88 {
                continue;
            }

            let iy0 = ty + 3;
            let iy1 = by.saturating_sub(3);
            let ix0 = lx + 3;
            let ix1 = rx.saturating_sub(3);
            if iy1 > iy0 && ix1 > ix0 {
                let mut dark_cnt = 0_u32;
                for y in iy0..=iy1 {
                    let base = y * row_stride;
                    dark_cnt += dark_row_prefix[base + ix1 + 1] - dark_row_prefix[base + ix0];
                }
                let area = ((iy1 - iy0 + 1) * (ix1 - ix0 + 1)) as f32;
                if (dark_cnt as f32 / area) >= 0.92 {
                    continue;
                }
            }

            return Some(Cell {
                left: cx0 + lx as u32,
                top: cy0 + ty as u32,
                right: cx0 + rx as u32,
                bottom: cy0 + by as u32,
            });
        }
    }

    None
}

fn polygon_clamped_bbox(polygon: &[Point], img_w: u32, img_h: u32) -> Option<(u32, u32, u32, u32)> {
    if img_w < 4 || img_h < 4 {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for pt in polygon {
        if pt.x.is_finite() && pt.y.is_finite() {
            any = true;
            min_x = min_x.min(pt.x);
            min_y = min_y.min(pt.y);
            max_x = max_x.max(pt.x);
            max_y = max_y.max(pt.y);
        }
    }
    if !any {
        return None;
    }
    let x0 = (min_x.floor() as i64).clamp(0, i64::from(img_w)) as u32;
    let y0 = (min_y.floor() as i64).clamp(0, i64::from(img_h)) as u32;
    let x1 = (max_x.ceil() as i64).clamp(0, i64::from(img_w)) as u32;
    let y1 = (max_y.ceil() as i64).clamp(0, i64::from(img_h)) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

fn is_dark_pixel(image: &RgbImage, x: u32, y: u32, threshold: u32) -> bool {
    let [r, g, b] = image.get_pixel(x, y).0;
    let luma = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8;
    luma < threshold
}

fn has_solid_section_arrow(image: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    let (img_w, img_h) = image.dimensions();
    let pad = 8_u32;
    let cx0 = x0.saturating_sub(pad);
    let cy0 = y0.saturating_sub(pad);
    let cx1 = (x1 + pad).min(img_w);
    let cy1 = (y1 + pad).min(img_h);
    let cw = cx1.saturating_sub(cx0) as usize;
    let ch = cy1.saturating_sub(cy0) as usize;
    if cw < 16 || ch < 16 || u64::from(cw as u32) * u64::from(ch as u32) > 250_000 {
        return false;
    }

    let mut dark = Vec::with_capacity(cw * ch);
    let raw_img = image.as_raw();
    let img_stride = img_w as usize * 3;
    let byte_x0 = cx0 as usize * 3;
    let byte_len = cw * 3;
    for ry in 0..ch {
        let row_off = (cy0 as usize + ry) * img_stride + byte_x0;
        for px in raw_img[row_off..row_off + byte_len].as_chunks::<3>().0 {
            let luma =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8;
            dark.push(luma < 185);
        }
    }

    // Check vertical arrow (rows x cols) then horizontal arrow (cols x rows).
    if detect_taper_along_axis(&dark, ch, cw, true) {
        return true;
    }
    detect_taper_along_axis(&dark, ch, cw, false)
}

fn detect_taper_along_axis(dark: &[bool], h: usize, w: usize, by_rows: bool) -> bool {
    let (len, cross) = if by_rows { (h, w) } else { (w, h) };
    let mut max_runs = Vec::with_capacity(len);
    let mut centers = Vec::with_capacity(len);

    for i in 0..len {
        let mut best_len = 0usize;
        let mut best_center = -1.0_f32;
        let mut cur = 0usize;
        let mut start = 0usize;
        for j in 0..cross {
            let is_on = if by_rows {
                dark[i * w + j]
            } else {
                dark[j * w + i]
            };
            if is_on {
                if cur == 0 {
                    start = j;
                }
                cur += 1;
                if cur > best_len {
                    best_len = cur;
                    best_center = start as f32 + cur as f32 * 0.5;
                }
            } else {
                cur = 0;
            }
        }
        max_runs.push(best_len);
        centers.push(best_center);
    }

    let max_peak = (cross * 7) / 10;
    for forward in [true, false] {
        let mut i = 0usize;
        while i < len {
            let idx = if forward { i } else { len - 1 - i };
            let peak = max_runs[idx];
            let at = |k: usize| if forward { k } else { len - 1 - k };
            let stem = peak >= 7
                && i >= 4
                && (i - 4..i).all(|k| {
                    (1..=peak / 2).contains(&max_runs[at(k)])
                        && (centers[at(k)] - centers[idx]).abs() <= 1.5
                });
            if (peak >= 13 || stem) && peak <= max_peak {
                let mut j = i;
                while j + 1 < len {
                    let prev_idx = if forward { j } else { len - 1 - j };
                    let next_idx = if forward { j + 1 } else { len - 2 - j };
                    if max_runs[next_idx] >= 2 && max_runs[next_idx] <= max_runs[prev_idx] + 2 {
                        j += 1;
                    } else {
                        break;
                    }
                }
                let tail_idx = if forward { j } else { len - 1 - j };
                let tail = max_runs[tail_idx];
                let span = j - i + 1;
                // For a narrow arrow require both a centered stem before
                // the base and a transverse rule immediately at the tip.
                let small_arrow = stem && j + 1 < len && max_runs[at(j + 1)] * 4 >= cross * 3;
                if span >= 22 && tail * 100 <= peak * 45 && (peak >= 13 || small_arrow) {
                    let mut min_c = f32::INFINITY;
                    let mut max_c = f32::NEG_INFINITY;
                    for k in i..=j {
                        let k_idx = if forward { k } else { len - 1 - k };
                        let c = centers[k_idx];
                        if c >= 0.0 {
                            min_c = min_c.min(c);
                            max_c = max_c.max(c);
                        }
                    }
                    if min_c.is_finite() && (max_c - min_c) <= 7.0 {
                        return true;
                    }
                }
                i = if peak < 13 { i + 1 } else { j + 1 };
            } else {
                i += 1;
            }
        }
    }
    false
}

fn has_circled_balloon(image: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    let bw = x1.saturating_sub(x0);
    let bh = y1.saturating_sub(y0);
    if bw < 20 || bh < 20 {
        return false;
    }
    let aspect = bw as f32 / bh as f32;
    if !(0.55..=1.55).contains(&aspect) {
        return false;
    }

    let (img_w, img_h) = image.dimensions();
    let pad = 24_u32.max(((bw.max(bh) as f32) * 0.38).round() as u32);
    let cx0 = x0.saturating_sub(pad);
    let cy0 = y0.saturating_sub(pad);
    let cx1 = (x1 + pad).min(img_w);
    let cy1 = (y1 + pad).min(img_h);
    let cw = cx1.saturating_sub(cx0) as usize;
    let ch = cy1.saturating_sub(cy0) as usize;
    if cw < 12 || ch < 12 || u64::from(cw as u32) * u64::from(ch as u32) > 250_000 {
        return false;
    }

    let mut raw = Vec::with_capacity(cw * ch);
    let raw_img = image.as_raw();
    let img_stride = img_w as usize * 3;
    let byte_x0 = cx0 as usize * 3;
    let byte_len = cw * 3;
    for ry in 0..ch {
        let row_off = (cy0 as usize + ry) * img_stride + byte_x0;
        for px in raw_img[row_off..row_off + byte_len].as_chunks::<3>().0 {
            let luma =
                (77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2])) >> 8;
            raw.push(luma < 195);
        }
    }
    // 1px 4-neighbor dilation closes tiny scan breaks along circular balloon outlines.
    let mut dilated = raw.clone();
    for y in 0..ch {
        for x in 0..cw {
            if !raw[y * cw + x] {
                continue;
            }
            if y > 0 {
                dilated[(y - 1) * cw + x] = true;
            }
            if y + 1 < ch {
                dilated[(y + 1) * cw + x] = true;
            }
            if x > 0 {
                dilated[y * cw + (x - 1)] = true;
            }
            if x + 1 < cw {
                dilated[y * cw + (x + 1)] = true;
            }
        }
    }

    let mut visited = vec![false; cw * ch];
    let mut queue = VecDeque::new();
    for x in 0..cw {
        for y in [0, ch - 1] {
            let idx = y * cw + x;
            if !dilated[idx] && !visited[idx] {
                visited[idx] = true;
                queue.push_back((x, y));
            }
        }
    }
    for y in 0..ch {
        for x in [0, cw - 1] {
            let idx = y * cw + x;
            if !dilated[idx] && !visited[idx] {
                visited[idx] = true;
                queue.push_back((x, y));
            }
        }
    }
    while let Some((x, y)) = queue.pop_front() {
        let neighbors = [
            x.checked_sub(1).map(|nx| (nx, y)),
            (x + 1 < cw).then_some((x + 1, y)),
            y.checked_sub(1).map(|ny| (x, ny)),
            (y + 1 < ch).then_some((x, y + 1)),
        ];
        for (nx, ny) in neighbors.into_iter().flatten() {
            let idx = ny * cw + nx;
            if !dilated[idx] && !visited[idx] {
                visited[idx] = true;
                queue.push_back((nx, ny));
            }
        }
    }

    let ix0 = (x0 - cx0) as usize;
    let iy0 = (y0 - cy0) as usize;
    let ix1 = (x1 - cx0) as usize;
    let iy1 = (y1 - cy0) as usize;
    let mut inner_enclosed = 0usize;
    let mut inner_total = 0usize;
    let mut enc_min_x = cw;
    let mut enc_min_y = ch;
    let mut enc_max_x = 0usize;
    let mut enc_max_y = 0usize;

    for y in 0..ch {
        for x in 0..cw {
            let idx = y * cw + x;
            let enclosed = !dilated[idx] && !visited[idx];
            if y >= iy0 && y < iy1 && x >= ix0 && x < ix1 {
                inner_total += 1;
                if enclosed {
                    inner_enclosed += 1;
                }
            }
            if enclosed {
                enc_min_x = enc_min_x.min(x);
                enc_min_y = enc_min_y.min(y);
                enc_max_x = enc_max_x.max(x);
                enc_max_y = enc_max_y.max(y);
            }
        }
    }
    if inner_total == 0 || inner_enclosed == 0 {
        return false;
    }
    let enc_ratio = inner_enclosed as f32 / inner_total as f32;
    let ew = (enc_max_x - enc_min_x + 1) as f32;
    let eh = (enc_max_y - enc_min_y + 1) as f32;
    let bmin = bw.min(bh) as f32;
    let bmax = bw.max(bh) as f32;
    let enc_aspect = ew / eh.max(1.0);
    enc_ratio >= 0.40
        && ew.min(eh) >= 0.75 * bmin
        && ew.max(eh) <= 1.85 * bmax
        && (0.70..=1.40).contains(&enc_aspect)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCropEngine(Vec<Region>);

    impl OcrEngine for MockCropEngine {
        fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn default_recognize_crop_trims_ignores_empty_and_picks_highest_confidence() {
        let img = RgbImage::new(32, 16);
        let engine = MockCropEngine(vec![
            Region {
                ocr_source: None,
                text: Some("   ".to_owned()),
                polygon: Vec::new(),
                detection_confidence: Some(0.99),
                recognition_confidence: Some(0.99),
            },
            Region {
                ocr_source: None,
                text: Some(" 25.0 ".to_owned()),
                polygon: Vec::new(),
                detection_confidence: Some(0.9),
                recognition_confidence: Some(0.82),
            },
            Region {
                ocr_source: None,
                text: Some(" Ø25.0 ".to_owned()),
                polygon: Vec::new(),
                detection_confidence: Some(0.9),
                recognition_confidence: Some(0.96),
            },
        ]);
        assert_eq!(
            engine.recognize_crop(&img).unwrap(),
            Some(("Ø25.0".to_owned(), 0.96))
        );

        let empty_engine = MockCropEngine(vec![Region {
            ocr_source: None,
            text: Some("  ".to_owned()),
            polygon: Vec::new(),
            detection_confidence: None,
            recognition_confidence: None,
        }]);
        assert_eq!(empty_engine.recognize_crop(&img).unwrap(), None);
    }

    fn rect_points(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Point> {
        vec![
            Point { x: x0, y: y0 },
            Point { x: x1, y: y0 },
            Point { x: x1, y: y1 },
            Point { x: x0, y: y1 },
        ]
    }

    fn draw_dark(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) {
        let dark = image::Rgb([15, 15, 15]);
        for y in y0..y1.min(img.height()) {
            for x in x0..x1.min(img.width()) {
                img.put_pixel(x, y, dark);
            }
        }
    }

    #[test]
    fn narrow_arrow_needs_a_stem_and_a_transverse_line() {
        let mut im = RgbImage::from_pixel(60, 70, image::Rgb([255; 3]));
        for y in 0..24 {
            let half = 4 - y / 6;
            draw_dark(&mut im, 30 - half, 20 + y, 30 + half, 21 + y);
        }
        draw_dark(&mut im, 29, 10, 31, 20);
        assert!(!has_solid_section_arrow(&im, 23, 20, 37, 42));
        draw_dark(&mut im, 8, 44, 52, 45);
        assert!(has_solid_section_arrow(&im, 23, 20, 37, 42));
    }

    #[test]
    fn cad_graphic_filter_rejects_arrows_balloons_and_banners_but_keeps_plain_dims() {
        // 1. Vertical downward section arrow (60x130, misread "1")
        let mut img_v = RgbImage::from_pixel(120, 180, image::Rgb([255, 255, 255]));
        draw_dark(&mut img_v, 54, 20, 66, 85); // stem
        for dy in 0..50 {
            let half = (dy * 18) / 50;
            draw_dark(
                &mut img_v,
                60 - half,
                85 + (50 - dy),
                60 + half + 1,
                86 + (50 - dy),
            );
        }
        assert!(is_non_dimension_cad_graphic(
            &img_v,
            &rect_points(30.0, 18.0, 90.0, 148.0),
            Some("1")
        ));
        // Decimal dimension in same box must never be flagged
        assert!(!is_non_dimension_cad_graphic(
            &img_v,
            &rect_points(30.0, 18.0, 90.0, 148.0),
            Some("23.0")
        ));

        // 2. Horizontal leftward arrow (220x100, misread "13")
        let mut img_h = RgbImage::from_pixel(260, 140, image::Rgb([255, 255, 255]));
        draw_dark(&mut img_h, 90, 65, 230, 75);
        for dx in 0..50 {
            let half = (dx * 18) / 50;
            draw_dark(&mut img_h, 40 + dx, 70 - half, 41 + dx, 70 + half + 1);
        }
        assert!(is_non_dimension_cad_graphic(
            &img_h,
            &rect_points(20.0, 20.0, 240.0, 120.0),
            Some("13")
        ));

        // 3. Circled part balloon (90x100 around "5")
        let mut img_b = RgbImage::from_pixel(200, 200, image::Rgb([255, 255, 255]));
        let (cx, cy, r) = (100.0_f32, 100.0_f32, 46.0_f32);
        for y in 0..200 {
            for x in 0..200 {
                let d = ((x as f32 - cx).hypot(y as f32 - cy) - r).abs();
                if d <= 2.5 {
                    img_b.put_pixel(x, y, image::Rgb([10, 10, 10]));
                }
            }
        }
        assert!(is_non_dimension_cad_graphic(
            &img_b,
            &rect_points(55.0, 50.0, 145.0, 150.0),
            Some("5")
        ));

        // 4. Wide banner truncated to 2 digits (350x100, "77")
        let img_w = RgbImage::from_pixel(400, 140, image::Rgb([255, 255, 255]));
        assert!(is_non_dimension_cad_graphic(
            &img_w,
            &rect_points(20.0, 20.0, 370.0, 120.0),
            Some("77")
        ));

        // 5. Plain open bare integer (84x66, "68" with open strokes)
        let mut img_plain = RgbImage::from_pixel(200, 140, image::Rgb([255, 255, 255]));
        draw_dark(&mut img_plain, 70, 50, 76, 86);
        draw_dark(&mut img_plain, 100, 50, 106, 86);
        assert!(!is_non_dimension_cad_graphic(
            &img_plain,
            &rect_points(58.0, 35.0, 142.0, 101.0),
            Some("68")
        ));
    }

    #[test]
    fn boxed_critical_detector_distinguishes_closed_frames_and_brackets_from_open_dims() {
        let white = image::Rgb([255, 255, 255]);

        // 1. Crisp 4-sided rectangular frame around text "310.0"
        let mut img_box = RgbImage::from_pixel(240, 140, white);
        draw_dark(&mut img_box, 40, 32, 190, 35); // top
        draw_dark(&mut img_box, 40, 92, 190, 95); // bottom
        draw_dark(&mut img_box, 40, 32, 43, 95); // left
        draw_dark(&mut img_box, 187, 32, 190, 95); // right
        // Put sample glyph strokes inside
        draw_dark(&mut img_box, 80, 48, 92, 80);
        draw_dark(&mut img_box, 110, 48, 130, 80);
        assert!(is_boxed_critical_dimension(
            &img_box,
            &rect_points(34.0, 26.0, 196.0, 102.0),
            Some("310.0"),
        ));

        // 2. Hatched interior inside a 4-sided critical box (vertical stripes ~65% fill)
        let mut img_hatch = RgbImage::from_pixel(240, 140, white);
        draw_dark(&mut img_hatch, 45, 34, 175, 37);
        draw_dark(&mut img_hatch, 45, 90, 175, 93);
        draw_dark(&mut img_hatch, 45, 34, 48, 93);
        draw_dark(&mut img_hatch, 172, 34, 175, 93);
        for x in (50..170).step_by(4) {
            draw_dark(&mut img_hatch, x, 38, x + 2, 89);
        }
        assert!(is_boxed_critical_dimension(
            &img_hatch,
            &rect_points(38.0, 28.0, 182.0, 100.0),
            Some("49.0"),
        ));

        // 3. Single dimension line underneath (unboxed 967.0) -> false
        let mut img_line = RgbImage::from_pixel(240, 140, white);
        draw_dark(&mut img_line, 20, 95, 220, 98);
        draw_dark(&mut img_line, 80, 50, 95, 82);
        assert!(!is_boxed_critical_dimension(
            &img_line,
            &rect_points(40.0, 34.0, 195.0, 104.0),
            Some("967.0"),
        ));

        // 4. Solid black filled rectangle -> false
        let mut img_solid = RgbImage::from_pixel(240, 140, white);
        draw_dark(&mut img_solid, 40, 32, 190, 95);
        assert!(!is_boxed_critical_dimension(
            &img_solid,
            &rect_points(34.0, 26.0, 196.0, 102.0),
            Some("310.0"),
        ));

        // 5. Explicit brackets on blank image -> true; non-digit brackets -> false
        let blank = RgbImage::from_pixel(240, 140, white);
        assert!(is_boxed_critical_dimension(
            &blank,
            &rect_points(34.0, 26.0, 196.0, 102.0),
            Some("[310.0]"),
        ));
        assert!(!is_boxed_critical_dimension(
            &blank,
            &rect_points(34.0, 26.0, 196.0, 102.0),
            Some("[NOTE]"),
        ));
    }

    #[test]
    fn merge_adjacent_stacked_tolerances_combines_nominal_and_deviations() {
        let make_region = |text: &str, x0: f32, y0: f32, x1: f32, y1: f32, conf: f32| Region {
            ocr_source: None,
            text: Some(text.to_owned()),
            polygon: rect_points(x0, y0, x1, y1),
            detection_confidence: Some(conf),
            recognition_confidence: Some(conf),
        };
        let input = vec![
            make_region("9.5", 2416.0, 238.0, 2564.0, 353.0, 0.95),
            make_region("0.0", 2540.0, 255.0, 2610.0, 304.0, 0.88),
            make_region("-0.3", 2545.0, 286.0, 2617.0, 335.0, 0.82),
            make_region("15.0", 100.0, 500.0, 260.0, 595.0, 0.98),
        ];
        let merged = merge_adjacent_stacked_tolerances(input);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].text.as_deref(), Some("9.5 0.0/-0.3"));
        assert_eq!(merged[0].recognition_confidence, Some(0.82));
        assert_eq!(merged[1].text.as_deref(), Some("15.0"));
    }
}
