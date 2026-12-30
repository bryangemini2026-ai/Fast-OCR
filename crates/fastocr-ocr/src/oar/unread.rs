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

// A slashed circle may face either way on the sheet. The adjoining
// glyph defines the local baseline, not the angle of the page.
fn inclined_pair(
    image: &RgbImage,
    origin: (u32, u32),
    a: InkCluster,
    b: InkCluster,
) -> Option<(Rect, RgbImage)> {
    let x = a.center_x();
    let y = (a.min_y + a.max_y) as f32 / 2.;
    let dx = b.center_x() - x;
    let dy = (b.min_y + b.max_y) as f32 / 2. - y;
    let size = a.width().max(a.height()) as f32;
    let len = dx.hypot(dy);
    if !(0.60 * size..1.42 * size).contains(&len)
        || dx < 0.25 * len
        || dy.abs() < 0.35 * len
        || !(0.52 * size..1.12 * size).contains(&(b.width().max(b.height()) as f32))
    {
        return None;
    }
    let side = (size * 1.4).ceil() as u32;
    let (l, t) = (
        origin.0 + a.min_x.min(b.min_x) as u32,
        origin.1 + a.min_y.min(b.min_y) as u32,
    );
    let (r, d) = (
        origin.0 + a.max_x.max(b.max_x) as u32 + 1,
        origin.1 + a.max_y.max(b.max_y) as u32 + 1,
    );
    let patch = RgbImage::from_fn(side + len.round() as u32, side, |u, v| {
        let u = u as f32 - side as f32 / 2.;
        let v = v as f32 - side as f32 / 2.;
        let px = (origin.0 as f32 + x + (u * dx - v * dy) / len).round() as u32;
        let py = (origin.1 as f32 + y + (u * dy + v * dx) / len).round() as u32;
        if (l..r).contains(&px) && (t..d).contains(&py) {
            *image.get_pixel(px, py)
        } else {
            Rgb([255; 3])
        }
    });
    precision::leading_slash(&patch).then_some(((l, t, r, d), patch))
}

fn candidates(
    image: &RgbImage,
    regions: &[Region],
    inclined: &mut Vec<(Rect, RgbImage)>,
) -> Vec<(Rect, Option<&'static str>)> {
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
                        && c.width() * 3 <= c.height() * 4
                        && c.min_x > 0
                        && c.min_y > 0
                        && c.max_x + 1 < tw as usize
                        && c.max_y + 1 < th as usize
                })
                .collect();
            if parts.len() > 500 {
                continue;
            }
            for &a in &parts {
                if inclined.len() >= 64 || a.width().abs_diff(a.height()) > a.height() / 3 {
                    continue;
                }
                let (holes, _) = glyph_cavities(&luma, tw as usize, a, 145);
                if holes.len() != 2 || holes[1].area * 5 < holes[0].area {
                    continue;
                }
                for &b in &parts {
                    if let Some((rect @ (l, t, r, d), patch)) = inclined_pair(image, (x0, y0), a, b)
                        && !inclined
                            .iter()
                            .any(|(prior, _)| inside(*prior, (l + r) / 2, (t + d) / 2))
                    {
                        inclined.push((rect, patch));
                        break;
                    }
                }
            }
            for c in parts.iter().filter(|c| c.width() < c.height()) {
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
                    a.width() < a.height()
                        && a.min_x != c.min_x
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
        let mut inclined = vec![];
        let pending = candidates(image, regions, &mut inclined);
        for ((l, t, r, b), patch) in inclined {
            let mut prior = regions.iter_mut().find(|p| {
                polygon_clamped_bbox(&p.polygon, image.width(), image.height())
                    .is_some_and(|q| inside(q, (l + r) / 2, (t + b) / 2))
            });
            if let Some(p) = prior.as_deref() {
                let parsed = crate::parse_drawing_region(
                    p.text.as_deref(),
                    p.detection_confidence,
                    p.recognition_confidence,
                );
                if !matches!(p.text.as_deref(), Some("60" | "90"))
                    && (crate::keep_dimension(image, p, &parsed)
                        || p.text.as_deref().is_some_and(|s| s.chars().count() > 3))
                {
                    continue;
                }
            }
            if let Some(p) = prior.as_deref_mut()
                && matches!(p.text.as_deref(), Some("60" | "90"))
            {
                if let Some(digit) = precision::loop_after_diameter(&patch) {
                    p.ocr_source = p.text.replace(format!("Ø{digit}"));
                    p.recognition_confidence = None;
                }
                continue;
            }
            if let Some((s, score)) = self.recognize_crop(&patch)?
                && score >= MIN_UPRIGHT_CONFIDENCE
                && let Some(v) = s.trim().strip_prefix(['Ø', 'ø', '∅', '⌀', '0', 'Φ'])
                && v.len() == 1
                && v.as_bytes()[0].is_ascii_digit()
            {
                let recovered = Region {
                    text: Some(format!("Ø{v}")),
                    ocr_source: prior.as_deref().and_then(|p| p.text.clone()).or(Some(s)),
                    recognition_confidence: Some(score),
                    detection_confidence: None,
                    polygon: [(l, t), (r, t), (r, b), (l, b)]
                        .map(|(x, y)| Point {
                            x: x as f32,
                            y: y as f32,
                        })
                        .to_vec(),
                };
                if let Some(p) = prior {
                    *p = recovered;
                } else {
                    regions.push(recovered);
                }
            }
        }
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
fn inclined_pair_requires_a_real_slash() {
    let a = InkCluster {
        min_x: 30,
        max_x: 70,
        min_y: 30,
        max_y: 70,
    };
    let b = InkCluster {
        min_x: 69,
        max_x: 95,
        min_y: 69,
        max_y: 95,
    };
    for slash in [false, true] {
        let im = RgbImage::from_fn(125, 125, |x, y| {
            let d = (x as f32 - 50.).hypot(y as f32 - 50.);
            let ink = (16.0..20.0).contains(&d) || slash && (48..=52).contains(&y) && d < 20.;
            Rgb([if ink { 0 } else { 255 }; 3])
        });
        assert_eq!(inclined_pair(&im, (0, 0), a, b).is_some(), slash);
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
    assert!(candidates(&im, &rs, &mut vec![]).is_empty());
    for x in 100..260 {
        im.put_pixel(x, 106, Rgb([0; 3]))
    }
    assert_eq!(
        candidates(&im, &rs, &mut vec![]),
        vec![((165, 62, 201, 96), None)]
    );
    rs.push(anchor(161.));
    assert!(candidates(&im, &rs, &mut vec![]).is_empty());
}
