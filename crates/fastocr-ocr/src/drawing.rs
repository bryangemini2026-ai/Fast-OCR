//! Page context shared by streaming preview, final GUI recognition and CLI export.
use fastocr_parse::{
    Kind, ParsedDimension, ReviewReason, Status, TextRegionBox, is_border_position_label,
    is_dimension_related, parse_dimension, promote_adjacent_gdt_frames,
    promote_adjacent_gdt_frames_from,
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
    // A sub-unit bare decimal can be an isolated tolerance with its frame
    // lost. A leading dot also needs independent review.
    if matches!(raw, "6" | "9")
        || (parsed.kind == Kind::Length
            && parsed.tolerance.is_none()
            && (raw.starts_with('.')
                || raw.contains('.') && parsed.nominal.is_some_and(|n| n > 0. && n < 1.)))
    {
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
    let radius = (h / 8).clamp(3, 16);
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
                .filter(|&x| is_dark_pixel(image, x, y, 165))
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

pub(crate) fn frame_symbol(image: &RgbImage, polygon: &[Point]) -> Option<Cell> {
    // Prefer the nearest verified compartment. A wider search can otherwise
    // select a stronger rule from an adjacent column on skewed scans.
    let cell = |p: &[Point]| {
        [3, 4, 5].into_iter().find_map(|margin| {
            crate::search_cell(image, p, Some(margin)).and_then(|c| symbol_cell(image, c))
        })
    };
    enclosing_cell(image, polygon)
        .and_then(|c| symbol_cell(image, c))
        .or_else(|| cell(polygon))
        .or_else(|| {
            // A single detection may span both compartments. Recenter on
            // the numeric portion so the shared rule is the nearer edge.
            let (l, t, r, b) = polygon_clamped_bbox(polygon, image.width(), image.height())?;
            if r - l < 2 * (b - t) {
                return None;
            }
            cell(&[
                Point {
                    x: (l + (b - t).min((r - l) / 3)) as f32,
                    y: t as f32,
                },
                Point {
                    x: r as f32,
                    y: b as f32,
                },
            ])
        })
}

// Parallelism and cylindricity strokes can be transcribed as digits.
// Verify both outside strokes lean together inside a closed symbol cell.
fn symbol_read_as_digits(image: &RgbImage, cell: Cell, text: &str, region: &Region) -> bool {
    let text = text.trim_matches('|');
    if text.len() == 1 && region.detection_confidence.is_some_and(|v| v < 0.75) {
        return true;
    }
    if !matches!(text, "0" | "1" | "11" | "101" | "10" | "01") {
        return false;
    }
    let h = cell.bottom - cell.top;
    // A single runout arrow can look like a 1 inside a confirmed symbol cell.
    if text == "1" {
        let center = |dy| {
            let mut xs = (cell.left + h / 5..cell.right - h / 5)
                .filter(|&x| is_dark_pixel(image, x, cell.top + dy, 165));
            let l = xs.next()?;
            let r = xs.next_back().unwrap_or(l);
            Some((l + r) / 2)
        };
        if (h / 4..h * 2 / 5)
            .filter(|&dy| matches!((center(dy),center(h-dy)),(Some(a),Some(b)) if a>b+h/7))
            .count()
            * 16
            >= h as usize
        {
            return true;
        }
    }
    let span = |y| {
        let mut xs =
            (cell.left + h / 20..cell.right - h / 20).filter(|&x| is_dark_pixel(image, x, y, 165));
        let l = xs.next()?;
        let r = xs.next_back()?;
        (r - l > h / 5).then_some((l, r))
    };
    let mut hits = 0;
    for dy in h * 3 / 10..h * 4 / 10 {
        if let (Some((l, r)), Some((a, b))) = (span(cell.top + dy), span(cell.bottom - dy))
            && l > a + h / 16
            && r > b + h / 16
            && (l - a).abs_diff(r - b) <= h / 10
        {
            hits += 1;
        }
    }
    hits >= 2 && hits * 20 >= h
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
        if !is_symbol_only_candidate(p) {
            continue;
        }
        let Some(cell) = frame_symbol(image, &regions[i].polygon) else {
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
            // The numeric compartment carries the recommendation. A standalone
            // symbol inside its verified left cell is not a second inspection.
            if standalone_symbol(*text) {
                glyph = Some(j);
                continue;
            }
            // Do not consume a real numeric column in a parts list.
            if let Some(t) = text
                && t.bytes().any(|b| b.is_ascii_digit())
            {
                if !symbol_read_as_digits(image, cell, t, &regions[j]) {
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

fn standalone_symbol(text: Option<&str>) -> bool {
    text.is_some_and(|s| s.trim().chars().count() == 1)
        && parse_dimension(text, None, None).kind == Kind::GdtFrame
}

fn is_symbol_only_candidate(parsed: &ParsedDimension<'_>) -> bool {
    // OCR can group the inclined strokes of a feature-control symbol
    // with the decimal. Still require both cells in the image.
    if parsed.raw_text.is_some_and(|s| {
        s.trim_start_matches(['/', '∥', ' '])
            .trim()
            .strip_prefix("0.")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    }) {
        return true;
    }
    matches!(parsed.kind, Kind::Length | Kind::Diameter | Kind::GdtFrame)
        && parsed.tolerance.is_none()
        && parsed.raw_text.is_some_and(|t| t.contains('.'))
        && (parsed.kind == Kind::GdtFrame || parsed.nominal.is_some_and(|v| v > 0.0 && v < 1.0))
}

/// Analysis of the newly appended regions returned by [`IncrementalRegionAnalyzer::analyze_new`].
pub struct IncrementalAnalysis<'a> {
    /// Bounding boxes of every accumulated region, in stream order.
    pub boxes: Vec<TextRegionBox<'a>>,
    /// Parsed dimensions for the newly appended regions only.
    pub parsed: Vec<ParsedDimension<'a>>,
    /// Symbol-only flags for the newly appended regions only.
    pub symbol_only: Vec<bool>,
}

/// Streaming counterpart of [`analyze_regions`].
///
/// Each call analyzes only the regions appended since the previous call. Per-region pixel lookups
/// (`enclosing_cell` + `symbol_cell`) are computed once and cached, while adjacency checks still
/// see every region accumulated so far, so chunk results are identical to calling
/// [`analyze_regions`] on the whole prefix at that point.
#[derive(Default)]
pub struct IncrementalRegionAnalyzer {
    symbol_cells: Vec<Option<Cell>>,
}

impl IncrementalRegionAnalyzer {
    /// Number of regions analyzed so far.
    pub fn analyzed_len(&self) -> usize {
        self.symbol_cells.len()
    }

    /// Analyze `regions[start..]`, where `start` is the number of regions already analyzed and
    /// `regions` holds every region accumulated so far in stream order.
    pub fn analyze_new<'a>(
        &mut self,
        image: &RgbImage,
        regions: &'a [Region],
    ) -> IncrementalAnalysis<'a> {
        let mut start = self.symbol_cells.len();
        if start > regions.len() {
            self.symbol_cells.clear();
            start = 0;
        }
        let n = regions.len();

        let boxes: Vec<TextRegionBox<'a>> = regions
            .iter()
            .map(|r| {
                (
                    r.text.as_deref(),
                    polygon_raw_bbox(&r.polygon).unwrap_or_default(),
                )
            })
            .collect();

        let mut parsed: Vec<ParsedDimension<'a>> = regions[start..]
            .iter()
            .map(|r| {
                parse_drawing_region(
                    r.text.as_deref(),
                    r.detection_confidence,
                    r.recognition_confidence,
                )
            })
            .collect();

        promote_adjacent_gdt_frames_from(&boxes, &mut parsed, start);

        // The expensive pixel lookup only depends on the region itself, so cache it per region.
        for (offset, region) in regions[start..].iter().enumerate() {
            let cell = if is_symbol_only_candidate(&parsed[offset]) {
                frame_symbol(image, &region.polygon)
            } else {
                None
            };
            self.symbol_cells.push(cell);
        }

        let new_len = n - start;
        let mut symbol_only = vec![false; new_len];
        let mut converted = vec![false; new_len];

        // Re-check every cached candidate against the boxes accumulated so far so a glyph
        // detected in a later chunk is classified exactly as a full-page pass would classify it.
        for i in 0..n {
            let Some(cell) = self.symbol_cells[i] else {
                continue;
            };
            let mut glyph = None;
            let mut numeric_neighbor = false;
            for (j, (text, (x0, y0, x1, y1))) in boxes.iter().enumerate() {
                if i == j {
                    continue;
                }
                let x = (x0 + x1) * 0.5;
                let y = (y0 + y1) * 0.5;
                if x <= cell.left as f32
                    || x >= cell.right as f32
                    || y <= cell.top as f32
                    || y >= cell.bottom as f32
                {
                    continue;
                }
                if standalone_symbol(*text) {
                    glyph = Some(j);
                    continue;
                }
                if let Some(t) = text
                    && t.bytes().any(|b| b.is_ascii_digit())
                {
                    if !symbol_read_as_digits(image, cell, t, &regions[j]) {
                        numeric_neighbor = true;
                        break;
                    }
                    glyph = Some(j);
                }
            }
            if numeric_neighbor {
                continue;
            }
            if let Some(j) = glyph
                && j >= start
            {
                symbol_only[j - start] = true;
            }
            if i >= start {
                converted[i - start] = true;
            }
        }

        for (offset, convert) in converted.iter().enumerate() {
            if *convert {
                let p = &mut parsed[offset];
                p.kind = Kind::GdtFrame;
                p.nominal = None;
                review(p);
            }
        }

        IncrementalAnalysis {
            boxes,
            parsed,
            symbol_only,
        }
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
        if !vertical
            && a >= span
            && b + span < image.width()
            && mid + far + 2 < limit
            && (mid + near..=mid + far).any(|y| {
                (a - span..b + span)
                    .filter(|&x| (y - 2..=y + 2).any(|v| is_dark_pixel(image, x, v, 195)))
                    .count()
                    * 10
                    >= (b - a + 2 * span) as usize * 9
            })
            && !(mid.saturating_sub(far)..=mid.saturating_sub(near)).any(line)
        {
            return true;
        }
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
    if matches!(text, Some("4" | "1"))
        && region.detection_confidence.is_some_and(|v| v < 0.75)
        && let Some((l, t, r, b)) =
            polygon_clamped_bbox(&region.polygon, image.width(), image.height())
        && (8..=192).contains(&(r - l))
        && (8..=192).contains(&(b - t))
    {
        let (w, h) = (r - l, b - t);
        let dark = |x, y| is_dark_pixel(image, x, y, 165);
        if text == Some("4")
            && w.abs_diff(h) < h / 3
            && enclosing_cell(image, &region.polygon).is_some()
            && t >= h / 3
        {
            // Datum box with a centered stem and a glyph widening towards both feet.
            let span = |dy| {
                let mut columns = (l + w / 5..r - w / 5).filter(|&x| dark(x, t + dy));
                Some((columns.next()?, columns.next_back()?))
            };
            let stem = (l + 2 * w / 5..l + 3 * w / 5)
                .any(|x| (t - h / 3..t).filter(|&y| dark(x, y)).count() * 6 >= h as usize);
            let widens = |dy| {
                (h * 3 / 5..h * 3 / 4).any(|low| {
                    matches!((span(dy), span(low)), (Some((a,b)), Some((x,y))) if a>x+w/16 && y>b+w/16)
                })
            };
            if stem && (h / 4..h * 2 / 5).any(widens) {
                return false;
            }
        }
        if text == Some("1") {
            // A narrow leader segment has no isolated glyph in the center.
            let ink = (t + h / 6..b - h / 6)
                .map(|y| (l + w / 6..r - w / 6).filter(|&x| dark(x, y)).count())
                .sum::<usize>();
            if ink * 30 < (w * h) as usize {
                return false;
            }
            if region.detection_confidence.is_some_and(|v| v < 0.65)
                && w.max(h) <= 64
                && w.max(h) < 2 * w.min(h)
                && crate::oar::evidence::crossing_stroke(image, (l, t, r, b))
            {
                return false;
            }
        }
    }
    if !is_dimension_related(parsed) || is_non_dimension_cad_graphic(image, &region.polygon, text) {
        return false;
    }
    // A detector may cover just the base of an arrow. Extend along its
    // long axis to see whether the taper actually meets a transverse rule.
    if text == Some("1")
        && region.detection_confidence.is_some_and(|v| v < 0.65)
        && let Some((l, t, r, b)) =
            polygon_clamped_bbox(&region.polygon, image.width(), image.height())
    {
        let (w, h) = (r - l, b - t);
        if w.min(h) <= 12
            && (10..=40).contains(&w.max(h))
            && w.max(h) >= 2 * w.min(h)
            && crate::has_solid_section_arrow(
                image,
                l.saturating_sub(w),
                t.saturating_sub(h),
                (r + w).min(image.width()),
                (b + h).min(image.height()),
            )
        {
            return false;
        }
    }
    // A low-confidence "1" can be a cropped centerline. A digit normally has
    // a foot or a flag and does not extend straight through the crop boundary.
    if text == Some("1")
        && region.detection_confidence.is_some_and(|v| v < 0.65)
        && let Some((l, t, r, b)) =
            polygon_clamped_bbox(&region.polygon, image.width(), image.height())
        && (16..=256).contains(&(b - t))
        && (r - l).abs_diff(b - t) < (b - t) / 3
        && (l..r)
            .filter(|&x| (t..b).any(|y| is_dark_pixel(image, x, y, 145)))
            .count()
            * 6
            < (r - l) as usize
        && (l..r).any(|x| {
            let h = b - t;
            let dark = |y| is_dark_pixel(image, x, y, 145);
            // A dashed axis may end at the crop. Look across the perpendicular
            // rule for a second aligned stroke rather than discarding every thin 1.
            (t + h / 4..b - 2).all(dark)
                && ((b + h / 6 <= image.height() && (b - 2..b + h / 6).all(dark))
                    || (t >= 2 * h
                        && (t - h / 2..t)
                            .any(|y| (l..r).all(|col| is_dark_pixel(image, col, y, 145)))
                        && (t - 2 * h..t - h / 2).filter(|&y| dark(y)).count() >= h as usize / 2))
        })
    {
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
            ocr_source: None,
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
    fn standalone_symbol_needs_a_shared_frame_and_a_value() {
        let mut im = RgbImage::from_pixel(400, 190, Rgb([255; 3]));
        let mut rows = [region("◎", 66, 68, 44, 42), region("0.08", 138, 66, 93, 49)];
        assert_eq!(analyze_regions(&im, &rows).symbol_only, [false, false]);
        for y in [55, 125] {
            ink(&mut im, 55, y, 194, 3);
        }
        for x in [55, 125, 246] {
            ink(&mut im, x, 55, 3, 72);
        }
        ink(&mut im, 70, 90, 36, 4);
        assert_eq!(analyze_regions(&im, &rows).symbol_only, [true, false]);
        assert_incremental_matches_full(&im, &rows, 2);
        rows[0].text = Some("◎0.03".into());
        assert_eq!(analyze_regions(&im, &rows).symbol_only, [false, false]);
        rows[0] = region("◎", 5, 67, 36, 45);
        assert_eq!(analyze_regions(&im, &rows).symbol_only, [false, false]);
    }

    #[test]
    fn low_score_leader_must_extend_beyond_the_box() {
        let mut im = RgbImage::from_pixel(120, 90, Rgb([255; 3]));
        let mut one = region("1", 46, 40, 20, 20);
        one.detection_confidence = Some(0.55);
        let keep =
            |img: &RgbImage| keep_dimension(img, &one, &parse_dimension(Some("1"), None, None));
        ink(&mut im, 55, 43, 3, 14);
        assert!(keep(&im));
        ink(&mut im, 55, 18, 3, 60);
        assert!(!keep(&im));
    }

    #[test]
    fn partial_arrow_needs_a_taper_stem_and_tip_rule() {
        let mut im = RgbImage::from_pixel(120, 90, Rgb([255; 3]));
        let mut one = region("1", 46, 40, 18, 8);
        one.detection_confidence = Some(0.55);
        let keep =
            |img: &RgbImage| keep_dimension(img, &one, &parse_dimension(Some("1"), None, None));
        ink(&mut im, 48, 43, 14, 2);
        assert!(keep(&im));
        for i in 0..30 {
            let half = 1 + i / 6;
            ink(&mut im, 34 + i, 44 - half, 1, half * 2);
        }
        ink(&mut im, 64, 43, 21, 2);
        assert!(keep(&im));
        ink(&mut im, 32, 14, 2, 60);
        assert!(!keep(&im));
    }

    #[test]
    fn parallel_strokes_can_look_like_two_digits_but_upright_columns_stay_numeric() {
        let rows = [
            region("11", 65, 68, 50, 46),
            region("0.07", 138, 66, 93, 49),
        ];
        for inclined in [false, true] {
            let mut im = RgbImage::from_pixel(360, 180, Rgb([255; 3]));
            for y in [55, 125] {
                ink(&mut im, 55, y, 194, 3);
            }
            for x in [55, 125, 246] {
                ink(&mut im, x, 55, 3, 72);
            }
            for y in 0..44 {
                for x in [68, 90] {
                    ink(
                        &mut im,
                        x + if inclined { (44 - y) / 2 } else { 0 },
                        69 + y,
                        4,
                        1,
                    );
                }
            }
            let a = analyze_regions(&im, &rows);
            assert_eq!(a.symbol_only[0], inclined);
            assert_eq!(a.parsed[1].kind == Kind::GdtFrame, inclined);
            assert_incremental_matches_full(&im, &rows, 2);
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

    fn assert_incremental_matches_full(im: &RgbImage, regions: &[Region], chunk_size: usize) {
        let mut analyzer = IncrementalRegionAnalyzer::default();
        let mut end = 0usize;
        while end < regions.len() {
            let start = end;
            end = (end + chunk_size).min(regions.len());
            let prefix = &regions[..end];
            let incremental = analyzer.analyze_new(im, prefix);
            let full = analyze_regions(im, prefix);
            assert_eq!(incremental.boxes, full.boxes);
            assert_eq!(incremental.parsed.as_slice(), &full.parsed[start..end]);
            assert_eq!(
                incremental.symbol_only.as_slice(),
                &full.symbol_only[start..end]
            );
            assert_eq!(analyzer.analyzed_len(), end);
        }
    }

    #[test]
    fn incremental_chunks_match_full_analysis_for_every_split() {
        let mut im = RgbImage::from_pixel(700, 320, Rgb([255; 3]));
        for y in [55, 125] {
            ink(&mut im, 125, y, 124, 3);
        }
        for x in [125, 246] {
            ink(&mut im, x, 55, 3, 72);
        }
        for y in [55, 125] {
            ink(&mut im, 55, y, 70, 3);
        }
        ink(&mut im, 55, 55, 3, 72);
        ink(&mut im, 70, 90, 36, 4);

        let framed = region("0.03", 138, 66, 93, 49);
        let mut glyph = region("1", 68, 68, 42, 39);
        glyph.detection_confidence = Some(0.58);
        let symbol = region("⌖", 300, 100, 40, 30);
        let adjacent = region("0.05", 350, 100, 90, 30);
        let submillimeter = region("Ø0.4", 500, 100, 45, 30);
        let callout = region("10X THRU", 500, 60, 120, 25);
        let tolerance = region("50±0.1", 300, 200, 90, 30);
        let mut unread = region("", 450, 200, 40, 20);
        unread.text = None;

        // Candidate first, then its low-confidence single digit glyph in a later chunk.
        let candidate_then_glyph = [framed.clone(), glyph.clone()];
        let full = analyze_regions(&im, &candidate_then_glyph);
        assert_eq!(full.symbol_only, [false, true]);
        assert_eq!(full.parsed[0].kind, Kind::GdtFrame);

        // The symbol compartment comes before the small decimal it promotes.
        let symbol_then_decimal = [symbol.clone(), adjacent.clone()];
        assert_eq!(
            analyze_regions(&im, &symbol_then_decimal).parsed[1].kind,
            Kind::GdtFrame
        );

        // The bare sub-millimeter diameter sits below its callout.
        let diameter_then_callout = [submillimeter.clone(), callout.clone()];
        assert_eq!(
            analyze_regions(&im, &diameter_then_callout).parsed[0].kind,
            Kind::GdtFrame
        );

        let regions = [
            framed,
            glyph,
            symbol,
            adjacent,
            submillimeter,
            callout,
            tolerance,
            unread,
        ];
        for chunk_size in [1, 2, 3, 5, 8, regions.len()] {
            assert_incremental_matches_full(&im, &regions, chunk_size);
        }
    }

    #[test]
    fn thin_rule_requires_aligned_continuation() {
        let mut axis = RgbImage::from_pixel(100, 140, Rgb([255; 3]));
        let mut dash = region("1", 20, 80, 30, 30);
        dash.detection_confidence = Some(0.55);
        let dim = analyze_regions(&axis, std::slice::from_ref(&dash))
            .parsed
            .remove(0);
        ink(&mut axis, 35, 82, 2, 28);
        ink(&mut axis, 20, 72, 30, 3);
        assert!(keep_dimension(&axis, &dash, &dim));
        ink(&mut axis, 35, 30, 2, 20);
        assert!(!keep_dimension(&axis, &dash, &dim));
        let mut im = RgbImage::from_pixel(100, 100, Rgb([255; 3]));
        let mut r = region("1", 20, 20, 30, 30);
        r.detection_confidence = Some(0.55);
        let parsed = analyze_regions(&im, std::slice::from_ref(&r))
            .parsed
            .remove(0);
        ink(&mut im, 35, 22, 2, 28);
        assert!(keep_dimension(&im, &r, &parsed));
        ink(&mut im, 35, 50, 2, 10);
        assert!(!keep_dimension(&im, &r, &parsed));
    }

    #[test]
    fn slanted_frame_still_requires_an_inked_symbol() {
        let mut im = RgbImage::from_pixel(540, 240, Rgb([255; 3]));
        for x in 50..440 {
            let y = 55 + x / 30;
            ink(&mut im, x, y, 1, 3);
            ink(&mut im, x, y + 100, 1, 3);
        }
        for x in [50, 150, 437] {
            ink(&mut im, x, 55 + x / 30, 3, 102);
        }
        let rows = [region("0.045", 238, 84, 115, 61)];
        assert_eq!(analyze_regions(&im, &rows).parsed[0].kind, Kind::Length);
        ink(&mut im, 77, 105, 46, 4);
        assert_eq!(analyze_regions(&im, &rows).parsed[0].kind, Kind::GdtFrame);
    }
    #[test]
    fn wide_decimal_requires_a_real_symbol_and_empty_neighbor_is_not_gdt() {
        let mut im = RgbImage::from_pixel(450, 220, Rgb([255; 3]));
        let r = region("0.07", 185, 76, 72, 44);
        let rows = [r];
        for y in [60, 136] {
            ink(&mut im, 40, y, 277, 3);
        }
        for x in [40, 116, 314] {
            ink(&mut im, x, 60, 3, 78);
        }
        let parsed = analyze_regions(&im, &rows).parsed.remove(0);
        assert_eq!(parsed.kind, Kind::Length);
        assert_eq!(parsed.status, Status::NeedsReview);
        ink(&mut im, 57, 94, 39, 5);
        let actual = analyze_regions(&im, &rows);
        assert_eq!(actual.parsed[0].kind, Kind::GdtFrame);
        let mut inc = IncrementalRegionAnalyzer::default();
        assert_eq!(inc.analyze_new(&im, &rows).parsed[0].kind, Kind::GdtFrame);
    }
    #[test]
    fn review_is_not_a_gauge_override() {
        for s in ["0.04", ".6"] {
            let p = parse_drawing_region(Some(s), Some(1.), Some(1.));
            assert_eq!(p.kind, Kind::Length);
            assert_eq!(p.status, Status::NeedsReview);
        }
        assert_eq!(
            parse_drawing_region(Some("60"), Some(1.), Some(1.)).status,
            Status::Parsed
        );
    }
}
