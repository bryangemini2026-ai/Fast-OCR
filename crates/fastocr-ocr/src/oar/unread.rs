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
    let (rect, patch) = oriented_pair(image, origin, a, b, 1.42)?;
    precision::leading_slash(&patch).then_some((rect, patch))
}
pub(super) fn oriented_pair(
    image: &RgbImage,
    origin: (u32, u32),
    a: InkCluster,
    b: InkCluster,
    max_spacing: f32,
) -> Option<(Rect, RgbImage)> {
    let x = a.center_x();
    let y = (a.min_y + a.max_y) as f32 / 2.;
    let dx = b.center_x() - x;
    let dy = (b.min_y + b.max_y) as f32 / 2. - y;
    let size = a.width().max(a.height()) as f32;
    let len = dx.hypot(dy);
    if !(0.60 * size..max_spacing * size).contains(&len)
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
        let px = (origin.0 as f32 + x + (u * dx - v * dy) / len).round() as i64;
        let py = (origin.1 as f32 + y + (u * dy + v * dx) / len).round() as i64;
        if px >= i64::from(l) && px < i64::from(r) && py >= i64::from(t) && py < i64::from(d) {
            *image.get_pixel(px as u32, py as u32)
        } else {
            Rgb([255; 3])
        }
    });
    Some(((l, t, r, d), patch))
}

// A broken dimension line continues at the same height on both sides.
fn flanked(im: &RgbImage, (l, t, r, b): Rect) -> bool {
    let n = b - t;
    if l < n || r + n >= im.width() {
        return false;
    }
    (t..b).any(|y| {
        [l - n, r + n / 3].into_iter().all(|x| {
            (x..x + n / 2)
                .filter(|&u| is_dark_pixel(im, u, y, 180))
                .count()
                * 3
                >= n as usize
        })
    })
}

// Require a vertical line above and below the isolated, rotated glyph.
fn vertical_guide(im: &RgbImage, (l, t, r, b): Rect) -> bool {
    let n = r - l;
    if t < 2 * n || b + 2 * n >= im.height() || l < n || r + 2 * n >= im.width() {
        return false;
    }
    if (t - n / 3..b + n / 3).any(|y| {
        (l - n / 4..r + n / 4)
            .any(|x| !inside((l, t, r - 1, b - 1), x, y) && is_dark_pixel(im, x, y, 130))
    }) {
        return false;
    }
    [l - n, r + n / 3].into_iter().any(|start| {
        (start..start + n).any(|x| {
            [t - 2 * n, b].into_iter().all(|y| {
                (y..y + 2 * n)
                    .filter(|&v| is_dark_pixel(im, x, v, 180))
                    .count()
                    >= n as usize / 2
            })
        })
    })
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
    let raw = image.as_raw();
    let img_stride = w as usize * 3;
    let mut luma: Vec<u8> = Vec::with_capacity(832 * 832);
    let mut visited: Vec<u8> = Vec::new();
    let mut stamp = 0u8;
    let mut stack: Vec<(usize, usize)> = Vec::new();

    for y0 in (0..h).step_by(640) {
        for x0 in (0..w).step_by(640) {
            let tw = (w - x0).min(832);
            let th = (h - y0).min(832);
            let tw_us = tw as usize;
            let th_us = th as usize;
            luma.clear();
            let row_byte_start = x0 as usize * 3;
            let row_byte_len = tw_us * 3;
            for dy in 0..th_us {
                let src_off = (y0 as usize + dy) * img_stride + row_byte_start;
                for p in raw[src_off..src_off + row_byte_len].as_chunks::<3>().0 {
                    luma.push(
                        ((77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2])) >> 8)
                            as u8,
                    );
                }
            }
            let mut parts: Vec<_> = ink_components_with_scratch(
                &luma,
                tw_us,
                th_us,
                145,
                &mut visited,
                &mut stamp,
                &mut stack,
            )
            .into_iter()
            .filter(|c| {
                (14..=144).contains(&c.height())
                    && c.width() * 5 >= c.height()
                    && c.width() <= c.height() * 2
                    && c.min_x > 0
                    && c.min_y > 0
                    && c.max_x + 1 < tw_us
                    && c.max_y + 1 < th_us
            })
            .collect();
            if parts.len() > 500 {
                continue;
            }
            for a in parts.iter().filter(|a| a.width() * 3 > a.height() * 4) {
                let rect = (
                    x0 + a.min_x as u32,
                    y0 + a.min_y as u32,
                    x0 + a.max_x as u32 + 1,
                    y0 + a.max_y as u32 + 1,
                );
                let (l, t, r, b) = rect;
                if result.len() < 128
                    && !boxes
                        .iter()
                        .chain(result.iter().map(|(q, _)| q))
                        .any(|&(x, y, u, v)| x < r && u > l && y < b && v > t)
                    && vertical_guide(image, rect)
                {
                    let patch = imageops::crop_imm(image, l, t, r - l, b - t).to_image();
                    if let Some((digit, true)) = super::recovery::loop_digit(&patch) {
                        result.push((rect, Some(digit)));
                    }
                }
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
            parts.retain(|c| c.width() * 3 <= c.height() * 4);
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
                    // Either a line interrupted by this pair or a supported baseline.
                    if !flanked(image, (l, t, end, b))
                        && (numbers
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
                            }))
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
        let region_bboxes: Vec<Option<Rect>> = regions
            .iter()
            .map(|p| polygon_clamped_bbox(&p.polygon, image.width(), image.height()))
            .collect();

        struct InclinedJob {
            rect: Rect,
            prior_idx: Option<usize>,
        }
        let mut batch_jobs: Vec<InclinedJob> = Vec::with_capacity(inclined.len());
        let mut batch_inputs: Vec<(Arc<RgbImage>, OrientationKind)> =
            Vec::with_capacity(inclined.len());

        for ((l, t, r, b), patch) in inclined {
            let cx = (l + r) / 2;
            let cy = (t + b) / 2;
            let prior_idx = region_bboxes
                .iter()
                .position(|q| q.is_some_and(|rect| inside(rect, cx, cy)));
            if let Some(pi) = prior_idx {
                let p = &regions[pi];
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
            if let Some(pi) = prior_idx
                && matches!(regions[pi].text.as_deref(), Some("60" | "90"))
            {
                if let Some(digit) = precision::loop_after_diameter(&patch) {
                    let p = &mut regions[pi];
                    p.ocr_source = p.text.replace(format!("Ø{digit}"));
                    p.recognition_confidence = None;
                }
                continue;
            }
            let (pw, ph) = patch.dimensions();
            if pw == 0 || ph == 0 {
                continue;
            }
            let padded = Arc::new(pad_border(&patch, CROP_BORDER_PX));
            let kind = if (ph as f32) >= 0.75 * (pw as f32) {
                OrientationKind::Square
            } else {
                OrientationKind::Wide
            };
            batch_jobs.push(InclinedJob {
                rect: (l, t, r, b),
                prior_idx,
            });
            batch_inputs.push((padded, kind));
        }

        if !batch_inputs.is_empty() {
            let outputs = self.recognize_crops(&batch_inputs)?;
            let mut updated_priors = std::collections::HashSet::new();
            for (job, rec) in batch_jobs.into_iter().zip(outputs) {
                let Some(s) = rec.text else {
                    continue;
                };
                let score = rec.confidence.unwrap_or(0.0);
                if score < MIN_UPRIGHT_CONFIDENCE {
                    continue;
                }
                let Some(v) = s.trim().strip_prefix(['Ø', 'ø', '∅', '⌀', '0', 'Φ']) else {
                    continue;
                };
                if v.len() != 1 || !v.as_bytes()[0].is_ascii_digit() {
                    continue;
                }
                let (l, t, r, b) = job.rect;
                if let Some(pi) = job.prior_idx {
                    if updated_priors.contains(&pi) {
                        let p = &regions[pi];
                        let parsed = crate::parse_drawing_region(
                            p.text.as_deref(),
                            p.detection_confidence,
                            p.recognition_confidence,
                        );
                        if !matches!(p.text.as_deref(), Some("60" | "90"))
                            && (crate::keep_dimension(image, p, &parsed)
                                || p.text.as_deref().is_some_and(|txt| txt.chars().count() > 3))
                        {
                            continue;
                        }
                    }
                    let recovered = Region {
                        text: Some(format!("Ø{v}")),
                        ocr_source: regions[pi].text.clone().or(Some(s)),
                        recognition_confidence: Some(score),
                        detection_confidence: None,
                        polygon: [(l, t), (r, t), (r, b), (l, b)]
                            .map(|(x, y)| Point {
                                x: x as f32,
                                y: y as f32,
                            })
                            .to_vec(),
                    };
                    regions[pi] = recovered;
                    updated_priors.insert(pi);
                } else {
                    regions.push(Region {
                        text: Some(format!("Ø{v}")),
                        ocr_source: Some(s),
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
        }
        let crops: Vec<_> = pending
            .iter()
            .map(|&((l, t, r, b), expected)| {
                if expected.is_some() && r - l > b - t {
                    let glyph = imageops::rotate90(
                        &imageops::crop_imm(image, l, t, r - l, b - t).to_image(),
                    );
                    return Arc::new(pad_border(&glyph, (r - l) / 5));
                }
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
fn guide_requires_both_sides_and_an_isolated_glyph() {
    let mut im = RgbImage::from_pixel(200, 200, Rgb([255; 3]));
    let rect = (75, 90, 105, 110);
    for y in 40..90 {
        im.put_pixel(125, y, Rgb([0; 3]));
    }
    assert!(!vertical_guide(&im, rect));
    for y in 110..150 {
        im.put_pixel(125, y, Rgb([0; 3]));
    }
    assert!(vertical_guide(&im, rect));
    im.put_pixel(90, 85, Rgb([0; 3]));
    assert!(!vertical_guide(&im, rect));
    for x in 30..68 {
        im.put_pixel(x, 95, Rgb([0; 3]));
    }
    assert!(!flanked(&im, rect));
    for x in 111..160 {
        im.put_pixel(x, 95, Rgb([0; 3]));
    }
    assert!(flanked(&im, rect));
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

#[test]
fn inclined_pair_does_not_smear_origin_pixel_on_negative_sample_coords() {
    let mut im = RgbImage::from_pixel(125, 125, Rgb([255; 3]));
    // Black pixel right at (0, 0): negative rotated coordinates must map to white, never clamp to 0.
    im.put_pixel(0, 0, Rgb([0; 3]));
    // Draw a ring centered near (20, 20) with a horizontal slash and companion near (44, 44)
    // so radius reaches into negative image coordinates while l = 0, t = 0.
    let a = InkCluster {
        min_x: 0,
        max_x: 40,
        min_y: 0,
        max_y: 40,
    };
    let b = InkCluster {
        min_x: 39,
        max_x: 65,
        min_y: 39,
        max_y: 65,
    };
    for y in 0..45u32 {
        for x in 0..45u32 {
            let d = (x as f32 - 20.).hypot(y as f32 - 20.);
            if (16.0..20.0).contains(&d) || (18..=22).contains(&y) && d < 20. {
                im.put_pixel(x, y, Rgb([0; 3]));
            }
        }
    }
    if let Some((_, patch)) = inclined_pair(&im, (0, 0), a, b) {
        // Outer corner at (0, 0) corresponds to negative source coordinates and must stay white.
        assert_eq!(patch.get_pixel(0, 0).0, [255, 255, 255]);
    }
}
