//! Overlay bounding-box and Korean badge rendering with local collision avoidance.
use std::collections::HashMap;

use ab_glyph::{Font, PxScale, ScaleFont, point};
use image::{Rgb, RgbImage};
use serde::{Deserialize, Serialize};

use crate::{AnnotationItem, FontFace, InspectionStatus, Point};

const WHITE: Rgb<u8> = Rgb([255, 255, 255]);
const LEGEND_TEXT_COLOR: Rgb<u8> = Rgb([30, 30, 30]);
const LEGEND_BORDER_COLOR: Rgb<u8> = Rgb([90, 90, 90]);
const CANONICAL_GAUGE_ORDER: [&str; 6] = ["V.C", "M.M", "R.G", "C.G", "3차원", "줄자"];
const CUSTOM_GAUGE_PALETTE: [[u8; 3]; 6] = [
    [15, 118, 110],
    [67, 56, 202],
    [147, 51, 234],
    [161, 98, 7],
    [3, 105, 161],
    [159, 18, 57],
];

/// Canonical high-contrast RGB color for each gauge (white foreground text legible on all entries).
pub fn gauge_rgb(gauge: Option<&str>) -> [u8; 3] {
    match gauge.map(str::trim).filter(|g| !g.is_empty()) {
        Some("V.C") => [2, 119, 189],
        Some("M.M") => [198, 40, 40],
        Some("R.G") => [21, 128, 61],
        Some("C.G") => [180, 83, 9],
        Some("3차원") => [124, 58, 237],
        Some("줄자") => [190, 24, 93],
        Some(other) => {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for b in other.as_bytes() {
                hash ^= u64::from(*b);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            CUSTOM_GAUGE_PALETTE[(hash as usize) % CUSTOM_GAUGE_PALETTE.len()]
        }
        None => [100, 116, 139],
    }
}

#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub draw_legend: bool,
    pub font_size_px: Option<f32>,
    pub badge_scale: f32,
    pub badge_outline_only: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            draw_legend: true,
            font_size_px: None,
            badge_scale: 1.0,
            badge_outline_only: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberingStyle {
    /// Transparent background with rectangular border.
    BoxedTransparent,
    /// Transparent background with circular border.
    CircleTransparent,
    /// No background, no border (Shift+Click).
    PlainNoBackground,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NumberingOverlayItem {
    pub x: f32,
    pub y: f32,
    pub box_rect: Option<(f32, f32, f32, f32)>,
    pub anchor: Option<(f32, f32)>,
    pub number: Option<u32>,
    pub style: NumberingStyle,
    pub is_duplicate: bool,
    pub text_rgb: Option<[u8; 3]>,
    pub border_rgb: Option<[u8; 3]>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NumberingRenderOptions {
    pub font_size_px: f32,
    pub text_rgb: [u8; 3],
    pub border_rgb: [u8; 3],
}

impl Default for NumberingRenderOptions {
    fn default() -> Self {
        Self {
            font_size_px: 32.0,
            text_rgb: [0, 0, 0],
            border_rgb: [0, 0, 0],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Rect {
    fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x + w.max(0),
            y1: y + h.max(0),
        }
    }

    fn padded(self, pad: i32) -> Self {
        Self {
            x0: self.x0 - pad,
            y0: self.y0 - pad,
            x1: self.x1 + pad,
            y1: self.y1 + pad,
        }
    }

    fn width(self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    fn height(self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    fn overlap_area(self, other: Self) -> i64 {
        let ox = (self.x1.min(other.x1) - self.x0.max(other.x0)).max(0);
        let oy = (self.y1.min(other.y1) - self.y0.max(other.y0)).max(0);
        i64::from(ox) * i64::from(oy)
    }

    fn distance_sq_to(self, other: Self) -> i64 {
        let dx = if self.x1 < other.x0 {
            other.x0 - self.x1
        } else if other.x1 < self.x0 {
            self.x0 - other.x1
        } else {
            0
        };
        let dy = if self.y1 < other.y0 {
            other.y0 - self.y1
        } else if other.y1 < self.y0 {
            self.y0 - other.y1
        } else {
            0
        };
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
    }

    fn nearest_points(self, other: Self) -> ((i32, i32), (i32, i32)) {
        let ax = ((self.x0 + self.x1) / 2).clamp(other.x0, other.x1.max(other.x0));
        let bx = ((other.x0 + other.x1) / 2).clamp(self.x0, self.x1.max(self.x0));
        let ay = ((self.y0 + self.y1) / 2).clamp(other.y0, other.y1.max(other.y0));
        let by = ((other.y0 + other.y1) / 2).clamp(self.y0, self.y1.max(self.y0));
        ((bx, by), (ax, ay))
    }
}

type Segment = ((i32, i32), (i32, i32));

/// Draw bounding polygons, status badges, and an advisory legend onto a copy of the page image.
pub fn render_page_overlay(
    image: &RgbImage,
    items: &[AnnotationItem],
    font: &FontFace,
    options: &RenderOptions,
) -> RgbImage {
    let mut canvas = image.clone();
    let img_w = i32::try_from(canvas.width()).unwrap_or(i32::MAX);
    let img_h = i32::try_from(canvas.height()).unwrap_or(i32::MAX);
    if img_w <= 0 || img_h <= 0 {
        return canvas;
    }

    let badge_scale = if options.badge_scale.is_finite() {
        options.badge_scale.clamp(0.5, 5.0)
    } else {
        1.0
    };
    let font_size = options
        .font_size_px
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or_else(|| (img_h as f32 * 0.016).clamp(18.0, 28.0).round());
    let font_size = (font_size * badge_scale).clamp(10.0, 160.0);
    let scale = PxScale::from(font_size);
    let pad_x = (7.0 * badge_scale).round().max(2.0) as i32;
    let pad_y = (3.0 * badge_scale).round().max(1.0) as i32;
    let line_thickness = (2.0 * badge_scale).round().clamp(1.0, 10.0) as i32;

    let item_boxes: Vec<Option<Rect>> = items
        .iter()
        .map(|item| polygon_bbox(&item.polygon, img_w, img_h))
        .collect();

    let mut dim_obstacles: Vec<Option<Rect>> = item_boxes
        .iter()
        .map(|opt| opt.map(|b| b.padded(5)))
        .collect();
    let mut legend_obstacle: Option<Rect> = None;

    if options.draw_legend {
        let existing_flat: Vec<Rect> = dim_obstacles.iter().flatten().copied().collect();
        let legend_rect = draw_legend(
            &mut canvas,
            font,
            font_size,
            badge_scale,
            options.badge_outline_only,
            items,
            &existing_flat,
        );
        legend_obstacle = legend_rect.map(|r| r.padded(4));
    }

    // Pass 1: draw polygon outlines and plan all badge/leader placements against ALL dimension boxes.
    let mut badge_obstacles: Vec<Rect> = Vec::with_capacity(items.len());
    if let Some(leg) = legend_obstacle {
        badge_obstacles.push(leg);
    }
    let mut placed_leaders: Vec<Segment> = Vec::with_capacity(items.len() * 2);
    struct PlannedOverlay {
        label: String,
        color: Rgb<u8>,
        badge: Rect,
        leader: Vec<(i32, i32)>,
        draw_leader: bool,
    }
    let mut planned = Vec::with_capacity(items.len());

    // Ensure dim_obstacles slice stays aligned with `items` indices.
    let _ = &mut dim_obstacles;

    let badge_gap_pad = (3.0 * badge_scale.max(1.0)).round() as i32;
    let max_bw = (img_w - 4).max(8);
    let max_bh = (img_h - 4).max(8);
    let mut text_measure_cache: HashMap<String, (i32, i32)> = HashMap::new();
    for (idx, (item, maybe_bbox)) in items.iter().zip(item_boxes.iter()).enumerate() {
        let color = Rgb(gauge_rgb(item.gauge.as_deref()));
        draw_polygon_outline(&mut canvas, &item.polygon, color, line_thickness);

        let Some(bbox) = *maybe_bbox else {
            continue;
        };
        let label = badge_label(item);
        let (text_w, text_h) = *text_measure_cache
            .entry(label.clone())
            .or_insert_with(|| measure_text(font.as_font(), scale, &label));
        let bw = (text_w + pad_x * 2).min(max_bw);
        let bh = (text_h + pad_y * 2).min(max_bh);

        let badge = choose_badge_rect(
            bbox,
            bw,
            bh,
            img_w,
            img_h,
            idx,
            &dim_obstacles,
            &badge_obstacles,
            &placed_leaders,
        );
        let draw_leader = bbox.distance_sq_to(badge) > 1;
        let leader = if draw_leader {
            compute_leader_points(bbox, badge)
        } else {
            Vec::new()
        };
        for seg in leader.windows(2) {
            placed_leaders.push((seg[0], seg[1]));
        }
        badge_obstacles.push(badge.padded(badge_gap_pad));
        planned.push(PlannedOverlay {
            label,
            color,
            badge,
            leader,
            draw_leader,
        });
    }

    // Pass 2: draw all CAD leader lines + anchor dots underneath badges.
    for entry in &planned {
        if entry.draw_leader && entry.leader.len() >= 2 {
            for seg in entry.leader.windows(2) {
                draw_thick_line(
                    &mut canvas,
                    seg[0].0,
                    seg[0].1,
                    seg[1].0,
                    seg[1].1,
                    WHITE,
                    line_thickness + 1,
                );
            }
            for seg in entry.leader.windows(2) {
                draw_thick_line(
                    &mut canvas,
                    seg[0].0,
                    seg[0].1,
                    seg[1].0,
                    seg[1].1,
                    entry.color,
                    line_thickness,
                );
            }
            let anchor = entry.leader[0];
            draw_filled_circle(&mut canvas, anchor.0, anchor.1, line_thickness + 2, WHITE);
            draw_filled_circle(
                &mut canvas,
                anchor.0,
                anchor.1,
                line_thickness + 1,
                entry.color,
            );
        }
    }

    // Pass 3: draw all badges on top of leader lines so text is never obscured.
    let halo_pad = (1.0 * badge_scale.max(1.0)).round().clamp(1.0, 4.0) as i32;
    let outline_border_t = (2.0 * badge_scale).round().clamp(2.0, 8.0) as i32;
    for entry in &planned {
        if options.badge_outline_only {
            stroke_rect_thick(&mut canvas, entry.badge, entry.color, outline_border_t);
            draw_text(
                &mut canvas,
                font.as_font(),
                scale,
                &entry.label,
                entry.badge.x0 + pad_x,
                entry.badge.y0 + pad_y,
                entry.color,
            );
        } else {
            // White outer halo keeps badges legible when crossing dark CAD lines.
            fill_rect_alpha(&mut canvas, entry.badge.padded(halo_pad), WHITE, 0.92);
            fill_rect_alpha(&mut canvas, entry.badge, entry.color, 0.96);
            draw_text(
                &mut canvas,
                font.as_font(),
                scale,
                &entry.label,
                entry.badge.x0 + pad_x,
                entry.badge.y0 + pad_y,
                WHITE,
            );
        }
    }

    canvas
}

/// Render inspection numbering items onto a copy of `image`.
/// - `BoxedTransparent`: transparent background with black border (or red fill + yellow text on duplicates).
/// - `PlainNoBackground`: pure text with no background/border (or red fill + yellow text on duplicates).
pub fn render_numbering_overlay(
    image: &RgbImage,
    items: &[NumberingOverlayItem],
    font: &FontFace,
    options: &NumberingRenderOptions,
) -> RgbImage {
    let mut canvas = image.clone();
    let img_w = i32::try_from(canvas.width()).unwrap_or(i32::MAX);
    let img_h = i32::try_from(canvas.height()).unwrap_or(i32::MAX);
    if img_w <= 0 || img_h <= 0 {
        return canvas;
    }
    let font_px = if options.font_size_px.is_finite() {
        options.font_size_px.clamp(10.0, 240.0)
    } else {
        32.0
    };
    let scale = PxScale::from(font_px);
    let border_t = (font_px * 0.06).round().clamp(1.0, 4.0) as i32;
    let leader_rgb = Rgb([30, 30, 30]);
    let dup_bg = Rgb([220, 38, 38]);
    let dup_fg = Rgb([255, 235, 59]);

    for item in items {
        let text_rgb = Rgb(item.text_rgb.unwrap_or(options.text_rgb));
        let border_rgb = Rgb(item.border_rgb.unwrap_or(options.border_rgb));
        let label = item.number.map(|n| n.to_string());
        let (tw, th) = match label.as_deref() {
            Some(txt) => measure_text(font.as_font(), scale, txt),
            None => (0, 0),
        };
        match item.style {
            NumberingStyle::BoxedTransparent => {
                let pad_x = (font_px * 0.28).round().max(4.0) as i32;
                let pad_y = (font_px * 0.16).round().max(3.0) as i32;
                let min_w = (tw + pad_x * 2).max((font_px * 1.15).round() as i32);
                let min_h = (th + pad_y * 2).max((font_px * 1.05).round() as i32);
                let (mut bx0, mut by0, mut bx1, mut by1) =
                    if let Some((rx0, ry0, rx1, ry1)) = item.box_rect {
                        (
                            rx0.min(rx1).floor() as i32,
                            ry0.min(ry1).floor() as i32,
                            rx0.max(rx1).ceil() as i32,
                            ry0.max(ry1).ceil() as i32,
                        )
                    } else {
                        let cx = item.x.round() as i32;
                        let cy = item.y.round() as i32;
                        (
                            cx - min_w / 2,
                            cy - min_h / 2,
                            cx + min_w / 2,
                            cy + min_h / 2,
                        )
                    };
                if bx1 - bx0 < min_w {
                    let mid = (bx0 + bx1) / 2;
                    bx0 = mid - min_w / 2;
                    bx1 = bx0 + min_w;
                }
                if by1 - by0 < min_h {
                    let mid = (by0 + by1) / 2;
                    by0 = mid - min_h / 2;
                    by1 = by0 + min_h;
                }
                let bx0 = bx0.clamp(0, img_w - 1);
                let by0 = by0.clamp(0, img_h - 1);
                let bx1 = bx1.clamp(bx0 + 1, img_w);
                let by1 = by1.clamp(by0 + 1, img_h);
                let rect = Rect {
                    x0: bx0,
                    y0: by0,
                    x1: bx1,
                    y1: by1,
                };
                if let Some((ax, ay)) = item.anchor {
                    let aix = ax.round().clamp(0.0, (img_w - 1) as f32) as i32;
                    let aiy = ay.round().clamp(0.0, (img_h - 1) as f32) as i32;
                    if aix < rect.x0 || aix > rect.x1 || aiy < rect.y0 || aiy > rect.y1 {
                        let nx = aix.clamp(rect.x0, rect.x1);
                        let ny = aiy.clamp(rect.y0, rect.y1);
                        draw_thick_line(&mut canvas, aix, aiy, nx, ny, leader_rgb, 1);
                    }
                }
                if item.is_duplicate {
                    fill_rect_alpha(&mut canvas, rect, dup_bg, 0.96);
                }
                stroke_rect_thick(&mut canvas, rect, border_rgb, border_t);
                if let Some(txt) = label.as_deref() {
                    let tx = rect.x0 + (rect.width() - tw) / 2;
                    let ty = rect.y0 + (rect.height() - th) / 2;
                    let fg = if item.is_duplicate { dup_fg } else { text_rgb };
                    draw_text(&mut canvas, font.as_font(), scale, txt, tx, ty, fg);
                }
            }
            NumberingStyle::CircleTransparent => {
                let cx = item.x.round().clamp(0.0, (img_w - 1) as f32) as i32;
                let cy = item.y.round().clamp(0.0, (img_h - 1) as f32) as i32;
                let r = ((tw.max(th) as f32 * 0.5) + font_px * 0.30)
                    .max(font_px * 0.72)
                    .round() as i32;
                if let Some((ax, ay)) = item.anchor {
                    let dx = ax - cx as f32;
                    let dy = ay - cy as f32;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist > r as f32 + 1.0 {
                        let nx = (cx as f32 + dx / dist * r as f32).round() as i32;
                        let ny = (cy as f32 + dy / dist * r as f32).round() as i32;
                        let aix = ax.round().clamp(0.0, (img_w - 1) as f32) as i32;
                        let aiy = ay.round().clamp(0.0, (img_h - 1) as f32) as i32;
                        draw_thick_line(&mut canvas, aix, aiy, nx, ny, leader_rgb, 1);
                    }
                }
                if item.is_duplicate {
                    fill_circle_alpha(&mut canvas, cx, cy, r, dup_bg, 0.96);
                }
                stroke_circle_thick(&mut canvas, cx, cy, r, border_rgb, border_t);
                if let Some(txt) = label.as_deref() {
                    let tx = cx - tw / 2;
                    let ty = cy - th / 2;
                    let fg = if item.is_duplicate { dup_fg } else { text_rgb };
                    draw_text(&mut canvas, font.as_font(), scale, txt, tx, ty, fg);
                }
            }
            NumberingStyle::PlainNoBackground => {
                let Some(txt) = label.as_deref() else {
                    continue;
                };
                let cx = item.x.round() as i32;
                let cy = item.y.round() as i32;
                let tx = cx - tw / 2;
                let ty = cy - th / 2;
                if item.is_duplicate {
                    let pad = (font_px * 0.16).round().max(3.0) as i32;
                    let rect = Rect {
                        x0: (tx - pad).clamp(0, img_w - 1),
                        y0: (ty - pad).clamp(0, img_h - 1),
                        x1: (tx + tw + pad).clamp(1, img_w),
                        y1: (ty + th + pad).clamp(1, img_h),
                    };
                    fill_rect_alpha(&mut canvas, rect, dup_bg, 0.96);
                    draw_text(&mut canvas, font.as_font(), scale, txt, tx, ty, dup_fg);
                } else {
                    draw_text(&mut canvas, font.as_font(), scale, txt, tx, ty, text_rgb);
                }
            }
        }
    }

    canvas
}

fn fill_circle_alpha(
    canvas: &mut RgbImage,
    cx: i32,
    cy: i32,
    radius: i32,
    color: Rgb<u8>,
    alpha: f32,
) {
    let r = radius.max(1);
    let r2 = (r as f32) * (r as f32);
    for dy in -r..=r {
        for dx in -r..=r {
            if (dx * dx + dy * dy) as f32 <= r2 {
                blend_pixel(canvas, cx + dx, cy + dy, color, alpha);
            }
        }
    }
}

fn stroke_circle_thick(
    canvas: &mut RgbImage,
    cx: i32,
    cy: i32,
    radius: i32,
    color: Rgb<u8>,
    thickness: i32,
) {
    let r = radius.max(2) as f32;
    let half_t = (thickness.max(1) as f32) * 0.5;
    let inner = (r - half_t).max(0.0);
    let outer = r + half_t;
    let bound = outer.ceil() as i32;
    for dy in -bound..=bound {
        for dx in -bound..=bound {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d >= inner && d <= outer {
                blend_pixel(canvas, cx + dx, cy + dy, color, 1.0);
            }
        }
    }
}

fn stroke_rect_thick(canvas: &mut RgbImage, rect: Rect, color: Rgb<u8>, thickness: i32) {
    if rect.width() <= 0 || rect.height() <= 0 {
        return;
    }
    let t = thickness.max(1);
    let x1 = rect.x1 - 1;
    let y1 = rect.y1 - 1;
    draw_thick_line(canvas, rect.x0, rect.y0, x1, rect.y0, color, t);
    draw_thick_line(canvas, x1, rect.y0, x1, y1, color, t);
    draw_thick_line(canvas, x1, y1, rect.x0, y1, color, t);
    draw_thick_line(canvas, rect.x0, y1, rect.x0, rect.y0, color, t);
}

fn badge_label(item: &AnnotationItem) -> String {
    match (item.gauge.as_deref(), item.status) {
        (Some(gauge), InspectionStatus::Auto) => gauge.to_owned(),
        (Some(gauge), InspectionStatus::NeedsReview) => format!("{gauge} (검토)"),
        (Some(gauge), InspectionStatus::Confirmed) => format!("{gauge} (확정)"),
        (None, InspectionStatus::Confirmed) => "(확정)".to_owned(),
        (None, InspectionStatus::Auto | InspectionStatus::NeedsReview) => "(검토)".to_owned(),
    }
}

fn polygon_bbox(polygon: &[Point], img_w: i32, img_h: i32) -> Option<Rect> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut has_point = false;

    for pt in polygon {
        if pt.x.is_finite() && pt.y.is_finite() {
            has_point = true;
            min_x = min_x.min(pt.x);
            min_y = min_y.min(pt.y);
            max_x = max_x.max(pt.x);
            max_y = max_y.max(pt.y);
        }
    }
    if !has_point {
        return None;
    }
    let x0 = (min_x.floor() as i32).clamp(0, img_w - 1);
    let y0 = (min_y.floor() as i32).clamp(0, img_h - 1);
    let x1 = (max_x.ceil() as i32).clamp(x0 + 1, img_w);
    let y1 = (max_y.ceil() as i32).clamp(y0 + 1, img_h);
    Some(Rect { x0, y0, x1, y1 })
}

fn draw_polygon_outline(canvas: &mut RgbImage, polygon: &[Point], color: Rgb<u8>, thickness: i32) {
    let t = thickness.max(1);
    let pts: Vec<(i32, i32)> = polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| (pt.x.round() as i32, pt.y.round() as i32))
        .collect();
    if pts.len() < 2 {
        return;
    }
    for pair in pts.windows(2) {
        draw_thick_line(canvas, pair[0].0, pair[0].1, pair[1].0, pair[1].1, color, t);
    }
    if pts.len() >= 3
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
    {
        draw_thick_line(canvas, last.0, last.1, first.0, first.1, color, t);
    }
}

#[allow(clippy::too_many_arguments)]
fn choose_badge_rect(
    bbox: Rect,
    bw: i32,
    bh: i32,
    img_w: i32,
    img_h: i32,
    own_idx: usize,
    dim_obstacles: &[Option<Rect>],
    badge_obstacles: &[Rect],
    existing_leaders: &[Segment],
) -> Rect {
    let max_x = (img_w - bw - 4).max(4);
    let max_y = (img_h - bh - 4).max(4);
    let clamp_rect = |x: i32, y: i32| Rect::from_xywh(x.clamp(4, max_x), y.clamp(4, max_y), bw, bh);

    let base_gap = (bh / 2).max(16);
    let step_y = bh + 10;
    let step_x = (bw / 2).max(20);
    let center_x = (bbox.x0 + bbox.x1 - bw) / 2;
    let center_y = (bbox.y0 + bbox.y1 - bh) / 2;

    let mut best = clamp_rect(bbox.x1 + base_gap, bbox.y0 - base_gap - bh);
    let mut best_score = (i64::MAX, i64::MAX, i64::MAX);

    for ring in 0..=6 {
        let gap_y = base_gap + ring * step_y;
        let gap_x = base_gap + ring * step_x;
        let candidates = [
            // Diagonals first (classic CAD callout positions): NE, NW, SE, SW
            clamp_rect(bbox.x1 + gap_x / 2, bbox.y0 - gap_y - bh),
            clamp_rect(bbox.x0 - bw - gap_x / 2, bbox.y0 - gap_y - bh),
            clamp_rect(bbox.x1 + gap_x / 2, bbox.y1 + gap_y),
            clamp_rect(bbox.x0 - bw - gap_x / 2, bbox.y1 + gap_y),
            // Cardinal above, below, right, left
            clamp_rect(center_x, bbox.y0 - gap_y - bh),
            clamp_rect(center_x, bbox.y1 + gap_y),
            clamp_rect(bbox.x1 + gap_x, center_y),
            clamp_rect(bbox.x0 - bw - gap_x, center_y),
            // Shifted above/below for crowded horizontal clusters
            clamp_rect(bbox.x0 + step_x, bbox.y0 - gap_y - bh),
            clamp_rect(bbox.x0 - step_x, bbox.y0 - gap_y - bh),
            clamp_rect(bbox.x0 + step_x, bbox.y1 + gap_y),
            clamp_rect(bbox.x0 - step_x, bbox.y1 + gap_y),
        ];

        for cand in candidates {
            let dim_overlap: i64 = dim_obstacles
                .iter()
                .flatten()
                .map(|occ| cand.overlap_area(*occ))
                .sum();
            let badge_overlap: i64 = badge_obstacles
                .iter()
                .map(|occ| cand.overlap_area(*occ))
                .sum();
            let overlap_penalty = dim_overlap * 10 + badge_overlap * 8;
            if overlap_penalty > best_score.0 {
                continue;
            }

            let (leader_arr, leader_len) = compute_leader_points_stack(bbox, cand);
            let leader = &leader_arr[..leader_len];
            let mut crossings = 0i64;
            let mut hits_other_dim = 0i64;
            let mut prune_seg = false;
            for seg in leader.windows(2) {
                for &other in existing_leaders {
                    if segments_intersect(seg[0], seg[1], other.0, other.1) {
                        crossings += 1;
                    }
                }
                if overlap_penalty == best_score.0 && crossings * 4 + hits_other_dim > best_score.1
                {
                    prune_seg = true;
                    break;
                }
                for (oi, maybe_dim) in dim_obstacles.iter().enumerate() {
                    if oi == own_idx {
                        continue;
                    }
                    if let Some(other_dim) = maybe_dim
                        && segment_hits_rect(seg[0], seg[1], *other_dim)
                    {
                        hits_other_dim += 1;
                        if overlap_penalty == best_score.0
                            && crossings * 4 + hits_other_dim > best_score.1
                        {
                            prune_seg = true;
                            break;
                        }
                    }
                }
                if prune_seg {
                    break;
                }
            }
            if prune_seg {
                continue;
            }

            let dist = cand.distance_sq_to(bbox);
            let score = (overlap_penalty, crossings * 4 + hits_other_dim, dist);
            if score < best_score {
                best_score = score;
                best = cand;
                if ring == 0 && overlap_penalty == 0 && crossings == 0 && hits_other_dim == 0 {
                    return best;
                }
            }
        }
    }
    best
}

fn compute_leader_points_stack(bbox: Rect, badge: Rect) -> ([(i32, i32); 3], usize) {
    let badge_cx = (badge.x0 + badge.x1) / 2;
    let badge_cy = (badge.y0 + badge.y1) / 2;
    let bbox_cx = (bbox.x0 + bbox.x1) / 2;
    let anchor = (
        badge_cx.clamp(bbox.x0, bbox.x1.max(bbox.x0)),
        badge_cy.clamp(bbox.y0, bbox.y1.max(bbox.y0)),
    );

    if badge.x0 - bbox.x1 >= 8 && badge_cx > bbox_cx {
        let gap = badge.x0 - anchor.0;
        let shoulder = gap.clamp(0, 10);
        let attach = (badge.x0, badge_cy);
        let elbow = (badge.x0 - shoulder, badge_cy);
        if elbow == attach {
            ([anchor, attach, (0, 0)], 2)
        } else {
            ([anchor, elbow, attach], 3)
        }
    } else if bbox.x0 - badge.x1 >= 8 && badge_cx < bbox_cx {
        let gap = anchor.0 - badge.x1;
        let shoulder = gap.clamp(0, 10);
        let attach = (badge.x1, badge_cy);
        let elbow = (badge.x1 + shoulder, badge_cy);
        if elbow == attach {
            ([anchor, attach, (0, 0)], 2)
        } else {
            ([anchor, elbow, attach], 3)
        }
    } else {
        let (p0, p1) = bbox.nearest_points(badge);
        ([p0, p1, (0, 0)], 2)
    }
}

fn compute_leader_points(bbox: Rect, badge: Rect) -> Vec<(i32, i32)> {
    let (pts, len) = compute_leader_points_stack(bbox, badge);
    pts[..len].to_vec()
}

fn segments_intersect(a0: (i32, i32), a1: (i32, i32), b0: (i32, i32), b1: (i32, i32)) -> bool {
    if a0.0.max(a1.0) < b0.0.min(b1.0)
        || b0.0.max(b1.0) < a0.0.min(a1.0)
        || a0.1.max(a1.1) < b0.1.min(b1.1)
        || b0.1.max(b1.1) < a0.1.min(a1.1)
    {
        return false;
    }
    let orient = |p: (i32, i32), q: (i32, i32), r: (i32, i32)| -> i64 {
        i64::from(q.0 - p.0) * i64::from(r.1 - p.1) - i64::from(q.1 - p.1) * i64::from(r.0 - p.0)
    };
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);
    (o1.signum() * o2.signum() <= 0) && (o3.signum() * o4.signum() <= 0)
}

fn segment_hits_rect(p0: (i32, i32), p1: (i32, i32), r: Rect) -> bool {
    if p0.0.max(p1.0) < r.x0
        || p0.0.min(p1.0) > r.x1
        || p0.1.max(p1.1) < r.y0
        || p0.1.min(p1.1) > r.y1
    {
        return false;
    }
    let inside = |p: (i32, i32)| p.0 >= r.x0 && p.0 <= r.x1 && p.1 >= r.y0 && p.1 <= r.y1;
    if inside(p0) || inside(p1) {
        return true;
    }
    let tl = (r.x0, r.y0);
    let tr = (r.x1, r.y0);
    let br = (r.x1, r.y1);
    let bl = (r.x0, r.y1);
    segments_intersect(p0, p1, tl, tr)
        || segments_intersect(p0, p1, tr, br)
        || segments_intersect(p0, p1, br, bl)
        || segments_intersect(p0, p1, bl, tl)
}

fn draw_filled_circle(canvas: &mut RgbImage, cx: i32, cy: i32, radius: i32, color: Rgb<u8>) {
    let r2 = radius * radius;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= r2 {
                blend_pixel(canvas, cx + dx, cy + dy, color, 1.0);
            }
        }
    }
}

fn draw_legend(
    canvas: &mut RgbImage,
    font: &FontFace,
    badge_font_size: f32,
    badge_scale: f32,
    outline_only: bool,
    items: &[AnnotationItem],
    occupied: &[Rect],
) -> Option<Rect> {
    let img_w = i32::try_from(canvas.width()).unwrap_or(i32::MAX);
    let img_h = i32::try_from(canvas.height()).unwrap_or(i32::MAX);
    let scale_up = badge_scale.max(1.0);
    let max_legend = (20.0 * scale_up).min(72.0);
    let legend_size = (badge_font_size * 0.82).clamp(13.0, max_legend).round();
    let scale = PxScale::from(legend_size);
    let font_ref = font.as_font();

    let mut entries: Vec<(Rgb<u8>, String)> = Vec::new();
    for canonical in CANONICAL_GAUGE_ORDER {
        if items
            .iter()
            .any(|it| it.gauge.as_deref() == Some(canonical))
        {
            entries.push((Rgb(gauge_rgb(Some(canonical))), canonical.to_owned()));
        }
    }
    for item in items {
        if let Some(g) = item.gauge.as_deref()
            && !CANONICAL_GAUGE_ORDER.contains(&g)
            && !entries.iter().any(|(_, name)| name == g)
        {
            entries.push((Rgb(gauge_rgb(Some(g))), g.to_owned()));
        }
    }
    if items.iter().any(|it| it.gauge.is_none()) {
        entries.push((Rgb(gauge_rgb(None)), "미할당".to_owned()));
    }
    if entries.is_empty() {
        for canonical in CANONICAL_GAUGE_ORDER {
            entries.push((Rgb(gauge_rgb(Some(canonical))), canonical.to_owned()));
        }
    }
    let suffix = "| 자동 판정은 참고용";
    let swatch = (legend_size * 0.68).round().clamp(10.0, 44.0) as i32;
    let swatch_gap = (5.0 * scale_up).round() as i32;
    let pad_x = (10.0 * scale_up).round() as i32;
    let pad_y = (6.0 * scale_up).round() as i32;
    let gap = (10.0 * scale_up).round() as i32;

    let mut content_w = 0;
    let mut max_h = swatch;
    for (_, text) in &entries {
        let (tw, th) = measure_text(font_ref, scale, text);
        content_w += swatch + swatch_gap + tw + gap;
        max_h = max_h.max(th);
    }
    let (sw, sh) = measure_text(font_ref, scale, suffix);
    content_w += sw;
    max_h = max_h.max(sh);

    let box_w = content_w + pad_x * 2;
    let box_h = max_h + pad_y * 2;
    if box_w + 16 > img_w || box_h + 16 > img_h {
        return None;
    }

    let margin = 10;
    let corners = [
        Rect::from_xywh(margin, img_h - margin - box_h, box_w, box_h),
        Rect::from_xywh(margin, margin, box_w, box_h),
        Rect::from_xywh(img_w - margin - box_w, img_h - margin - box_h, box_w, box_h),
        Rect::from_xywh(img_w - margin - box_w, margin, box_w, box_h),
    ];

    let mut chosen = corners[0];
    let mut min_overlap = i64::MAX;
    for corner in corners {
        let overlap: i64 = occupied.iter().map(|occ| corner.overlap_area(*occ)).sum();
        if overlap < min_overlap {
            min_overlap = overlap;
            chosen = corner;
            if overlap == 0 {
                break;
            }
        }
    }

    fill_rect_alpha(canvas, chosen, WHITE, 0.92);
    stroke_rect_thick(
        canvas,
        chosen,
        LEGEND_BORDER_COLOR,
        scale_up.round().clamp(1.0, 4.0) as i32,
    );

    let mut cursor_x = chosen.x0 + pad_x;
    let text_y = chosen.y0 + pad_y;
    let swatch_y = chosen.y0 + (box_h - swatch) / 2;
    let swatch_border_t = (scale_up * 2.0).round().clamp(2.0, 4.0) as i32;

    for (color, text) in &entries {
        let swatch_rect = Rect::from_xywh(cursor_x, swatch_y, swatch, swatch);
        if outline_only {
            stroke_rect_thick(canvas, swatch_rect, *color, swatch_border_t);
        } else {
            fill_rect_alpha(canvas, swatch_rect, *color, 1.0);
        }
        cursor_x += swatch + swatch_gap;
        draw_text(
            canvas,
            font_ref,
            scale,
            text,
            cursor_x,
            text_y,
            LEGEND_TEXT_COLOR,
        );
        let (tw, _) = measure_text(font_ref, scale, text);
        cursor_x += tw + gap;
    }
    draw_text(
        canvas,
        font_ref,
        scale,
        suffix,
        cursor_x,
        text_y,
        LEGEND_TEXT_COLOR,
    );

    Some(chosen)
}

fn measure_text(font: &ab_glyph::FontVec, scale: PxScale, text: &str) -> (i32, i32) {
    let scaled = font.as_scaled(scale);
    let mut width = 0.0_f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(prev_id) = prev {
            width += scaled.kern(prev_id, id);
        }
        width += scaled.h_advance(id);
        prev = Some(id);
    }
    let height = scaled.height().ceil().max(1.0);
    (width.ceil().max(1.0) as i32, height as i32)
}

fn draw_text(
    canvas: &mut RgbImage,
    font: &ab_glyph::FontVec,
    scale: PxScale,
    text: &str,
    x: i32,
    y: i32,
    color: Rgb<u8>,
) {
    let scaled = font.as_scaled(scale);
    let mut cursor_x = x as f32;
    let baseline_y = y as f32 + scaled.ascent();
    let mut prev = None;

    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        if let Some(prev_id) = prev {
            cursor_x += scaled.kern(prev_id, id);
        }
        let glyph = id.with_scale_and_position(scale, point(cursor_x, baseline_y));
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let bx = bounds.min.x.floor() as i32;
            let by = bounds.min.y.floor() as i32;
            outlined.draw(|dx, dy, coverage| {
                if coverage > 0.0 {
                    blend_pixel(
                        canvas,
                        bx + dx as i32,
                        by + dy as i32,
                        color,
                        coverage.clamp(0.0, 1.0),
                    );
                }
            });
        }
        cursor_x += scaled.h_advance(id);
        prev = Some(id);
    }
}

fn fill_rect_alpha(canvas: &mut RgbImage, rect: Rect, color: Rgb<u8>, alpha: f32) {
    let w = i32::try_from(canvas.width()).unwrap_or(i32::MAX);
    let h = i32::try_from(canvas.height()).unwrap_or(i32::MAX);
    let x0 = rect.x0.clamp(0, w) as usize;
    let x1 = rect.x1.clamp(0, w) as usize;
    let y0 = rect.y0.clamp(0, h) as usize;
    let y1 = rect.y1.clamp(0, h) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let row_stride = canvas.width() as usize * 3;
    let raw = canvas.as_mut();
    let [cr, cg, cb] = color.0;
    if alpha >= 0.999 {
        for y in y0..y1 {
            let row = &mut raw[y * row_stride + x0 * 3..y * row_stride + x1 * 3];
            for px in row.as_chunks_mut::<3>().0 {
                px[0] = cr;
                px[1] = cg;
                px[2] = cb;
            }
        }
        return;
    }
    let inv = 1.0 - alpha;
    let r_a = f32::from(cr) * alpha;
    let g_a = f32::from(cg) * alpha;
    let b_a = f32::from(cb) * alpha;
    for y in y0..y1 {
        let row = &mut raw[y * row_stride + x0 * 3..y * row_stride + x1 * 3];
        for px in row.as_chunks_mut::<3>().0 {
            px[0] = (f32::from(px[0]) * inv + r_a).round().clamp(0.0, 255.0) as u8;
            px[1] = (f32::from(px[1]) * inv + g_a).round().clamp(0.0, 255.0) as u8;
            px[2] = (f32::from(px[2]) * inv + b_a).round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn draw_thick_line(
    canvas: &mut RgbImage,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    color: Rgb<u8>,
    thickness: i32,
) {
    let span = (thickness - 1).max(0);
    if x0 == x1 || y0 == y1 {
        let rx0 = x0.min(x1);
        let ry0 = y0.min(y1);
        let rx1 = x0.max(x1).saturating_add(span).saturating_add(1);
        let ry1 = y0.max(y1).saturating_add(span).saturating_add(1);
        fill_rect_alpha(
            canvas,
            Rect {
                x0: rx0,
                y0: ry0,
                x1: rx1,
                y1: ry1,
            },
            color,
            1.0,
        );
        return;
    }

    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;

    loop {
        for oy in 0..=span {
            for ox in 0..=span {
                blend_pixel(canvas, x0 + ox, y0 + oy, color, 1.0);
            }
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn blend_pixel(canvas: &mut RgbImage, x: i32, y: i32, color: Rgb<u8>, alpha: f32) {
    if x < 0 || y < 0 {
        return;
    }
    let (Ok(ux), Ok(uy)) = (u32::try_from(x), u32::try_from(y)) else {
        return;
    };
    if ux >= canvas.width() || uy >= canvas.height() {
        return;
    }
    if alpha >= 0.999 {
        canvas.put_pixel(ux, uy, color);
        return;
    }
    let inv = 1.0 - alpha;
    let dst = canvas.get_pixel(ux, uy).0;
    let blended = [
        (f32::from(dst[0]) * inv + f32::from(color.0[0]) * alpha)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f32::from(dst[1]) * inv + f32::from(color.0[1]) * alpha)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f32::from(dst[2]) * inv + f32::from(color.0[2]) * alpha)
            .round()
            .clamp(0.0, 255.0) as u8,
    ];
    canvas.put_pixel(ux, uy, Rgb(blended));
}
