//! Search unclaimed ink for short labels lost at extension lines.
//! Neighboring dimensions constrain the layout, never the value.
use super::*;
use crate::{is_dark_pixel, polygon_clamped_bbox};

type Rect = (u32, u32, u32, u32);

fn inside((l, t, r, b): Rect, x: u32, y: u32) -> bool {
    (l..=r).contains(&x) && (t..=b).contains(&y)
}

fn weak_loop(r: &Region) -> bool {
    matches!(r.text.as_deref(), Some("b" | "q" | "g"))
        && r.detection_confidence.is_some_and(|v| v < 0.65)
}

fn candidates(image: &RgbImage, regions: &[Region]) -> Vec<(Rect, Option<&'static str>)> {
    let (w, h) = image.dimensions();
    let boxes: Vec<_> = regions
        .iter()
        .filter(|r| !weak_loop(r))
        .filter_map(|r| polygon_clamped_bbox(&r.polygon, w, h))
        .collect();
    let numbers: Vec<_> = regions
        .iter()
        .filter(|r| {
            r.text
                .as_deref()
                .is_some_and(|s| s.bytes().any(|b| b.is_ascii_digit()))
        })
        .filter_map(|r| polygon_clamped_bbox(&r.polygon, w, h))
        .collect();
    let mut result = Vec::new();
    if numbers.len() < 2 {
        return result;
    }
    // Tiles overlap by more than one candidate; never allocate a full-page
    // component map for a high-DPI scan.
    for y0 in (0..h).step_by(640) {
        for x0 in (0..w).step_by(640) {
            let tw = (w - x0).min(832);
            let th = (h - y0).min(832);
            let luma: Vec<_> = imageops::crop_imm(image, x0, y0, tw, th)
                .to_image()
                .pixels()
                .map(|p| {
                    ((77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2])) >> 8)
                        as u8
                })
                .collect();
            let parts: Vec<_> = ink_components(&luma, tw as usize, th as usize, 145)
                .into_iter()
                .filter(|c| {
                    (14..=144).contains(&c.height())
                        && c.width() * 5 >= c.height()
                        && c.width() < c.height()
                        && c.min_x > 0
                        && c.min_y > 0
                        && c.max_x + 1 < tw as usize
                        && c.max_y + 1 < th as usize
                })
                .collect();
            if parts.len() > 500 {
                continue;
            }
            for c in &parts {
                let (l, t, r, b) = (
                    x0 + c.min_x as u32,
                    y0 + c.min_y as u32,
                    x0 + c.max_x as u32 + 1,
                    y0 + c.max_y as u32 + 1,
                );
                let height = b - t;
                let (x, y) = ((l + r) / 2, (t + b) / 2);
                if boxes.iter().any(|&a| inside(a, x, y))
                    || result.iter().any(|&(a, _)| inside(a, x, y))
                {
                    continue;
                }
                let mut neighbors = parts.iter().filter(|a| {
                    a.min_x != c.min_x
                        && a.min_y.abs_diff(c.min_y) < c.height() / 4
                        && a.max_y.abs_diff(c.max_y) < c.height() / 4
                        && a.min_x < c.max_x + c.height() / 2
                        && a.max_x + c.height() / 2 > c.min_x
                });
                let (end, expected) = if let Some(right) = neighbors.next() {
                    if right.min_x <= c.max_x || neighbors.next().is_some() {
                        continue;
                    }
                    let end = x0 + right.max_x as u32 + 1;
                    // Require a baseline and two comparable text boxes in this row.
                    if numbers
                        .iter()
                        .filter(|&&(a, u, e, f)| {
                            ((u + f) / 2).abs_diff(y) < height / 2
                                && ((a + e) / 2).abs_diff(x) < height * 24
                                && (height..=height * 3).contains(&(f - u))
                        })
                        .take(2)
                        .count()
                        < 2
                        || !(b..(b + height).min(h)).any(|v| {
                            (l..end)
                                .filter(|&u| is_dark_pixel(image, u, v, 170))
                                .count()
                                * 2
                                > (end - l) as usize
                        })
                    {
                        continue;
                    }
                    (end, None)
                } else {
                    // An isolated digit interrupted both strokes of a center mark.
                    let span = height;
                    if l < span || t < span || r + span >= w || b + span >= h {
                        continue;
                    }
                    let across = |start| {
                        (t..b).any(|v| {
                            (start..start + span)
                                .filter(|&u| is_dark_pixel(image, u, v, 160))
                                .count()
                                * 4
                                >= span as usize
                        })
                    };
                    let along = |start| {
                        (l..r).any(|u| {
                            (start..start + span)
                                .filter(|&v| is_dark_pixel(image, u, v, 160))
                                .count()
                                * 4
                                >= span as usize
                        })
                    };
                    if (!across(l - span) && !across(r)) || !along(t - span) || !along(b) {
                        continue;
                    }
                    let glyph = imageops::crop_imm(image, l, t, r - l, b - t).to_image();
                    let Some((digit, false)) = super::recovery::loop_digit(&glyph) else {
                        continue;
                    };
                    (r, Some(digit))
                };
                // Reject a pair cut out of a longer number, including a
                // decimal point or a disconnected prefix adjacent to it.
                let gap = height / 4;
                if expected.is_none()
                    && (t..b).any(|v| {
                        (l.saturating_sub(gap)..l)
                            .chain(end..(end + gap).min(w))
                            .any(|u| is_dark_pixel(image, u, v, 120))
                    })
                {
                    continue;
                }
                if boxes
                    .iter()
                    .any(|&(a, u, e, f)| a < end && e > l && u < b && f > t)
                {
                    continue;
                }
                result.push(((l, t, end, b), expected));
                if result.len() >= 128 {
                    return result;
                }
            }
        }
    }
    result
}
impl OarEngine {
    pub(super) fn recover_unread(
        &self,
        image: &RgbImage,
        regions: &mut Vec<Region>,
    ) -> Result<(), OcrError> {
        let pending = candidates(image, regions);
        let crops: Vec<_> = pending
            .iter()
            .map(|&((l, t, r, b), _)| {
                let pad = (b - t) / 5;
                let mut patch =
                    RgbImage::from_pixel(r - l + pad * 2, b - t + pad * 2, Rgb([255; 3]));
                imageops::replace(
                    &mut patch,
                    &imageops::crop_imm(image, l, t, r - l, b - t).to_image(),
                    pad.into(),
                    pad.into(),
                );
                Arc::new(patch)
            })
            .collect();
        for (((l, t, r, b), expected), (s, score)) in pending
            .into_iter()
            .zip(recognize_batch(&self.recognizer, &crops)?)
        {
            let text = s.trim();
            if !score.is_finite()
                || score < MIN_UPRIGHT_CONFIDENCE
                || !text.bytes().all(|b| b.is_ascii_digit())
                || expected.map_or(text.len() != 2, |e| e != text)
            {
                continue;
            }
            let prior = regions.iter().find(|p| {
                weak_loop(p)
                    && polygon_clamped_bbox(&p.polygon, image.width(), image.height())
                        .is_some_and(|rect| inside(rect, (l + r) / 2, (t + b) / 2))
            });
            if prior.is_some() && expected.is_none() {
                continue;
            }
            regions.push(Region {
                text: Some(text.into()),
                ocr_source: prior.and_then(|p| p.text.clone()),
                detection_confidence: None,
                recognition_confidence: Some(score),
                polygon: [(l, t), (r, t), (r, b), (l, b)]
                    .map(|(x, y)| Point {
                        x: x as f32,
                        y: y as f32,
                    })
                    .to_vec(),
            });
        }
        Ok(())
    }
}

#[test]
fn missing_pair_requires_an_aligned_row_and_cannot_duplicate_a_region() {
    let mut im = RgbImage::from_pixel(400, 190, Rgb([255; 3]));
    for y in 62..96 {
        for x in (165..180).chain(185..201) {
            im.put_pixel(x, y, Rgb([0; 3]))
        }
    }
    let anchor = |x: f32| Region {
        text: Some("27".into()),
        ocr_source: None,
        detection_confidence: None,
        recognition_confidence: None,
        polygon: vec![
            Point { x, y: 54. },
            Point {
                x: x + 48.,
                y: 102.,
            },
        ],
    };
    let mut rs = vec![anchor(25.), anchor(306.)];
    assert!(candidates(&im, &rs).is_empty());
    for x in 100..260 {
        im.put_pixel(x, 106, Rgb([0; 3]))
    }
    assert_eq!(candidates(&im, &rs), vec![((165, 62, 201, 96), None)]);
    rs.push(anchor(161.));
    assert!(candidates(&im, &rs).is_empty());
}
