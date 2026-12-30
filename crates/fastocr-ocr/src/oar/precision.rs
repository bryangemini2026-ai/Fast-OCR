//! Recheck the original pixels, without using page coordinates or a drawing key.
use super::*;
use crate::polygon_clamped_bbox;

pub(super) fn leading_slash(image: &RgbImage) -> bool {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let Some((luma, t, _)) = to_luma_and_threshold(image) else {
        return false;
    };
    // The resampled recognition crop can include an extension line or a box.
    // Discard peripheral rules and speckles before measuring the leading glyph.
    // On clean originals a thick rim can itself exceed half the crop
    // width. Check intact counters before trimming noisy peripheral rows.
    [
        (t, false),
        (t, true),
        (t.saturating_sub(30), true),
        (t.saturating_add(30), true),
    ]
    .into_iter()
    .any(|(level, trim)| {
        let mut pixels = luma.clone();
        for (y, line) in pixels.chunks_exact_mut(w).enumerate() {
            if trim
                && (y < h / 4 || y >= h - h / 4)
                && line.iter().filter(|&&v| v <= level).count() * 2 > w
            {
                line.fill(255)
            }
        }
        let glyphs = extract_ink_clusters(&pixels, w, h, level);
        let Some(c) = glyphs.into_iter().find(|g| {
            g.width() * 6 >= h && g.height() * 3 >= h && g.min_y < h * 2 / 3 && g.max_y > h / 3
        }) else {
            return false;
        };
        c.min_x * 3 < w
            && c.max_x * 4 < w * 3
            && c.width() * 2 >= c.height()
            && c.width() * 2 <= 3 * c.height()
            && check_slashed_topology_at_threshold(&pixels, w, c, level)
    })
}

// Only change an ambiguous orientation if there is a distinct slashed
// first glyph and exactly one closed loop in the adjacent digit.
pub(super) fn loop_after_diameter(image: &RgbImage) -> Option<char> {
    let (lum, t, _) = to_luma_and_threshold(image)?;
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut glyphs = ink_components(&lum, w, h, t).into_iter().filter(|g| {
        g.height() * 3 >= h && g.width() * 6 >= h && g.min_y < h * 2 / 3 && g.max_y > h / 3
    });
    let slash = glyphs.next()?;
    let digit = glyphs.next()?;
    if slash.max_x >= digit.min_x
        || digit.width() >= digit.height()
        || digit.height() * 3 < 2 * slash.height()
        || !check_slashed_topology_at_threshold(&lum, w, slash, t)
    {
        return None;
    }
    let (holes, _) = glyph_cavities(&lum, w, digit, t);
    let hole = holes.first()?;
    if holes.len() != 1 || hole.area * 16 < digit.width() * digit.height() {
        return None;
    }
    match hole.cy / digit.height() as f32 {
        0.18..=0.39 => Some('9'),
        0.61..=0.82 => Some('6'),
        _ => None,
    }
}

pub(super) fn diameter(image: &RgbImage, region: &mut Region) {
    let Some(raw) = region.text.as_deref() else {
        return;
    };
    let single = single_digit(region).is_some();
    let reversed = matches!(raw, "60" | "90");
    let value = if single {
        raw
    } else if reversed {
        &raw[..1]
    } else {
        let Some(v) = raw.strip_prefix(['0', 'ø', '∅', '⌀', 'Ø', 'φ', 'Φ']) else {
            return;
        };
        if !v.starts_with(|c: char| c.is_ascii_digit()) {
            return;
        }
        v
    };
    let mut digits = value.to_owned();
    let inferred = single || raw.starts_with(['0', 'φ', 'Φ']) || reversed;
    let ambiguous = value.starts_with(['6', '9']) && value.bytes().all(|v| v.is_ascii_digit());
    if inferred || ambiguous {
        let Some((l, t, r, b)) =
            polygon_clamped_bbox(&region.polygon, image.width(), image.height())
        else {
            return;
        };
        if (r - l).min(b - t) < 10 || (r - l).max(b - t) > 1024 {
            return;
        }
        let patch = imageops::crop_imm(image, l, t, r - l, b - t).to_image();
        let upright = if b - t > r - l {
            imageops::rotate90(&patch)
        } else {
            patch
        };
        if single || reversed {
            let Some((lum, t, _)) = to_luma_and_threshold(&upright) else {
                return;
            };
            let (w, h) = (upright.width() as usize, upright.height() as usize);
            let glyphs: Vec<_> = ink_components(&lum, w, h, t)
                .into_iter()
                .filter(|g| {
                    g.height() * 5 >= h * 2
                        && g.width() * 6 >= h
                        && g.min_y < h * 2 / 3
                        && g.max_y > h / 3
                })
                .collect();
            if let [a, b] = glyphs.as_slice()
                && a.max_x < b.min_x
            {
                // A single digit cannot explain two distinct full-size glyphs.
                // For a trailing zero, an off-center loop also contradicts OCR.
                let (holes, _) = glyph_cavities(&lum, w, *b, t);
                if single
                    || (holes.len() == 1 && (holes[0].cy / b.height() as f32 - 0.5).abs() > 0.12)
                {
                    region.recognition_confidence = None;
                }
            } else if single {
                return;
            }
        }
        if !leading_slash(&upright) {
            return;
        }
        if ambiguous {
            if let Some(d) = loop_after_diameter(&upright) {
                digits.replace_range(..1, &d.to_string());
            } else if reversed {
                // Never guess the value of a rotated pair from confidence alone.
                region.recognition_confidence = None;
                return;
            }
        }
    }
    let corrected = format!("Ø{digits}");
    if corrected != raw {
        if inferred || digits != value {
            region.recognition_confidence = None;
        }
        region.ocr_source = region.text.replace(corrected);
    }
}

// Two stacked single digits may be separate dimensions or a split
// vertical label. If re-reading cannot resolve them, require review.
fn overlap(image: &RgbImage, a: &Region, b: &Region) -> bool {
    if single_digit(b).is_none() {
        return false;
    }
    let bounds = |r: &Region| polygon_clamped_bbox(&r.polygon, image.width(), image.height());
    let (Some((x, y, r, d)), Some((l, u, e, f))) = (bounds(a), bounds(b)) else {
        return false;
    };
    x.max(l) < r.min(e) && r.min(e) - x.max(l) > (r - x).max(e - l) / 2 && y.max(u) < d.min(f)
}

fn single_digit(r: &Region) -> Option<&str> {
    r.text
        .as_deref()
        .filter(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
}

// Vertical labels can be cut in two by a horizontal extension line. Only join
// overlapping boxes if both fragments and the re-read agree in drawing order.
fn vertical_pair(image: &RgbImage, a: &Region, b: &Region) -> Option<(Region, RgbImage)> {
    // Detection is sorted in row bands. Within a band the lower box
    // may arrive first if its left edge extends farther to the left.
    let bounds = |r: &Region| polygon_clamped_bbox(&r.polygon, image.width(), image.height());
    let (aa, bb) = (bounds(a)?, bounds(b)?);
    let (a, b, (x, y, r, d), (l, u, e, f)) = if aa.1 <= bb.1 {
        (a, b, aa, bb)
    } else {
        (b, a, bb, aa)
    };
    let top = a.text.as_deref()?;
    let top = top.strip_prefix(['i', '|']).unwrap_or(top);
    let bottom = single_digit(b)?;
    if top.len() != 1 || !top.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    if bottom == "0"
        || ![a, b].iter().all(|r| {
            r.detection_confidence
                .is_some_and(|v| v < MIN_UPRIGHT_CONFIDENCE)
        })
    {
        return None;
    }
    let (left, right) = (x.min(l), r.max(e));
    let w = right - left;
    if !(16..=384).contains(&w)
        || y >= u
        || u >= d
        || d >= f
        || (d - u) * 2 > w
        || r.min(e).saturating_sub(x.max(l)) * 4 < w * 3
        || f - y < w
        || (f - y) * 2 > w * 3
    {
        return None;
    }
    let mut patch = imageops::crop_imm(image, left, y, w, f - y).to_image();
    let mut removed = 0;
    for row in u.saturating_sub(w / 8).max(y)..d {
        if (left..right)
            .filter(|&col| crate::is_dark_pixel(image, col, row, 145))
            .count()
            * 4
            >= w as usize * 3
        {
            removed += 1;
            for col in 0..w {
                patch.put_pixel(col, row - y, Rgb([255; 3]))
            }
        }
    }
    if removed == 0 || removed * 6 > w {
        return None;
    }
    let candidate = Region {
        text: Some(format!("{bottom}{top}")),
        ocr_source: Some(format!("{bottom} | {}", a.text.as_deref()?)),
        detection_confidence: None,
        recognition_confidence: None,
        polygon: [(left, y), (right, y), (right, f), (left, f)]
            .map(|(x, y)| Point {
                x: x as f32,
                y: y as f32,
            })
            .to_vec(),
    };
    Some((candidate, imageops::rotate90(&patch)))
}

impl OarEngine {
    pub(super) fn join_fragments(
        &self,
        image: &RgbImage,
        regions: &mut Vec<Region>,
    ) -> Result<(), OcrError> {
        // Work across recognition batch boundaries, after the streaming preview.
        let mut consumed = vec![false; regions.len()];
        for i in 0..regions.len() {
            if consumed[i]
                || !regions[i]
                    .text
                    .as_deref()
                    .is_some_and(|s| s.len() <= 2 && s.ends_with(|c: char| c.is_ascii_digit()))
            {
                continue;
            }
            for j in i + 1..regions.len() {
                if consumed[j] {
                    continue;
                }
                if single_digit(&regions[i]).is_some() && overlap(image, &regions[i], &regions[j]) {
                    regions[i].recognition_confidence = None;
                    regions[j].recognition_confidence = None;
                }
                let Some((mut candidate, patch)) = vertical_pair(image, &regions[i], &regions[j])
                else {
                    continue;
                };
                let input = Arc::new(pad_border(&patch, CROP_BORDER_PX));
                if let Some((text, score)) = recognize_batch(&self.recognizer, &[input])?.pop()
                    && Some(text.trim()) == candidate.text.as_deref()
                    && score >= MIN_UPRIGHT_CONFIDENCE
                {
                    candidate.recognition_confidence = Some(score);
                    regions[i] = candidate;
                    consumed[j] = true;
                    break;
                }
            }
        }
        let mut removed = consumed.into_iter();
        regions.retain(|_| removed.next() == Some(false));
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn joining_requires_a_rule_and_uncertain_boxes() {
    let digit = |s: &str, y: f32, b: f32| Region {
        text: Some(s.to_owned()),
        ocr_source: None,
        detection_confidence: Some(0.65),
        recognition_confidence: Some(0.99),
        polygon: [(0., y), (40., y), (40., b), (0., b)]
            .map(|(x, y)| Point { x, y })
            .to_vec(),
    };
    let mut im = RgbImage::from_pixel(40, 55, Rgb([255; 3]));
    let mut a = digit("5", 0., 32.);
    let b = digit("2", 29., 55.);
    assert!(overlap(&im, &a, &b));
    assert!(!overlap(&im, &a, &digit("8", 33., 55.)));
    assert!(vertical_pair(&im, &a, &b).is_none());
    for x in 0..40 {
        im.put_pixel(x, 30, Rgb([0; 3]))
    }
    let (joined, _) = vertical_pair(&im, &a, &b).unwrap();
    assert_eq!(joined.text.as_deref(), Some("25"));
    assert_eq!(vertical_pair(&im, &b, &a).unwrap().0.text, joined.text);
    assert_eq!(joined.ocr_source.as_deref(), Some("2 | 5"));
    a.text = Some("i5".into());
    let (noisy, _) = vertical_pair(&im, &a, &b).unwrap();
    assert_eq!(noisy.text.as_deref(), Some("25"));
    assert_eq!(noisy.ocr_source.as_deref(), Some("2 | i5"));
    a.text = Some("15".into());
    assert!(vertical_pair(&im, &a, &b).is_none());
    a.text = Some("5".into());
    a.detection_confidence = Some(0.99);
    assert!(vertical_pair(&im, &a, &b).is_none());
}
