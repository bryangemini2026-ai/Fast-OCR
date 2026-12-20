//! Page context shared by streaming preview, final GUI recognition and CLI export.
use fastocr_parse::{
    Kind, ParsedDimension, ReviewReason, Status, TextRegionBox, is_border_position_label,
    is_dimension_related, parse_dimension, promote_adjacent_gdt_frames,
};
use image::RgbImage;

use crate::{
    Cell, Point, Region, enclosing_cell, is_dark_pixel, is_non_dimension_cad_graphic,
    polygon_clamped_bbox, polygon_raw_bbox,
};

fn review(parsed: &mut ParsedDimension<'_>) {
    parsed.status = Status::NeedsReview;
    if !parsed
        .review_reasons
        .contains(&ReviewReason::RequiresContext)
    {
        parsed.review_reasons.push(ReviewReason::RequiresContext);
    }
}

/// A single digit can be read upside down even with high model confidence.
/// A stray leader before a metric thread may hide it from the normal parser.
pub fn parse_drawing_region(
    text: Option<&str>,
    detection: Option<f32>,
    recognition: Option<f32>,
) -> ParsedDimension<'_> {
    let mut parsed = parse_dimension(text, detection, recognition);
    let raw = text.unwrap_or_default().trim();
    if matches!(raw, "6" | "9") {
        review(&mut parsed);
    } else if parsed.kind == Kind::Unknown
        && let Some(thread) = raw.strip_prefix(['.', '-'])
        && thread.starts_with('M')
    {
        let mut candidate = parse_dimension(Some(thread), detection, recognition);
        if candidate.kind == Kind::Thread {
            candidate.raw_text = text;
            review(&mut candidate);
            return candidate;
        }
    }
    parsed
}

// Support a few degrees of scan skew without treating a broken edge as a frame.
fn ruled_line(
    image: &RgbImage,
    from: u32,
    to: u32,
    offset: u32,
    vertical: bool,
    radius: u32,
) -> bool {
    let limit = if vertical {
        image.width()
    } else {
        image.height()
    };
    let lo = offset.saturating_sub(radius);
    let hi = offset.saturating_add(radius).min(limit.saturating_sub(1));
    let hits = (from..=to)
        .filter(|&pos| {
            (lo..=hi).any(|d| {
                let (x, y) = if vertical { (d, pos) } else { (pos, d) };
                is_dark_pixel(image, x, y, 165)
            })
        })
        .count();
    hits * 10 >= (to - from + 1) as usize * 9
}

// A tolerance cell has a separate, roughly square, inked symbol compartment
// sharing its left edge. A lone rectangle around a decimal is insufficient.
fn symbol_cell(image: &RgbImage, cell: Cell) -> Option<Cell> {
    let Cell {
        left,
        top,
        right,
        bottom,
    } = cell;
    let h = bottom - top;
    let w = right - left;
    if h < 12 || w < h || w > 4 * h || left < h * 3 / 4 {
        return None;
    }
    let radius = (h / 28).clamp(1, 5);
    let x0 = (left.saturating_sub(h * 13 / 10)..=left - h * 3 / 4)
        .rev()
        .find(|&x| {
            ruled_line(image, top, bottom, x, true, radius)
                && ruled_line(image, x, left, top, false, radius)
                && ruled_line(image, x, left, bottom, false, radius)
        })?;
    let pad = h / 6;
    let ink = (top + pad..bottom - pad)
        .map(|y| {
            (x0 + pad..left - pad)
                .filter(|&x| is_dark_pixel(image, x, y, 150))
                .count()
        })
        .sum::<usize>();
    (ink >= h as usize && ink < (h * h / 3) as usize).then_some(Cell {
        left: x0,
        top,
        right: left,
        bottom,
    })
}

pub struct DrawingAnalysis<'a> {
    pub boxes: Vec<TextRegionBox<'a>>,
    pub parsed: Vec<ParsedDimension<'a>>,
    pub symbol_only: Vec<bool>,
}

pub fn analyze_regions<'a>(image: &RgbImage, regions: &'a [Region]) -> DrawingAnalysis<'a> {
    let boxes: Vec<_> = regions
        .iter()
        .map(|r| {
            (
                r.text.as_deref(),
                polygon_raw_bbox(&r.polygon).unwrap_or_default(),
            )
        })
        .collect();
    let mut parsed: Vec<_> = regions
        .iter()
        .map(|r| {
            parse_drawing_region(
                r.text.as_deref(),
                r.detection_confidence,
                r.recognition_confidence,
            )
        })
        .collect();
    promote_adjacent_gdt_frames(&boxes, &mut parsed);
    let mut symbol_only = vec![false; regions.len()];
    for (i, p) in parsed.iter_mut().enumerate() {
        if !matches!(p.kind, Kind::Length | Kind::Diameter | Kind::GdtFrame)
            || p.tolerance.is_some()
            || !p.raw_text.is_some_and(|t| t.contains('.'))
            || (p.kind != Kind::GdtFrame && !p.nominal.is_some_and(|v| v > 0.0 && v < 1.0))
        {
            continue;
        }
        let Some(cell) =
            enclosing_cell(image, &regions[i].polygon).and_then(|c| symbol_cell(image, c))
        else {
            continue;
        };
        let mut glyph = None;
        let mut numeric_neighbor = false;
        for (j, (text, (x0, y0, x1, y1))) in boxes.iter().enumerate() {
            let x = (x0 + x1) * 0.5;
            let y = (y0 + y1) * 0.5;
            if i == j
                || x <= cell.left as f32
                || x >= cell.right as f32
                || y <= cell.top as f32
                || y >= cell.bottom as f32
            {
                continue;
            }
            // Do not consume a real numeric column in a parts list.
            if let Some(t) = text
                && t.bytes().any(|b| b.is_ascii_digit())
            {
                if t.len() != 1 || regions[j].detection_confidence.is_none_or(|c| c >= 0.75) {
                    numeric_neighbor = true;
                    break;
                }
                glyph = Some(j);
            }
        }
        if !numeric_neighbor {
            if let Some(j) = glyph {
                symbol_only[j] = true;
            }
            p.kind = Kind::GdtFrame;
            p.nominal = None;
            review(p);
        }
    }
    DrawingAnalysis {
        boxes,
        parsed,
        symbol_only,
    }
}

// A short dimension near the sheet edge normally has a single baseline below
// it (on the right for vertical text). Zone labels lie between two frame rules.
fn has_dimension_line(image: &RgbImage, polygon: &[Point]) -> bool {
    let Some((x0, y0, x1, y1)) = polygon_clamped_bbox(polygon, image.width(), image.height())
    else {
        return false;
    };
    if !(10..=1024).contains(&(x1 - x0)) || !(10..=1024).contains(&(y1 - y0)) {
        return false;
    }
    for (a, b, c, d, limit, vertical) in [
        (x0, x1, y0, y1, image.height(), false),
        (y0, y1, x0, x1, image.width(), true),
    ] {
        let span = d - c;
        let mid = c + span / 2;
        let start = a + (b - a) / 6;
        let end = b - 1 - (b - a) / 6;
        let line =
            |offset| ruled_line(image, start, end, offset, vertical, (span / 40).clamp(1, 3));
        let near = span * 2 / 5;
        let far = span * 4 / 5;
        if (mid + near..=(mid + far).min(limit - 1)).any(line)
            && !(mid.saturating_sub(far)..=mid.saturating_sub(near)).any(line)
        {
            return true;
        }
    }
    false
}

pub fn keep_dimension(image: &RgbImage, region: &Region, parsed: &ParsedDimension<'_>) -> bool {
    let text = region.text.as_deref();
    if !is_dimension_related(parsed) || is_non_dimension_cad_graphic(image, &region.polygon, text) {
        return false;
    }
    let n = region.polygon.len().max(1) as f64;
    let x = region.polygon.iter().map(|p| f64::from(p.x)).sum::<f64>() / n;
    let y = region.polygon.iter().map(|p| f64::from(p.y)).sum::<f64>() / n;
    !is_border_position_label(text, x, y, image.width().into(), image.height().into())
        || has_dimension_line(image, &region.polygon)
        || enclosing_cell(image, &region.polygon).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    fn region(text: &str, x: u32, y: u32, w: u32, h: u32) -> Region {
        Region {
            text: Some(text.into()),
            detection_confidence: Some(0.94),
            recognition_confidence: Some(0.99),
            polygon: [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
                .map(|(x, y)| Point {
                    x: x as f32,
                    y: y as f32,
                })
                .to_vec(),
        }
    }
    fn ink(image: &mut RgbImage, x: u32, y: u32, w: u32, h: u32) {
        for a in x..x + w {
            for b in y..y + h {
                image.put_pixel(a, b, Rgb([0; 3]));
            }
        }
    }

    #[test]
    fn framed_decimal_needs_an_inked_left_cell() {
        let mut im = RgbImage::from_pixel(400, 200, Rgb([255; 3]));
        let read = region("0.03", 138, 66, 93, 49);
        let kind = |im: &RgbImage| analyze_regions(im, std::slice::from_ref(&read)).parsed[0].kind;
        for y in [55, 125] {
            ink(&mut im, 125, y, 124, 3);
        }
        for x in [125, 246] {
            ink(&mut im, x, 55, 3, 72);
        }
        assert_eq!(kind(&im), Kind::Length);
        for y in [55, 125] {
            ink(&mut im, 55, y, 70, 3);
        }
        ink(&mut im, 55, 55, 3, 72);
        assert_eq!(kind(&im), Kind::Length);
        ink(&mut im, 70, 90, 36, 4);
        assert_eq!(kind(&im), Kind::GdtFrame);
        let mut rows = [region("1", 68, 68, 42, 39), read];
        assert_eq!(analyze_regions(&im, &rows).parsed[1].kind, Kind::Length);
        rows[0].detection_confidence = Some(0.58);
        let result = analyze_regions(&im, &rows);
        assert_eq!(result.symbol_only, [true, false]);
        assert_eq!(result.parsed[1].status, Status::NeedsReview);
        assert_eq!(result.parsed[1].nominal, None);
        assert_eq!(result.parsed[1].raw_text, Some("0.03"));
    }

    #[test]
    fn keep_edge_dimensions_but_not_zone_numbers() {
        let mut im = RgbImage::from_pixel(1200, 900, Rgb([255; 3]));
        let r = region("16", 514, 28, 50, 40);
        let p = parse_drawing_region(Some("16"), Some(0.95), Some(0.98));
        assert!(!keep_dimension(&im, &r, &p));
        ink(&mut im, 400, 73, 300, 2);
        assert!(keep_dimension(&im, &r, &p));
        ink(&mut im, 400, 21, 300, 2);
        assert!(!keep_dimension(&im, &r, &p));
        let side = region("16", 32, 300, 40, 50);
        ink(&mut im, 77, 270, 2, 120);
        assert!(keep_dimension(&im, &side, &p));
    }

    #[test]
    fn rectangular_basic_dimension_is_not_a_balloon() {
        let mut im = RgbImage::from_pixel(300, 200, Rgb([255; 3]));
        for x in [80, 180] {
            ink(&mut im, x, 40, 4, 83);
        }
        for y in [40, 120] {
            ink(&mut im, 80, y, 103, 4);
        }
        // Nearby extension lines must not displace the two sides of the box.
        ink(&mut im, 55, 0, 4, 200);
        ink(&mut im, 205, 0, 4, 200);
        let r = region("38", 86, 46, 90, 70);
        assert!(enclosing_cell(&im, &r.polygon).is_some());
        assert!(!is_non_dimension_cad_graphic(&im, &r.polygon, Some("38")));
    }

    #[test]
    fn ambiguous_digits_and_noisy_threads_are_not_auto_approved() {
        for raw in ["6", "9", "-M3", ".M6×1"] {
            let p = parse_drawing_region(Some(raw), Some(0.98), Some(0.99));
            assert_eq!(p.status, Status::NeedsReview);
            assert_eq!(p.raw_text, Some(raw));
            assert!(p.nominal.is_some());
        }
        assert_eq!(
            parse_drawing_region(Some("69"), Some(1.0), Some(1.0)).status,
            Status::Parsed
        );
    }
}
