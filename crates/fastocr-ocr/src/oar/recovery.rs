//! Re-read ambiguous small CAD labels from the unrotated source. Never infer
//! a dimension from its neighbors or assign a gauge here.
use super::*;
use crate::{enclosing_cell, polygon_clamped_bbox};

type Rect = (u32, u32, u32, u32);

fn crop(image: &RgbImage, (x0, y0, x1, y1): Rect) -> RgbImage {
    imageops::crop_imm(image, x0, y0, x1 - x0, y1 - y0).to_image()
}

// The OCR orientation classifier may prefer 180 degrees on isolated digits.
// In drawing coordinates a 6 has its loop below the center (right on vertical
// dimensions read bottom-to-top). A 9 has it above. Reject open or double loops.
pub(super) fn loop_digit(image: &RgbImage) -> Option<(&'static str, bool)> {
    let (luma, level, _) = to_luma_and_threshold(image)?;
    let (w, h) = (image.width() as usize, image.height() as usize);
    let glyph = extract_ink_clusters(&luma, w, h, level)
        .into_iter()
        .max_by_key(|c| c.width() * c.height())?;
    let (gw, gh) = (glyph.width(), glyph.height());
    let (short, long) = (gw.min(gh), gw.max(gh));
    if short < 5 || long * 2 < w.max(h) || short * 10 > long * 9 || short * 3 < long {
        return None;
    }
    let (holes, _) = glyph_cavities(&luma, w, glyph, level);
    let hole = holes.first()?;
    if hole.area * 18 < gw * gh || holes.get(1).is_some_and(|other| other.area * 8 > hole.area) {
        return None;
    }
    let vertical = gw > gh;
    let offset = (if vertical { hole.cx } else { hole.cy }) / (long - 1) as f32;
    if (0.58..=0.82).contains(&offset) {
        Some(("6", vertical))
    } else if (0.18..=0.42).contains(&offset) {
        Some(("9", vertical))
    } else {
        None
    }
}

// Recover a collapsed suffix only when two aligned, separate glyphs follow M.
fn thread_suffix(im: &RgbImage) -> Option<RgbImage> {
    let (lum, level, _) = to_luma_and_threshold(im)?;
    let (w, h) = (im.width() as usize, im.height() as usize);
    let mut parts = ink_components(&lum, w, h, level);
    parts.retain(|c| c.height() * 3 >= h);
    parts.sort_by_key(|c| c.min_x);
    let [m, a, b] = parts.as_slice() else {
        return None;
    };
    if m.max_x >= a.min_x
        || a.max_x >= b.min_x
        || b.min_x - a.max_x > a.height() / 2
        || a.min_y.abs_diff(b.min_y) > a.height() / 6
        || a.max_y.abs_diff(b.max_y) > a.height() / 6
    {
        return None;
    }
    let top = a.min_y.min(b.min_y);
    let bottom = a.max_y.max(b.max_y);
    // Do not erase a decimal point.
    if (top..=(bottom + a.height() / 6).min(h - 1))
        .any(|y| (a.max_x + 1..b.min_x).any(|x| lum[y * w + x] < 130))
    {
        return None;
    }
    Some(
        imageops::crop_imm(
            im,
            a.min_x as u32,
            top as u32,
            (b.max_x + 1 - a.min_x) as u32,
            (bottom + 1 - top) as u32,
        )
        .to_image(),
    )
}

#[test]
fn thread_retry_rejects_decimal_and_single_digit() {
    let mut im = RgbImage::from_pixel(80, 48, Rgb([255; 3]));
    for y in 10..38 {
        for x in (5..28).chain(32..40) {
            im.put_pixel(x, y, Rgb([0; 3]));
        }
    }
    assert!(thread_suffix(&im).is_none());
    for y in 10..38 {
        for x in 49..58 {
            im.put_pixel(x, y, Rgb([0; 3]));
        }
    }
    assert!(thread_suffix(&im).is_some());
    im.put_pixel(44, 37, Rgb([0; 3]));
    assert!(thread_suffix(&im).is_none());
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

// A colon may be a scale ratio. Accept a decimal only in a rectangular
// dimension and only when one isolated dot is present at the baseline.
fn boxed_decimal(image: &RgbImage, region: &Region, text: &str) -> Option<String> {
    let (a, b) = text.split_once(':')?;
    if !digits(a) || !digits(b) {
        return None;
    }
    let c = enclosing_cell(image, &region.polygon)?;
    let pad = (c.bottom - c.top) / 9;
    if pad < 2 || c.right - c.left <= 2 * pad {
        return None;
    }
    let interior = crop(
        image,
        (c.left + pad, c.top + pad, c.right - pad, c.bottom - pad),
    );
    let (luma, t, _) = to_luma_and_threshold(&interior)?;
    let (w, h) = (interior.width() as usize, interior.height() as usize);
    // Ignore faint scan speckles. Two dark dots in one column merge into a
    // tall cluster and fail the baseline/height checks below.
    let clusters = extract_ink_clusters(&luma, w, h, t - t / 3);
    if clusters.len() != a.len() + 1 + b.len() {
        return None;
    }
    let dot = clusters[a.len()];
    if dot.min_y * 5 < h * 3
        || dot.height() * 4 > h
        || dot.width() * 4 > h
        || dot.width() < 2
        || dot.height() < 2
        || clusters
            .iter()
            .enumerate()
            .any(|(i, c)| i != a.len() && c.height() * 2 < h)
    {
        return None;
    }
    Some(format!("{a}.{b}"))
}

fn decimal(s: &str) -> bool {
    s.split_once('.')
        .is_some_and(|(a, b)| digits(a) && digits(b))
}

// Detect a wide column of white space between two decimal strings. Ignore
// the bottom of the crop, where a dimension line or its arrowhead may intrude.
fn decimal_pair(image: &RgbImage, rect: Rect, text: &str) -> Option<[(Rect, String); 2]> {
    let (a, b) = text.split_once(',')?;
    let (a, b) = (a.trim(), b.trim());
    if !decimal(a) || !decimal(b) {
        return None;
    }
    let (x0, y0, x1, y1) = rect;
    let (w, h) = (x1 - x0, y1 - y0);
    if w < 2 * h || h < 16 {
        return None;
    }
    let mut start = x0 + w / 4;
    let mut gap = (start, start);
    for x in x0 + w / 4..x1 - w / 4 {
        if (y0 + h / 6..y1 - h / 5).any(|y| crate::is_dark_pixel(image, x, y, 145)) {
            start = x + 1;
        } else if x + 1 - start > gap.1 - gap.0 {
            gap = (start, x + 1);
        }
    }
    if (gap.1 - gap.0) * 3 < h {
        return None;
    }
    let pad = h / 16;
    Some([
        ((x0, y0, gap.0 + pad, y1), a.to_owned()),
        ((gap.1 - pad, y0, x1, y1), b.to_owned()),
    ])
}

// A short rule on both sides of an isolated loop can look like a
// leading decimal. A separate dot anywhere before the digit vetoes recovery.
fn interrupted_digit(crop: &RgbImage) -> Option<RgbImage> {
    let (w, h) = crop.dimensions();
    // Include both ends of the broken rule even when the expanded crop
    // becomes wider than the digit is tall.
    if w * 2 > h * 3 || h < 20 {
        return None;
    }
    let (lum, t, _) = to_luma_and_threshold(crop)?;
    let parts = ink_components(&lum, w as usize, h as usize, t);
    let main = *parts.iter().max_by_key(|c| c.height())?;
    if main.width() >= main.height()
        || main.height() * 2 < h as usize
        || main.min_x < 4
        || main.max_x + 4 >= w as usize
    {
        return None;
    }
    let rule = |c: &&InkCluster| {
        c.width() >= 3 && c.width() > c.height() && c.max_y.abs_diff(main.max_y) < main.height() / 5
    };
    let left = parts
        .iter()
        .find(|c| c.min_x == 0 && c.max_x < main.min_x && rule(c))?;
    let right = parts
        .iter()
        .find(|c| c.max_x + 1 == w as usize && c.min_x > main.max_x && rule(c))?;
    if left.max_y.abs_diff(right.max_y) > main.height() / 8
        || parts.iter().any(|c| {
            c.min_x > 0
                && c.max_x + 1 < w as usize
                && (c.max_x < main.min_x || c.min_x > main.max_x)
                && c.max_y > main.min_y
        })
    {
        return None;
    }
    Some(
        imageops::crop_imm(
            crop,
            main.min_x as u32,
            main.min_y as u32,
            main.width() as u32,
            main.height() as u32,
        )
        .to_image(),
    )
}

// Single-token OCR may drop a repeated digit. Require two aligned loop
// glyphs and independent recognition of each before changing the value.
fn loop_pair(image: &RgbImage) -> Option<[(RgbImage, &'static str); 2]> {
    let (lum, t, _) = to_luma_and_threshold(image)?;
    let (w, h) = (image.width() as usize, image.height() as usize);
    let parts = ink_components(&lum, w, h, t);
    let [a, b] = parts.as_slice() else {
        return None;
    };
    if a.max_x >= b.min_x
        || b.min_x - a.max_x > h / 4
        || a.height() * 2 < h
        || a.min_y.abs_diff(b.min_y) > h / 10
        || a.max_y.abs_diff(b.max_y) > h / 10
    {
        return None;
    }
    let digit = |c: &InkCluster| {
        let g = imageops::crop_imm(
            image,
            c.min_x as u32,
            c.min_y as u32,
            c.width() as u32,
            c.height() as u32,
        )
        .to_image();
        let (s, false) = loop_digit(&g)? else {
            return None;
        };
        Some((g, s))
    };
    Some([digit(a)?, digit(b)?])
}

// A partial stroke at the bottom of a vertical label can look like a
// decimal point. Only extend through connected ink, never across a gap.
fn clipped_vertical(image: &RgbImage, (l, t, r, b): Rect) -> Option<(RgbImage, u32)> {
    let w = r - l;
    let h = b - t;
    if !(16..=320).contains(&w) || h * 2 < w || h * 2 > 3 * w {
        return None;
    }
    let end = (b + w).min(image.height());
    let patch = crop(image, (l, t, r, end));
    let (lum, threshold, _) = to_luma_and_threshold(&patch)?;
    let parts = ink_components(&lum, w as usize, (end - t) as usize, threshold);
    let mut glyphs = parts.iter().filter(|g| g.min_y < h as usize);
    let a = glyphs.next()?;
    let btm = glyphs.next()?;
    let (upper, lower) = if a.min_y < btm.min_y {
        (a, btm)
    } else {
        (btm, a)
    };
    if glyphs.next().is_some()
        || upper.max_y >= lower.min_y
        || lower.min_y - upper.max_y > w as usize / 4
        || lower.max_y + 1 >= patch.height() as usize
        || lower.max_y < h as usize + w as usize / 6
        || lower.min_x.abs_diff(upper.min_x) > w as usize / 6
        || lower.max_x.abs_diff(upper.max_x) > w as usize / 6
        || [upper, lower].iter().any(|g| {
            g.width() * 2 < w as usize
                || g.height() * 4 < w as usize
                || g.height() >= g.width()
                || g.min_x == 0
                || g.max_x + 1 >= w as usize
        })
    {
        return None;
    }
    let bottom = t + lower.max_y as u32 + 1;
    let pad = (w / 10).min(end - bottom);
    if parts
        .iter()
        .any(|g| g.min_y >= h as usize && g.min_y < (bottom + pad - t) as usize)
    {
        return None;
    }
    Some((
        imageops::rotate90(&crop(image, (l, t, r, bottom + pad))),
        bottom + pad,
    ))
}

fn merged_frame_value(s: &str) -> Option<&str> {
    let mut fields = s.split_whitespace();
    let symbol = fields.next()?;
    let value = fields.next()?;
    (matches!(symbol, "L" | "⊥" | "┴" | "∥" | "=")
        && decimal(value)
        && fields.all(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_uppercase()))
    .then_some(value)
}

// The detached baseline of ± should follow the nominal, never split it.
fn extra_nominal(im: &RgbImage) -> Option<RgbImage> {
    let (w, h) = (im.width() as usize, im.height() as usize);
    let (lum, t, _) = to_luma_and_threshold(im)?;
    // Avoid joining the two glyphs via faint scan shadows.
    let parts = ink_components(&lum, w, h, t.min(145));
    let bar = parts.iter().find(|c| {
        c.min_y > h / 2 && c.width() >= h / 5 && c.width() >= 3 * c.height() && c.max_x < w * 2 / 3
    })?;
    if !parts.iter().any(|c| {
        c.max_y < bar.min_y
            && c.height() >= h / 5
            && c.min_x.abs_diff(bar.min_x) <= h / 8
            && c.max_x.abs_diff(bar.max_x) <= h / 8
    }) {
        return None;
    }
    let mut glyphs = parts
        .iter()
        .filter(|c| c.max_x < bar.min_x && c.height() * 5 >= h * 2 && c.width() * 6 >= h);
    let a = glyphs.next()?;
    let b = glyphs.next()?;
    if glyphs.next().is_some()
        || a.max_x >= b.min_x
        || a.min_y.abs_diff(b.min_y) > h / 6
        || a.max_y.abs_diff(b.max_y) > h / 6
    {
        return None;
    }
    let p = h / 12;
    Some(crop(
        im,
        (
            a.min_x.saturating_sub(p) as u32,
            a.min_y.min(b.min_y).saturating_sub(p) as u32,
            ((b.max_x + 1 + p).min(bar.min_x)) as u32,
            (a.max_y.max(b.max_y) + 1 + p).min(h) as u32,
        ),
    ))
}

impl OarEngine {
    pub(super) fn refine_scan(
        &self,
        image: &RgbImage,
        regions: &mut Vec<Region>,
    ) -> Result<(), OcrError> {
        for idx in (0..regions.len()).rev() {
            let region = &mut regions[idx];
            let Some(text) = region.text.as_deref() else {
                continue;
            };
            let Some(rect @ (x0, y0, x1, y1)) =
                polygon_clamped_bbox(&region.polygon, image.width(), image.height())
            else {
                continue;
            };
            let (w, h) = (x1 - x0, y1 - y0);
            if w.min(h) < 8 || w.max(h) > 1024 {
                continue;
            }
            if text.len() == 2
                && text.starts_with('M')
                && digits(&text[1..])
                && w > h
                && let Some(patch) = thread_suffix(&crop(image, rect))
                && let Some((value, score)) = recognize_batch(
                    &self.recognizer,
                    &[Arc::new(pad_border(&patch, patch.height() / 5))],
                )?
                .pop()
                && value.len() == 2
                && digits(&value)
                && value.contains(&text[1..])
                && score >= MIN_PRIMARY_CONFIDENCE
            {
                region.ocr_source = region.text.replace(format!("M{value}"));
                region.recognition_confidence = None;
            } else if let Some((nominal, tolerance)) = text.split_once('±')
                && nominal.len() == 1
                && digits(nominal)
                && (h > 2 * w || w > 2 * h)
            {
                let upright = if h > w {
                    imageops::rotate90(&crop(image, rect))
                } else {
                    crop(image, rect)
                };
                if let Some(pair) = extra_nominal(&upright) {
                    // A confident single digit cannot explain two full glyphs.
                    region.recognition_confidence = None;
                    if let Some((value, score)) = self.recognize_crop(&pair)?
                        && score >= MIN_PRIMARY_CONFIDENCE
                        && value.len() == 2
                        && digits(&value)
                        && value.contains(nominal)
                    {
                        region.ocr_source = region.text.replace(format!("{value}±{tolerance}"));
                    }
                }
            } else if let Some(value) = merged_frame_value(text)
                && w > 2 * h
            {
                let inset = w / 4;
                let center = [
                    Point {
                        x: (x0 + inset) as f32,
                        y: (y0 + h / 5) as f32,
                    },
                    Point {
                        x: (x1 - inset) as f32,
                        y: (y1 - h / 5) as f32,
                    },
                ];
                if crate::drawing::frame_symbol(image, &center).is_some() {
                    region.ocr_source = region.text.replace(value.to_owned());
                    region.recognition_confidence = None;
                    region.polygon = [
                        center[0],
                        Point {
                            x: center[1].x,
                            y: center[0].y,
                        },
                        center[1],
                        Point {
                            x: center[0].x,
                            y: center[1].y,
                        },
                    ]
                    .to_vec();
                }
            } else if let Some(suffix) = text.strip_prefix('.')
                && suffix.len() == 1
                && suffix.as_bytes()[0].is_ascii_digit()
                && region
                    .detection_confidence
                    .is_some_and(|v| v < fastocr_parse::MIN_CONFIDENCE)
                && let Some((upright, end)) = clipped_vertical(image, rect)
                && let Some((value, score)) = recognize_batch(
                    &self.recognizer,
                    &[Arc::new(pad_border(&upright, CROP_BORDER_PX))],
                )?
                .pop()
                && score >= MIN_PRIMARY_CONFIDENCE
                && value.trim().len() == 2
                && value.trim().bytes().all(|v| v.is_ascii_digit())
                && value.trim().ends_with(suffix)
            {
                region.ocr_source = region.text.replace(value.trim().to_owned());
                region.detection_confidence = None;
                region.recognition_confidence = Some(score);
                region.polygon = [(x0, y0), (x1, y0), (x1, end), (x0, end)]
                    .map(|(x, y)| Point {
                        x: x as f32,
                        y: y as f32,
                    })
                    .to_vec();
            } else if matches!(text, ".6" | ".9" | "6." | "9.")
                && let Some(glyph) = interrupted_digit(&crop(image, rect)).or_else(|| {
                    let p = h / 5;
                    interrupted_digit(&crop(
                        image,
                        (x0.saturating_sub(p), y0, (x1 + p).min(image.width()), y1),
                    ))
                })
                && let Some((digit, false)) = loop_digit(&glyph)
            {
                let pad = glyph.height() / 5;
                let mut patch = RgbImage::from_pixel(
                    glyph.width() + pad * 2,
                    glyph.height() + pad * 2,
                    Rgb([255; 3]),
                );
                imageops::replace(&mut patch, &glyph, pad.into(), pad.into());
                if let Some((value, score)) =
                    recognize_batch(&self.recognizer, &[Arc::new(patch)])?.pop()
                    && score >= MIN_PRIMARY_CONFIDENCE
                    && value.trim() == digit
                {
                    region.ocr_source = region.text.replace(value.trim().to_owned());
                    region.recognition_confidence = None;
                }
            } else if matches!(text, "6" | "9") {
                let sub = crop(image, rect);
                if let Some(pair) = loop_pair(&sub) {
                    let inputs = pair
                        .each_ref()
                        .map(|(g, _)| Arc::new(pad_border(g, g.height() / 5)));
                    let reads = recognize_batch(&self.recognizer, &inputs)?;
                    region.recognition_confidence = None;
                    if reads.len() == 2
                        && reads.iter().zip(&pair).all(|((s, v), (_, expected))| {
                            s.trim() == *expected && *v >= MIN_UPRIGHT_CONFIDENCE
                        })
                    {
                        region.ocr_source =
                            region.text.replace(format!("{}{}", pair[0].1, pair[1].1));
                    }
                    continue;
                }
                if let Some((expected, vertical)) = loop_digit(&sub)
                    && expected != text
                {
                    let oriented = if vertical {
                        imageops::rotate90(&sub)
                    } else {
                        sub
                    };
                    let input = Arc::new(pad_border(&oriented, CROP_BORDER_PX));
                    if let Some((retry, score)) = recognize_batch(&self.recognizer, &[input])?.pop()
                        && retry.trim() == expected
                        && score >= MIN_UPRIGHT_CONFIDENCE
                    {
                        region.text = Some(expected.to_owned());
                        region.recognition_confidence = Some(score);
                    }
                }
            } else if let Some(suffix) = text.strip_prefix(['-', '.'])
                && suffix.starts_with('M')
            {
                let pad = w.min(h) / 10;
                let sub = crop(image, (x0 + pad, y0 + pad, x1 - pad, y1 - pad));
                if let Some((retry, score)) = self.recognize_crop(&sub)?
                    && retry == suffix
                    && score >= MIN_PRIMARY_CONFIDENCE
                {
                    region.text = Some(retry);
                    region.recognition_confidence = Some(score);
                }
            } else if let Some(value) = boxed_decimal(image, region, text) {
                region.text = Some(value);
                region.recognition_confidence = None;
            } else if let Some(pair) = decimal_pair(image, rect, text) {
                let mut parts = Vec::new();
                for ((l, t, r, b), expected) in pair {
                    let sub = crop(image, (l, t, r, b - h / 10));
                    if let Some((value, score)) = self.recognize_crop(&sub)?
                        && value == expected
                        && score >= MIN_PRIMARY_CONFIDENCE
                    {
                        parts.push(Region {
                            ocr_source: None,
                            text: Some(value),
                            recognition_confidence: Some(score),
                            detection_confidence: None,
                            polygon: [(l, t), (r, t), (r, b), (l, b)]
                                .map(|(x, y)| Point {
                                    x: x as f32,
                                    y: y as f32,
                                })
                                .to_vec(),
                        });
                    }
                }
                if parts.len() == 2 {
                    regions.splice(idx..=idx, parts);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nominal_pair_requires_two_glyphs_and_a_plus_minus() {
        let patch = |two: bool, baseline: bool| {
            RgbImage::from_fn(120, 40, |x, y| {
                let glyph =
                    (9..31).contains(&y) && ((6..18).contains(&x) || two && (21..34).contains(&x));
                let sign = (41..55).contains(&x)
                    && ((19..22).contains(&y) || baseline && (30..33).contains(&y))
                    || (47..50).contains(&x) && (14..27).contains(&y);
                Rgb([if glyph || sign { 12 } else { 246 }; 3])
            })
        };
        assert!(extra_nominal(&patch(true, true)).is_some());
        assert!(extra_nominal(&patch(false, true)).is_none());
        assert!(extra_nominal(&patch(true, false)).is_none());
    }
    #[test]
    fn merged_frame_needs_a_symbol_and_one_value() {
        assert_eq!(merged_frame_value("L 0.025 B"), Some("0.025"));
        assert_eq!(merged_frame_value("L 0.025 0.1"), None);
        assert_eq!(merged_frame_value("R 0.2 A"), None);
    }
    #[test]
    fn loop_position_follows_the_drawing_not_the_best_rotation() {
        let mut digit = RgbImage::from_pixel(36, 56, Rgb([255; 3]));
        for y in 5..51 {
            for x in 6..30 {
                if x < 10 || (y >= 25 && (x >= 26 || !(29..47).contains(&y))) {
                    digit.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        }
        assert_eq!(loop_digit(&digit), Some(("6", false)));
        assert_eq!(loop_digit(&imageops::rotate180(&digit)), Some(("9", false)));
        assert_eq!(loop_digit(&imageops::rotate270(&digit)), Some(("6", true)));
        assert_eq!(loop_digit(&imageops::rotate90(&digit)), Some(("9", true)));
        for y in 47..51 {
            digit.put_pixel(17, y, Rgb([255; 3]));
        }
        assert!(loop_digit(&digit).is_none());
        assert!(loop_digit(&RgbImage::new(28, 28)).is_none());
    }

    #[test]
    fn only_a_single_baseline_dot_inside_a_frame_can_replace_a_colon() {
        let mut im = RgbImage::from_pixel(200, 150, Rgb([255; 3]));
        let r = Region {
            ocr_source: None,
            polygon: [(50, 40), (146, 40), (146, 100), (50, 100)]
                .map(|(x, y)| Point {
                    x: x as f32,
                    y: y as f32,
                })
                .to_vec(),
            text: Some("2:1".into()),
            detection_confidence: None,
            recognition_confidence: None,
        };
        for y in 48..90 {
            for x in (60..84).chain(112..136) {
                im.put_pixel(x, y, Rgb([0; 3]));
            }
        }
        for x in 94..100 {
            for y in 84..90 {
                im.put_pixel(x, y, Rgb([0; 3]));
            }
        }
        assert!(boxed_decimal(&im, &r, "2:1").is_none());
        for x in 43..154 {
            for y in 33..108 {
                if !(46..151).contains(&x) || !(36..105).contains(&y) {
                    im.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        }
        assert_eq!(boxed_decimal(&im, &r, "2:1").as_deref(), Some("2.1"));
        for x in 94..100 {
            for y in 56..62 {
                im.put_pixel(x, y, Rgb([0; 3]));
            }
        }
        assert!(boxed_decimal(&im, &r, "2:1").is_none());
    }

    #[test]
    fn split_requires_two_valid_decimals_and_a_wide_gap() {
        let mut im = RgbImage::from_pixel(150, 44, Rgb([255; 3]));
        for y in 8..38 {
            for x in 6..145 {
                if !(57..91).contains(&x) {
                    im.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        }
        let r = (0, 0, 150, 44);
        assert!(decimal_pair(&im, r, "12.3 ,4.5").is_some());
        assert!(decimal_pair(&im, r, "12.3 ,M4").is_none());
        assert!(decimal_pair(&im, r, "12,300").is_none());
        assert!(decimal_pair(&RgbImage::new(150, 44), r, "12.3 ,4.5").is_none());
    }

    #[test]
    fn vertical_extension_requires_an_interrupted_full_width_glyph() {
        let mut im = RgbImage::from_pixel(60, 110, Rgb([255; 3]));
        let rect = (5, 5, 55, 48);
        let paint = |im: &mut RgbImage, x0, x1, y0, y1| {
            for y in y0..y1 {
                for x in x0..x1 {
                    im.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        };
        paint(&mut im, 10, 50, 10, 35);
        paint(&mut im, 44, 50, 40, 46);
        assert!(clipped_vertical(&im, rect).is_none());
        paint(&mut im, 10, 50, 51, 70);
        assert!(clipped_vertical(&im, rect).is_none());
        paint(&mut im, 10, 50, 41, 52);
        assert!(clipped_vertical(&im, rect).is_some());
        paint(&mut im, 5, 55, 45, 47);
        assert!(clipped_vertical(&im, rect).is_none());
    }

    #[test]
    fn loop_pair_requires_two_aligned_glyphs_without_a_decimal() {
        let mut im = RgbImage::from_pixel(56, 44, Rgb([255; 3]));
        for x in [6, 30] {
            for y in 5..38 {
                for dx in 0..18 {
                    if dx < 3 || (y >= 19 && (dx >= 15 || !(22..35).contains(&y))) {
                        im.put_pixel(x + dx, y, Rgb([0; 3]));
                    }
                }
            }
        }
        assert_eq!(loop_pair(&im).unwrap().map(|(_, s)| s), ["6", "6"]);
        for x in 26..29 {
            im.put_pixel(x, 36, Rgb([0; 3]));
        }
        assert!(loop_pair(&im).is_none());
    }

    #[test]
    fn isolated_decimal_point_vetoes_line_cleanup() {
        let mut im = RgbImage::from_pixel(44, 60, Rgb([255; 3]));
        for y in 10..46 {
            for x in 13..30 {
                im.put_pixel(x, y, Rgb([0; 3]))
            }
        }
        for y in 41..44 {
            for x in (0..6).chain(38..44) {
                im.put_pixel(x, y, Rgb([0; 3]))
            }
        }
        assert!(interrupted_digit(&im).is_some());
        for y in 41..45 {
            for x in 8..11 {
                im.put_pixel(x, y, Rgb([0; 3]))
            }
        }
        assert!(interrupted_digit(&im).is_none());
    }
}
