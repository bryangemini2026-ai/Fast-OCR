//! Resolve ambiguous tokens on the original page before exporting any values.
use super::*;
use crate::polygon_clamped_bbox;
type Rect = (u32, u32, u32, u32);

// Require a connected stroke leaving the expanded crop and no separate glyph.
pub(crate) fn crossing_stroke(im: &RgbImage, (l, t, r, b): Rect) -> bool {
    let (w, h) = (r - l, b - t);
    let (x, y) = (l.saturating_sub(w / 2), t.saturating_sub(h / 2));
    let sub = imageops::crop_imm(
        im,
        x,
        y,
        (r + w / 2).min(im.width()) - x,
        (b + h / 2).min(im.height()) - y,
    )
    .to_image();
    let Some((lum, _, _)) = to_luma_and_threshold(&sub) else {
        return false;
    };
    let (u, v) = (sub.width() as usize, sub.height() as usize);
    let parts = ink_components(&lum, u, v, 145);
    if dashed_axes(&parts, u, v) {
        return true;
    }
    let mut crossing = false;
    for a in parts {
        if a.max_x as u32 + x < l + w / 4
            || a.min_x as u32 + x > r - w / 4
            || a.max_y as u32 + y < t + h / 4
            || a.min_y as u32 + y > b - h / 4
        {
            continue;
        }
        if a.min_x == 0 || a.min_y == 0 || a.max_x + 1 == u || a.max_y + 1 == v {
            crossing = true;
        } else if a.width().max(a.height()) * 3 >= w.max(h) as usize {
            return false;
        }
    }
    crossing
}

// A gap at the intersection of two broken centerlines can isolate a short
// stem. Require continuations on both axes and veto any substantial glyph.
fn dashed_axes(parts: &[InkCluster], w: usize, h: usize) -> bool {
    let mut arms = [false; 4];
    for &a in parts {
        let (x, y) = (a.min_x + a.max_x, a.min_y + a.max_y);
        if a.width() * 4 <= a.height() && a.height() * 7 >= h && x.abs_diff(w) < w / 4 {
            if y.abs_diff(h) < h / 4 {
                arms[0] = true;
            }
            if y < h / 2 {
                arms[1] = true;
            }
        } else if a.height() * 4 <= a.width() && a.width() * 7 >= w && y.abs_diff(h) < h / 3 {
            if a.max_x < w / 2 {
                arms[2] = true;
            }
            if a.min_x > w / 2 {
                arms[3] = true;
            }
        } else if x.abs_diff(w) < w / 2
            && y.abs_diff(h) < h / 2
            && a.width().max(a.height()) * 6 >= w.min(h)
        {
            return false;
        }
    }
    arms.into_iter().all(|v| v)
}

fn polygon((l, t, r, b): Rect) -> Vec<Point> {
    [(l, t), (r, t), (r, b), (l, b)]
        .map(|(x, y)| Point {
            x: x as f32,
            y: y as f32,
        })
        .to_vec()
}
fn center(a: InkCluster) -> (f32, f32) {
    (a.center_x(), (a.min_y + a.max_y) as f32 / 2.)
}

// Project the two cavities onto the local reading direction. An 8 has
// vertically stacked counters, a slashed circle has diagonally offset ones.
fn slash(lum: &[u8], w: usize, t: u8, a: InkCluster, b: InkCluster) -> Option<Option<char>> {
    let (x, y) = center(a);
    let (u, v) = center(b);
    let (dx, dy) = (u - x, v - y);
    let len = dx.hypot(dy);
    let size = a.height().max(a.width()) as f32;
    if dx < len * 0.18
        || !(0.48 * size..1.48 * size).contains(&len)
        || a.width() * 2 < a.height()
        || a.height() * 2 < a.width()
    {
        return None;
    }
    let (holes, _) = glyph_cavities(lum, w, a, t);
    if holes.len() != 2
        || holes[1].area * 5 < holes[0].area
        || holes[1].area * 25 < a.height() * a.width()
    {
        return None;
    }
    let (hx, hy) = (holes[0].cx - holes[1].cx, holes[0].cy - holes[1].cy);
    let along = (hx * dx + hy * dy) / len;
    let down = (hy * dx - hx * dy) / len;
    if along * down <= 0. || along.abs() < size * 0.105 || down.abs() < size * 0.10 {
        return None;
    }
    let (loops, _) = glyph_cavities(lum, w, b, t);
    let digit = if let [hole] = loops.as_slice()
        && hole.area * 22 >= b.height() * b.width()
    {
        let offset = ((hole.cy + b.min_y as f32 - v) * dx - (hole.cx + b.min_x as f32 - u) * dy)
            / len
            / size;
        if offset < -0.09 {
            Some('9')
        } else if offset > 0.09 {
            Some('6')
        } else {
            None
        }
    } else {
        None
    };
    Some(digit)
}

fn diameter(im: &RgbImage, s: &str) -> Option<String> {
    let reversed = matches!(s.trim_start_matches(['-', '.']), "60" | "90");
    let value = if reversed { "" } else { s.strip_prefix('0')? };
    if !reversed
        && (!value.starts_with(|c: char| c.is_ascii_digit())
            || !value.chars().all(|c| c.is_ascii_digit() || c == '.'))
    {
        return None;
    }
    let (lum, level, _) = to_luma_and_threshold(im)?;
    let (w, h) = (im.width() as usize, im.height() as usize);
    for t in [level, 145, level.saturating_add(20)] {
        let glyphs: Vec<_> = ink_components(&lum, w, h, t)
            .into_iter()
            .filter(|a| {
                let d = a.width().max(a.height());
                a.min_x > 0
                    && a.min_y > 0
                    && a.max_x + 1 < w
                    && a.max_y + 1 < h
                    && d >= 10
                    && d * 6 >= w.max(h)
                    && d * 2 <= w.max(h) + 8
                    && a.width().min(a.height()) * 4 >= d
            })
            .collect();
        let [a, b, ..] = glyphs.as_slice() else {
            continue;
        };
        if let Some(digit) = slash(&lum, w, t, *a, *b) {
            if reversed && glyphs.len() == 2 {
                return digit.map(|d| format!("Ø{d}"));
            }
            if !reversed && glyphs.len() == 1 + value.bytes().filter(u8::is_ascii_digit).count() {
                return Some(format!("Ø{value}"));
            }
        }
    }
    None
}

fn decimal_pair(a: &Region, b: &Region, aa: Rect, bb: Rect) -> Option<(Rect, String, String)> {
    let (top, base, (l, t, r, d), (x, y, u, v)) = if aa.1 < bb.1 {
        (a, b, aa, bb)
    } else {
        (b, a, bb, aa)
    };
    let suffix = top.text.as_deref()?;
    let tail = suffix.strip_prefix('.').unwrap_or(suffix);
    let first = base.text.as_deref()?;
    let width = r.max(u) - l.min(x);
    if tail.len() != 1
        || !(2..=4).contains(&first.len())
        || !first
            .bytes()
            .chain(tail.bytes())
            .all(|c| c.is_ascii_digit())
        || !(14..=160).contains(&width)
        || r.min(u).saturating_sub(l.max(x)) * 4 < 3 * width
        || d.abs_diff(y) > width / 3
        || d >= v
        || v - t < width * 2
        || v - t > width * 5
        || y >= v
        || v - y < width
    {
        return None;
    }
    Some((
        (l.min(x), t, r.max(u), v),
        format!("{first}.{tail}"),
        format!("{first} | {suffix}"),
    ))
}

fn marked(p: &mut Region, value: String) {
    let old = p.text.replace(value);
    if p.ocr_source.is_none() {
        p.ocr_source = old;
    }
    p.recognition_confidence = None;
}

impl OarEngine {
    fn reread(&self, im: &RgbImage) -> Result<Option<String>, OcrError> {
        let x = Arc::new(pad_border(im, im.height() / 6));
        Ok(recognize_batch(&self.recognizer, &[x])?
            .pop()
            .and_then(|(s, v)| (v >= MIN_UPRIGHT_CONFIDENCE).then(|| s.trim().to_owned())))
    }
    pub(super) fn check_fragments(
        &self,
        im: &RgbImage,
        regions: &mut Vec<Region>,
    ) -> Result<(), OcrError> {
        let bounds = |p: &Region| polygon_clamped_bbox(&p.polygon, im.width(), im.height());
        let mut skip = vec![false; regions.len()];
        for i in 0..regions.len() {
            if skip[i] {
                continue;
            }
            let Some(rect @ (l, t, r, b)) = bounds(&regions[i]) else {
                continue;
            };
            let (w, h) = (r - l, b - t);
            if w.min(h) < 8 || w.max(h) > 512 {
                continue;
            }
            let Some(s) = regions[i].text.clone() else {
                continue;
            };
            if s.starts_with('0') && !s.starts_with("0.")
                || matches!(s.as_str(), "-60" | "-90" | ".90" | ".60")
            {
                let patch = imageops::crop_imm(im, l, t, w, h).to_image();
                if let Some(v) = diameter(&patch, &s) {
                    marked(&mut regions[i], v);
                } else if s.starts_with('0') && !s.starts_with("0.") {
                    regions[i].recognition_confidence = None;
                }
            }
            if let Some(v) = s.strip_prefix('|')
                && h > w
                && v.contains('.')
                && v.chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                let end = (t + h * 3 / 4..b)
                    .find(|&y| {
                        (l..r)
                            .filter(|&x| crate::is_dark_pixel(im, x, y, 145))
                            .count()
                            * 4
                            >= w as usize * 3
                    })
                    .unwrap_or(b);
                let patch =
                    imageops::rotate90(&imageops::crop_imm(im, l, t, w, end - t).to_image());
                if self.reread(&patch)?.as_deref() == Some(v) {
                    marked(&mut regions[i], v.into());
                }
            }
            if let Some(n) = s.strip_suffix('.')
                && (1..=4).contains(&n.len())
                && n.bytes().all(|b| b.is_ascii_digit())
            {
                regions[i].recognition_confidence = None;
                // At a steep angle the detector may clip the final glyph and
                // report its top separately. Keep the original reading as prefix.
                let pad = w.min(h) / 3;
                let top = t.saturating_sub(pad);
                let right = (r + pad).min(im.width());
                let sub = imageops::crop_imm(im, l, top, right - l, b - top).to_image();
                if let Some((lum, level, _)) = to_luma_and_threshold(&sub) {
                    let parts: Vec<_> =
                        ink_components(&lum, sub.width() as usize, sub.height() as usize, level)
                            .into_iter()
                            .filter(|a| {
                                a.min_x > 0
                                    && a.min_y > 0
                                    && a.max_x + 1 < sub.width() as usize
                                    && a.max_y + 1 < sub.height() as usize
                                    && a.width().max(a.height()) * 6 >= h.max(w) as usize
                            })
                            .collect();
                    if parts.len() == n.len() + 1
                        && let (Some(&a), Some(&b)) = (parts.first(), parts.last())
                        && b.min_x < w as usize
                        && b.max_y >= (t - top) as usize
                        && let Some((_, patch)) =
                            unread::oriented_pair(&sub, (0, 0), a, b, n.len() as f32 * 1.7)
                        && let Some(label) = self.reread(&patch)?
                        && label
                            .strip_prefix(&s)
                            .is_some_and(|v| v.len() == 1 && v.as_bytes()[0].is_ascii_digit())
                    {
                        let extended = (
                            l,
                            t.min(top + b.min_y as u32),
                            r.max(l + b.max_x as u32 + 1),
                            rect.3,
                        );
                        regions[i].polygon = polygon(extended);
                        marked(&mut regions[i], label);
                    }
                }
            }
            if s == "V"
                && regions[i].detection_confidence.is_some_and(|v| v < 0.65)
                && w.max(h) <= 128
            {
                let size = w.max(h);
                let x = l.saturating_sub(size);
                let y = t.saturating_sub(size);
                let sub = imageops::crop_imm(
                    im,
                    x,
                    y,
                    (r + size * 2).min(im.width()) - x,
                    (b + size * 2).min(im.height()) - y,
                )
                .to_image();
                if let Some((lum, level, _)) = to_luma_and_threshold(&sub) {
                    let p =
                        ink_components(&lum, sub.width() as usize, sub.height() as usize, level);
                    if let Some(&a) = p.iter().find(|a| {
                        a.width().abs_diff(size as usize) < size as usize / 3
                            && a.height().abs_diff(size as usize) < size as usize / 3
                            && (center(**a).0 + x as f32 - (l + r) as f32 / 2.).abs()
                                < size as f32 / 3.
                            && (center(**a).1 + y as f32 - (t + b) as f32 / 2.).abs()
                                < size as f32 / 2.
                    }) {
                        for &other in &p {
                            if let Some((full, patch)) =
                                unread::oriented_pair(im, (x, y), a, other, 1.42)
                                && let Some(label) = self.reread(&patch)?
                                && label.len() == 2
                                && label.starts_with('M')
                                && label.as_bytes()[1].is_ascii_digit()
                                && !regions.iter().enumerate().any(|(j, z)| {
                                    j != i
                                        && bounds(z).is_some_and(|(a, b, c, d)| {
                                            a < full.2 && c > full.0 && b < full.3 && d > full.1
                                        })
                                })
                            {
                                regions[i].polygon = polygon(full);
                                marked(&mut regions[i], label);
                                break;
                            }
                        }
                    }
                }
            }
            // A frame edge through the waist splits both counters of an 8.
            if s.len() == 2
                && s.starts_with('8')
                && s.as_bytes()[1].is_ascii_uppercase()
                && w > h
                && h >= 30
                && w < 2 * h
            {
                let dark = |x, y| crate::is_dark_pixel(im, x, y, 145);
                if let Some(x) = (l + w / 4..l + w / 2)
                    .find(|&x| (t..b).filter(|&y| dark(x, y)).count() * 5 >= h as usize * 4)
                    && (t..t + h / 5)
                        .any(|y| (x..r).filter(|&u| dark(u, y)).count() * 5 >= (r - x) as usize * 4)
                    && (b - h / 5..b)
                        .any(|y| (x..r).filter(|&u| dark(u, y)).count() * 5 >= (r - x) as usize * 4)
                {
                    let left = x - h / 4;
                    let sub = imageops::crop_imm(im, left, t + h / 6, h / 2, h - h / 3).to_image();
                    if let Some((lum, level, _)) = to_luma_and_threshold(&sub) {
                        let a = InkCluster {
                            min_x: 0,
                            min_y: 0,
                            max_x: sub.width() as usize - 1,
                            max_y: sub.height() as usize - 1,
                        };
                        let (holes, _) = glyph_cavities(&lum, sub.width() as usize, a, level);
                        if [false, true].into_iter().all(|right| {
                            [false, true].into_iter().all(|lower| {
                                holes.iter().any(|z| {
                                    z.area >= 4
                                        && (z.cx > sub.width() as f32 / 2.) == right
                                        && (z.cy > sub.height() as f32 / 2.) == lower
                                })
                            })
                        }) {
                            regions[i].polygon =
                                polygon((left, t + h / 6, left + h / 2, b - h / 6));
                            marked(&mut regions[i], "8".into());
                        }
                    }
                }
            }
            if matches!(s.as_str(), "8" | "-8")
                && regions[i].detection_confidence.is_some_and(|v| v < 0.8)
            {
                let sub = imageops::crop_imm(im, l, t, w, h).to_image();
                if let Some((lum, level, _)) = to_luma_and_threshold(&sub) {
                    for a in ink_components(&lum, w as usize, h as usize, level) {
                        if a.min_x == 0
                            || a.min_y == 0
                            || a.max_x + 1 >= w as usize
                            || a.max_y + 1 >= h as usize
                            || a.width() >= a.height()
                            || a.height() * 3 < h as usize
                        {
                            continue;
                        }
                        let (holes, _) = glyph_cavities(&lum, w as usize, a, level);
                        if holes.len() != 2
                            || (holes[0].cy - holes[1].cy).abs() < a.height() as f32 * 0.3
                        {
                            continue;
                        }
                        if s == "8" && a.max_x < w as usize / 2 && w > h {
                            regions[i].polygon = polygon((
                                l + a.min_x as u32,
                                t + a.min_y as u32,
                                l + a.max_x as u32 + 1,
                                t + a.max_y as u32 + 1,
                            ));
                            regions[i].recognition_confidence = None;
                        } else if s == "-8"
                            && a.min_x > 0
                            && !(0..a.min_x).any(|x| {
                                (a.min_y + a.height() / 3..a.max_y - a.height() / 3)
                                    .any(|y| lum[y * w as usize + x] <= level)
                            })
                        {
                            marked(&mut regions[i], "8".into());
                        }
                        break;
                    }
                }
            }
            if s.len() > 4 || !s.ends_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            for j in i + 1..regions.len() {
                if skip[j] {
                    continue;
                }
                let Some(bb) = bounds(&regions[j]) else {
                    continue;
                };
                let Some((full @ (x, y, u, v), value, source)) =
                    decimal_pair(&regions[i], &regions[j], rect, bb)
                else {
                    continue;
                };
                let patch =
                    imageops::rotate90(&imageops::crop_imm(im, x, y, u - x, v - y).to_image());
                regions[i].recognition_confidence = None;
                regions[j].recognition_confidence = None;
                let retry = self.reread(&patch)?;
                if retry.as_ref() == Some(&value) {
                    regions[i] = Region {
                        polygon: polygon(full),
                        text: Some(value),
                        ocr_source: Some(source),
                        recognition_confidence: None,
                        detection_confidence: None,
                    };
                    skip[j] = true;
                    break;
                }
            }
        }
        let mut removed = skip.into_iter();
        regions.retain(|_| removed.next() == Some(false));
        Ok(())
    }
}

#[test]
fn broken_centerlines_need_both_axes_and_no_digit_flag() {
    let mut im = RgbImage::from_pixel(100, 100, Rgb([255; 3]));
    for y in (24..37).chain(44..56) {
        for x in 49..51 {
            im.put_pixel(x, y, Rgb([0; 3]));
        }
    }
    let rect = (34, 34, 66, 66);
    assert!(!crossing_stroke(&im, rect));
    for x in (20..40).chain(57..78) {
        for y in 41..43 {
            im.put_pixel(x, y, Rgb([0; 3]));
        }
    }
    assert!(crossing_stroke(&im, rect));
    for x in 44..54 {
        im.put_pixel(x, 55, Rgb([0; 3]));
    }
    assert!(!crossing_stroke(&im, rect));
}

#[test]
fn decimal_fragments_require_a_shared_column_and_small_gap() {
    let part = |s: &str| Region {
        polygon: vec![],
        text: Some(s.into()),
        ocr_source: None,
        recognition_confidence: Some(0.99),
        detection_confidence: None,
    };
    let (a, b) = (part("42"), part(".5"));
    let pair = |x, y| decimal_pair(&a, &b, (20, 65, 60, 125), (x, y, x + 40, y + 40));
    assert_eq!(pair(21, 22).map(|v| v.1), Some("42.5".to_owned()));
    assert!(pair(45, 22).is_none());
    assert!(pair(20, 1).is_none());
    let mut prior = part("08");
    marked(&mut prior, "Ø8".into());
    assert_eq!(prior.ocr_source.as_deref(), Some("08"));
    assert!(prior.recognition_confidence.is_none());
}

#[test]
fn diameter_needs_a_slash_not_just_two_loops() {
    for slashed in [false, true] {
        let im = RgbImage::from_fn(76, 48, |x, y| {
            let a = x as i32 - 22;
            let b = y as i32 - 24;
            let d = a * a + b * b;
            let line = if slashed { (a + b).abs() } else { b.abs() };
            if d < 290 && (d > 190 || line < 3) || (48..58).contains(&x) && (9..39).contains(&y) {
                Rgb([0; 3])
            } else {
                Rgb([255; 3])
            }
        });
        assert_eq!(diameter(&im, "01").is_some(), slashed);
        assert!(diameter(&im, "0.1").is_none());
    }
}
