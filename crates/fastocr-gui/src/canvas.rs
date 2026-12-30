//! Pure drawing canvas helpers: thumbnail/loupe crops, spotlight dimming, and collision-free overlays.
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2,
};
use fastocr_render::{AnnotationItem, InspectionStatus, Point};
use image::RgbImage;

use crate::{session::finite_bbox, theme::Palette};

/// Metadata describing how an image-space bounding box maps onto a loupe preview image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoupeCropMeta {
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub scale: f32,
}

/// Cropped RGB preview centered on a selected dimension for crisp close-up inspection.
pub struct LoupeCrop {
    pub image: ColorImage,
    pub meta: LoupeCropMeta,
}

/// Compute a range-scaled, image-clamped crop rectangle `(x0, y0, w, h)` around `bbox`.
pub fn compute_loupe_crop_rect_with_range(
    img_w: u32,
    img_h: u32,
    bbox: (f32, f32, f32, f32),
    range_scale: f32,
) -> (u32, u32, u32, u32) {
    let w_total = img_w.max(1);
    let h_total = img_h.max(1);
    let (min_x, min_y, max_x, max_y) = bbox;
    let bw = (max_x - min_x).max(4.0);
    let bh = (max_y - min_y).max(4.0);
    let scale = if range_scale.is_finite() {
        range_scale.clamp(0.45, 3.5)
    } else {
        1.0
    };
    let pad = (bw.max(bh) * 0.45).max(44.0) * scale;

    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let want_w = (bw + pad * 2.0).max(220.0 * scale).min(w_total as f32);
    let want_h = (bh + pad * 1.6).max(84.0 * scale).min(h_total as f32);

    let max_x0 = (w_total as f32 - want_w).max(0.0);
    let max_y0 = (h_total as f32 - want_h).max(0.0);
    let x0 = (cx - want_w * 0.5).clamp(0.0, max_x0).floor() as u32;
    let y0 = (cy - want_h * 0.5).clamp(0.0, max_y0).floor() as u32;
    let cw = (want_w.ceil() as u32)
        .max(1)
        .min(w_total.saturating_sub(x0).max(1));
    let ch = (want_h.ceil() as u32)
        .max(1)
        .min(h_total.saturating_sub(y0).max(1));
    (x0, y0, cw, ch)
}

/// Compute a generous, image-clamped crop rectangle `(x0, y0, w, h)` around `bbox`.
#[cfg(test)]
pub fn compute_loupe_crop_rect(
    img_w: u32,
    img_h: u32,
    bbox: (f32, f32, f32, f32),
) -> (u32, u32, u32, u32) {
    compute_loupe_crop_rect_with_range(img_w, img_h, bbox, 1.0)
}

/// Extract a range-scaled cropped region centered on `bbox`, scaling down proportionally only if it exceeds `(max_w, max_h)`.
pub fn build_loupe_crop_with_range(
    image: &RgbImage,
    bbox: (f32, f32, f32, f32),
    max_w: u32,
    max_h: u32,
    range_scale: f32,
) -> LoupeCrop {
    let img_w = image.width().max(1);
    let img_h = image.height().max(1);
    let (crop_x, crop_y, crop_w, crop_h) =
        compute_loupe_crop_rect_with_range(img_w, img_h, bbox, range_scale);

    let scale_w = max_w.max(1) as f32 / crop_w.max(1) as f32;
    let scale_h = max_h.max(1) as f32 / crop_h.max(1) as f32;
    let scale = scale_w.min(scale_h).min(1.0);
    let out_w = ((crop_w as f32 * scale).round() as u32).clamp(1, max_w.max(1));
    let out_h = ((crop_h as f32 * scale).round() as u32).clamp(1, max_h.max(1));

    LoupeCrop {
        image: resample_rgb_to_color_image(image, crop_x, crop_y, crop_w, crop_h, out_w, out_h),
        meta: LoupeCropMeta {
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            out_w,
            out_h,
            scale: out_w as f32 / crop_w.max(1) as f32,
        },
    }
}

/// Extract a cropped region centered on `bbox`, scaling down proportionally only if it exceeds `(max_w, max_h)`.
#[cfg(test)]
pub fn build_loupe_crop(
    image: &RgbImage,
    bbox: (f32, f32, f32, f32),
    max_w: u32,
    max_h: u32,
) -> LoupeCrop {
    build_loupe_crop_with_range(image, bbox, max_w, max_h, 1.0)
}

/// Maximum OpenGL texture edge used when uploading huge CAD scans to the viewport.
pub const MAX_DISPLAY_TEXTURE_SIDE: u32 = 8192;

fn resample_rgb_to_color_image(
    image: &RgbImage,
    src_x0: u32,
    src_y0: u32,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
) -> ColorImage {
    let img_w = image.width().max(1);
    let img_h = image.height().max(1);
    let ow = out_w.max(1) as usize;
    let oh = out_h.max(1) as usize;
    let raw = image.as_raw();
    let row_stride = img_w as usize * 3;
    let sw = u64::from(src_w.max(1));
    let sh = u64::from(src_h.max(1));

    let mut sx_offsets = Vec::with_capacity(ow);
    for ox in 0..out_w {
        let sx = (src_x0 + ((u64::from(ox) * sw) / u64::from(out_w.max(1))) as u32).min(img_w - 1)
            as usize;
        sx_offsets.push(sx * 3);
    }

    let mut pixels = Vec::with_capacity(ow * oh);
    for oy in 0..out_h {
        let sy = (src_y0 + ((u64::from(oy) * sh) / u64::from(out_h.max(1))) as u32).min(img_h - 1)
            as usize;
        let row = &raw[sy * row_stride..(sy + 1) * row_stride];
        for &off in &sx_offsets {
            pixels.push(Color32::from_rgb(row[off], row[off + 1], row[off + 2]));
        }
    }
    ColorImage::new([ow, oh], pixels)
}

/// Build a viewport `ColorImage`, capping extreme sides to `max_side` without altering normal pages.
pub fn make_display_texture_image(image: &RgbImage, max_side: u32) -> ColorImage {
    let w = image.width().max(1);
    let h = image.height().max(1);
    let limit = max_side.max(1);
    if w <= limit && h <= limit {
        return ColorImage::from_rgb([w as usize, h as usize], image.as_raw());
    }

    let scale = (limit as f64 / f64::from(w)).min(limit as f64 / f64::from(h));
    let target_w = ((f64::from(w) * scale).round() as u32).clamp(1, limit);
    let target_h = ((f64::from(h) * scale).round() as u32).clamp(1, limit);
    resample_rgb_to_color_image(image, 0, 0, w, h, target_w, target_h)
}

/// Downscale a page image into a compact RGB thumbnail texture payload.
pub fn make_thumbnail(image: &RgbImage, max_width: u32) -> ColorImage {
    let w = image.width().max(1);
    let h = image.height().max(1);
    let target_w = max_width.min(w).max(1);
    let target_h = ((u64::from(h) * u64::from(target_w)) / u64::from(w)).max(1) as u32;
    resample_rgb_to_color_image(image, 0, 0, w, h, target_w, target_h)
}

/// Paint four non-overlapping translucent rectangles around `focus_rect` inside `img_rect`.
pub fn paint_spotlight_dim(
    painter: &egui::Painter,
    img_rect: Rect,
    focus_rect: Rect,
    dim_color: Color32,
) {
    let hole = focus_rect.expand(18.0).intersect(img_rect);
    if !hole.is_positive() {
        return;
    }
    // Top band
    if hole.min.y > img_rect.min.y {
        painter.rect_filled(
            Rect::from_min_max(img_rect.min, Pos2::new(img_rect.max.x, hole.min.y)),
            CornerRadius::ZERO,
            dim_color,
        );
    }
    // Bottom band
    if hole.max.y < img_rect.max.y {
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(img_rect.min.x, hole.max.y), img_rect.max),
            CornerRadius::ZERO,
            dim_color,
        );
    }
    // Left band
    if hole.min.x > img_rect.min.x {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(img_rect.min.x, hole.min.y),
                Pos2::new(hole.min.x, hole.max.y),
            ),
            CornerRadius::ZERO,
            dim_color,
        );
    }
    // Right band
    if hole.max.x < img_rect.max.x {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(hole.max.x, hole.min.y),
                Pos2::new(img_rect.max.x, hole.max.y),
            ),
            CornerRadius::ZERO,
            dim_color,
        );
    }
}

/// Placement result for one dimension's badge and CAD callout leader polyline.
#[derive(Debug, Clone)]
pub struct PlacedBadge {
    pub badge_rect: Rect,
    pub leader_pts: Vec<Pos2>,
}

/// Pick an obstacle-aware CAD callout pill position around `screen_box` avoiding ALL dimension
/// bounding boxes, previously placed badges, and minimizing leader-line crossings.
pub fn compute_badge_layout(
    screen_box: Rect,
    badge_size: Vec2,
    bounds_rect: Rect,
    own_idx: usize,
    dim_obstacles: &[Option<Rect>],
    placed_badges: &[Rect],
    existing_leaders: &[(Pos2, Pos2)],
) -> PlacedBadge {
    let min_x = bounds_rect.min.x + 4.0;
    let max_x = (bounds_rect.max.x - badge_size.x - 4.0).max(min_x);
    let min_y = bounds_rect.min.y + 4.0;
    let max_y = (bounds_rect.max.y - badge_size.y - 4.0).max(min_y);
    let clamp_rect = |x: f32, y: f32| {
        Rect::from_min_size(
            Pos2::new(x.clamp(min_x, max_x), y.clamp(min_y, max_y)),
            badge_size,
        )
    };

    let base_gap = 18.0_f32;
    let step_y = badge_size.y + 8.0;
    let step_x = badge_size.x * 0.45 + 12.0;
    let center_x = screen_box.center().x - badge_size.x * 0.5;
    let center_y = screen_box.center().y - badge_size.y * 0.5;

    let mut best_rect = clamp_rect(
        screen_box.max.x + base_gap,
        screen_box.min.y - base_gap - badge_size.y,
    );
    let mut best_score = (i64::MAX, i64::MAX, i64::MAX);

    'outer: for ring in 0..=8 {
        let gap_y = base_gap + (ring as f32) * step_y;
        let gap_x = base_gap + (ring as f32) * step_x;
        let candidates = [
            // Diagonals first (CAD callout style): NE, NW, SE, SW
            clamp_rect(
                screen_box.max.x + gap_x * 0.55,
                screen_box.min.y - gap_y - badge_size.y,
            ),
            clamp_rect(
                screen_box.min.x - badge_size.x - gap_x * 0.55,
                screen_box.min.y - gap_y - badge_size.y,
            ),
            clamp_rect(screen_box.max.x + gap_x * 0.55, screen_box.max.y + gap_y),
            clamp_rect(
                screen_box.min.x - badge_size.x - gap_x * 0.55,
                screen_box.max.y + gap_y,
            ),
            // Cardinal N, S, E, W
            clamp_rect(center_x, screen_box.min.y - gap_y - badge_size.y),
            clamp_rect(center_x, screen_box.max.y + gap_y),
            clamp_rect(screen_box.max.x + gap_x, center_y),
            clamp_rect(screen_box.min.x - badge_size.x - gap_x, center_y),
            // Horizontal shifts above/below for crowded columns
            clamp_rect(
                screen_box.min.x + step_x,
                screen_box.min.y - gap_y - badge_size.y,
            ),
            clamp_rect(
                screen_box.min.x - step_x,
                screen_box.min.y - gap_y - badge_size.y,
            ),
            clamp_rect(screen_box.min.x + step_x, screen_box.max.y + gap_y),
            clamp_rect(screen_box.min.x - step_x, screen_box.max.y + gap_y),
        ];

        for cand in candidates {
            let dim_overlap: f32 = dim_obstacles
                .iter()
                .flatten()
                .map(|occ| rect_intersection_area(cand, *occ))
                .sum();
            let badge_overlap: f32 = placed_badges
                .iter()
                .map(|occ| rect_intersection_area(cand.expand(2.0), *occ))
                .sum();
            let overlap_penalty = (dim_overlap * 10.0 + badge_overlap * 8.0).round() as i64;
            if overlap_penalty > best_score.0 {
                continue;
            }

            let (leader_arr, leader_len) = compute_leader_points_stack(screen_box, cand);
            let leader = &leader_arr[..leader_len];
            let mut crossings = 0i64;
            let mut hits_other_dim = 0i64;
            let mut prune_seg = false;
            for seg in leader.windows(2) {
                for &(o0, o1) in existing_leaders {
                    if pos_segments_intersect(seg[0], seg[1], o0, o1) {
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
                        && pos_segment_hits_rect(seg[0], seg[1], *other_dim)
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

            let dist = rect_distance_sq(screen_box, cand).round() as i64;
            let score = (overlap_penalty, crossings * 4 + hits_other_dim, dist);
            if score < best_score {
                best_score = score;
                best_rect = cand;
                if ring == 0 && overlap_penalty == 0 && crossings == 0 && hits_other_dim == 0 {
                    break 'outer;
                }
            }
        }
    }

    let leader_pts = compute_leader_polyline(screen_box, best_rect);
    PlacedBadge {
        badge_rect: best_rect,
        leader_pts,
    }
}

fn compute_leader_points_stack(screen_box: Rect, badge_rect: Rect) -> ([Pos2; 3], usize) {
    let badge_c = badge_rect.center();
    let bbox_c = screen_box.center();
    let anchor = nearest_point_on_rect(badge_c, screen_box);

    if badge_rect.min.x - screen_box.max.x >= 8.0 && badge_c.x > bbox_c.x {
        let gap = (badge_rect.min.x - anchor.x).max(0.0);
        let shoulder = gap.min(10.0);
        let attach = Pos2::new(badge_rect.min.x, badge_c.y);
        if shoulder >= 2.0 {
            (
                [
                    anchor,
                    Pos2::new(badge_rect.min.x - shoulder, badge_c.y),
                    attach,
                ],
                3,
            )
        } else {
            ([anchor, attach, Pos2::ZERO], 2)
        }
    } else if screen_box.min.x - badge_rect.max.x >= 8.0 && badge_c.x < bbox_c.x {
        let gap = (anchor.x - badge_rect.max.x).max(0.0);
        let shoulder = gap.min(10.0);
        let attach = Pos2::new(badge_rect.max.x, badge_c.y);
        if shoulder >= 2.0 {
            (
                [
                    anchor,
                    Pos2::new(badge_rect.max.x + shoulder, badge_c.y),
                    attach,
                ],
                3,
            )
        } else {
            ([anchor, attach, Pos2::ZERO], 2)
        }
    } else {
        let attach = nearest_point_on_rect(anchor, badge_rect);
        ([anchor, attach, Pos2::ZERO], 2)
    }
}

/// Build a crisp CAD callout leader polyline from the dimension box edge to the badge edge.
pub fn compute_leader_polyline(screen_box: Rect, badge_rect: Rect) -> Vec<Pos2> {
    let (pts, len) = compute_leader_points_stack(screen_box, badge_rect);
    pts[..len].to_vec()
}

fn rect_intersection_area(a: Rect, b: Rect) -> f32 {
    let ox = (a.max.x.min(b.max.x) - a.min.x.max(b.min.x)).max(0.0);
    let oy = (a.max.y.min(b.max.y) - a.min.y.max(b.min.y)).max(0.0);
    ox * oy
}

fn rect_distance_sq(a: Rect, b: Rect) -> f32 {
    let dx = (a.min.x - b.max.x).max(b.min.x - a.max.x).max(0.0);
    let dy = (a.min.y - b.max.y).max(b.min.y - a.max.y).max(0.0);
    dx * dx + dy * dy
}

fn pos_segments_intersect(a0: Pos2, a1: Pos2, b0: Pos2, b1: Pos2) -> bool {
    if a0.x.max(a1.x) < b0.x.min(b1.x)
        || b0.x.max(b1.x) < a0.x.min(a1.x)
        || a0.y.max(a1.y) < b0.y.min(b1.y)
        || b0.y.max(b1.y) < a0.y.min(a1.y)
    {
        return false;
    }
    let orient = |p: Pos2, q: Pos2, r: Pos2| -> f32 {
        (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x)
    };
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);
    o1 * o2 <= 0.0 && o3 * o4 <= 0.0
}

fn pos_segment_hits_rect(p0: Pos2, p1: Pos2, r: Rect) -> bool {
    if p0.x.max(p1.x) < r.min.x
        || p0.x.min(p1.x) > r.max.x
        || p0.y.max(p1.y) < r.min.y
        || p0.y.min(p1.y) > r.max.y
    {
        return false;
    }
    if r.contains(p0) || r.contains(p1) {
        return true;
    }
    let tl = r.left_top();
    let tr = r.right_top();
    let br = r.right_bottom();
    let bl = r.left_bottom();
    pos_segments_intersect(p0, p1, tl, tr)
        || pos_segments_intersect(p0, p1, tr, br)
        || pos_segments_intersect(p0, p1, br, bl)
        || pos_segments_intersect(p0, p1, bl, tl)
}

/// Real-time cybernetic scan telemetry state driven by incremental OCR events.
#[derive(Debug, Clone)]
pub struct ScanHudState {
    pub detected_polygons: Vec<Vec<Point>>,
    pub chunk_size: usize,
    pub processed: usize,
    pub total: usize,
    pub kept_dims: usize,
    pub smooth_scan_y: f32,
    pub started_at: f64,
    pub last_frame_at: f64,
    pub completed_at: Option<f64>,
}

impl ScanHudState {
    pub fn new(started_at: f64) -> Self {
        Self {
            detected_polygons: Vec::new(),
            chunk_size: 8,
            processed: 0,
            total: 0,
            kept_dims: 0,
            smooth_scan_y: 0.0,
            started_at,
            last_frame_at: started_at,
            completed_at: None,
        }
    }

    /// Update and return normalized vertical beam position (`0.0..=1.0`) for `now`.
    pub fn update_scan_y(&mut self, img_h: f32, now: f64) -> f32 {
        let dt = (now - self.last_frame_at).clamp(0.0, 0.1) as f32;
        self.last_frame_at = now;

        if self.completed_at.is_some() {
            let alpha = 1.0 - (-10.0 * dt).exp();
            self.smooth_scan_y += (1.0 - self.smooth_scan_y) * alpha;
            self.smooth_scan_y = self.smooth_scan_y.clamp(0.0, 1.0);
            return self.smooth_scan_y;
        }

        if self.total == 0 {
            let sweep = 0.5 - 0.5 * ((now - self.started_at) * 0.65 * std::f64::consts::PI).cos();
            self.smooth_scan_y = sweep.clamp(0.0, 1.0) as f32;
            return self.smooth_scan_y;
        }

        let start = self.processed.min(self.total);
        let end = (start + self.chunk_size.max(1)).min(self.total);
        let h_denom = img_h.max(1.0);
        let mut sum_y = 0.0_f32;
        let mut count = 0usize;
        if let Some(slice) = self.detected_polygons.get(start..end) {
            for poly in slice {
                if let Some((_, y0, _, y1)) = finite_bbox(poly) {
                    sum_y += (y0 + y1) * 0.5 / h_denom;
                    count += 1;
                }
            }
        }
        let target = if count > 0 {
            (sum_y / count as f32).clamp(0.0, 1.0)
        } else {
            (self.processed as f32 / self.total.max(1) as f32).clamp(0.0, 1.0)
        };
        let alpha = 1.0 - (-8.0 * dt).exp();
        self.smooth_scan_y += (target - self.smooth_scan_y) * alpha;
        self.smooth_scan_y = self.smooth_scan_y.clamp(0.0, 1.0);
        self.smooth_scan_y
    }
}

/// Paint a crisp, real-time cyber-optical scan HUD over `img_rect`:
/// unscanned tactical veil, micro-grid near beam, wireframe candidate lock-on + laser tethers,
/// multi-layer beam, corner HUD brackets, and top-center telemetry bar.
pub fn paint_cyber_scan_overlay(
    painter: &egui::Painter,
    img_rect: Rect,
    avail_rect: Rect,
    img_h: f32,
    state: &mut ScanHudState,
    now: f64,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    if !img_rect.is_positive() {
        return;
    }

    let fade = match state.completed_at {
        Some(done) => (1.0 - ((now - done) / 0.55) as f32).clamp(0.0, 1.0),
        None => 1.0,
    };
    if fade <= 0.01 {
        return;
    }

    let sc = |a: f32| ((a * fade).round().clamp(0.0, 255.0)) as u8;
    let cyan = |a: f32| Color32::from_rgba_unmultiplied(0, 229, 255, sc(a));
    let ice = |a: f32| Color32::from_rgba_unmultiplied(56, 189, 248, sc(a));
    let emerald = |a: f32| Color32::from_rgba_unmultiplied(0, 255, 163, sc(a));
    let hot = |a: f32| Color32::from_rgba_unmultiplied(235, 252, 255, sc(a));

    let norm_y = state.update_scan_y(img_h, now);
    let scan_y = img_rect.min.y + img_rect.height() * norm_y;
    let pulse = 0.5 + 0.5 * (now * 7.5).sin() as f32;

    // 1. Tactical veil only over unscanned regions (Phase 1 covers page lightly; Phase 2 clears above beam).
    let veil_color =
        Color32::from_rgba_unmultiplied(6, 18, 34, sc(if state.total == 0 { 30.0 } else { 46.0 }));
    if state.total == 0 {
        painter.rect_filled(img_rect, CornerRadius::ZERO, veil_color);
    } else if scan_y < img_rect.max.y {
        let unscanned = Rect::from_min_max(
            Pos2::new(img_rect.min.x, scan_y.max(img_rect.min.y)),
            img_rect.max,
        );
        if unscanned.is_positive() {
            painter.rect_filled(unscanned, CornerRadius::ZERO, veil_color);
        }
    }

    // 2. Micro-grid localized within +/-90px of the active beam + edge ruler ticks.
    let grid_half = 90.0_f32;
    let g_top = (scan_y - grid_half).max(img_rect.min.y);
    let g_bot = (scan_y + grid_half).min(img_rect.max.y);
    if g_bot > g_top {
        let step = (img_rect.width() / 26.0).clamp(18.0, 56.0);
        let mut x = img_rect.min.x;
        while x <= img_rect.max.x {
            painter.line_segment(
                [Pos2::new(x, g_top), Pos2::new(x, g_bot)],
                Stroke::new(1.0, ice(22.0)),
            );
            x += step;
        }
        let mut y = img_rect.min.y + ((g_top - img_rect.min.y) / step).floor() * step;
        while y <= g_bot {
            if y >= g_top {
                let falloff = (1.0 - ((y - scan_y).abs() / grid_half)).clamp(0.0, 1.0);
                painter.line_segment(
                    [Pos2::new(img_rect.min.x, y), Pos2::new(img_rect.max.x, y)],
                    Stroke::new(1.0, cyan(34.0 * falloff)),
                );
                painter.line_segment(
                    [
                        Pos2::new(img_rect.min.x, y),
                        Pos2::new(img_rect.min.x + 8.0, y),
                    ],
                    Stroke::new(1.5, cyan(140.0 * falloff)),
                );
                painter.line_segment(
                    [
                        Pos2::new(img_rect.max.x - 8.0, y),
                        Pos2::new(img_rect.max.x, y),
                    ],
                    Stroke::new(1.5, cyan(140.0 * falloff)),
                );
            }
            y += step;
        }
    }

    // 3. Wireframe candidate boxes & live decoding lock-on tethers (Phase 2).
    if state.total > 0 && state.completed_at.is_none() {
        let active_start = state.processed.min(state.total);
        let active_end = (active_start + state.chunk_size.max(1)).min(state.total);

        // Queued candidates ahead of the beam.
        for poly in state.detected_polygons.iter().skip(active_end) {
            if let Some((x0, y0, x1, y1)) = finite_bbox(poly) {
                let r = Rect::from_min_max(to_screen(x0, y0), to_screen(x1, y1));
                if r.intersects(avail_rect) {
                    paint_corner_brackets(painter, r.expand(2.0), Stroke::new(1.2, cyan(95.0)));
                }
            }
        }

        // Active chunk currently decoding in worker.
        for (offset, poly) in state
            .detected_polygons
            .get(active_start..active_end)
            .into_iter()
            .flatten()
            .enumerate()
        {
            if let Some((x0, y0, x1, y1)) = finite_bbox(poly) {
                let r = Rect::from_min_max(to_screen(x0, y0), to_screen(x1, y1));
                if r.intersects(avail_rect) {
                    let ring = r.expand(3.0 + pulse * 3.0);
                    painter.rect_filled(r, CornerRadius::same(2), cyan(22.0));
                    painter.rect_stroke(
                        ring,
                        CornerRadius::same(3),
                        Stroke::new(1.4, cyan(185.0)),
                        StrokeKind::Outside,
                    );
                    paint_corner_brackets(painter, ring, Stroke::new(2.0, emerald(235.0)));

                    let bc = r.center();
                    let beam_pt = Pos2::new(bc.x.clamp(img_rect.min.x, img_rect.max.x), scan_y);
                    painter.line_segment([bc, beam_pt], Stroke::new(1.2, cyan(150.0)));
                    painter.circle_filled(beam_pt, 3.0 + pulse * 1.5, hot(235.0));

                    if offset == 0 {
                        painter.text(
                            Pos2::new(ring.min.x, (ring.min.y - 4.0).max(avail_rect.min.y + 40.0)),
                            egui::Align2::LEFT_BOTTOM,
                            "DECODE",
                            FontId::monospace(10.0),
                            emerald(235.0),
                        );
                    }
                }
            }
        }
    }

    // 4. Multi-layer volumetric beam + directional trail + traveling pulses + edge chevrons.
    let dir = if state.total == 0 {
        let cycle = ((now - state.started_at) * 0.65) % 2.0;
        if cycle < 1.0 { 1.0_f32 } else { -1.0_f32 }
    } else {
        1.0_f32
    };
    let trail_h = 110.0_f32.min(img_rect.height() * 0.28);
    const BANDS: usize = 14;
    for i in 0..BANDS {
        let t0 = i as f32 / BANDS as f32;
        let t1 = (i + 1) as f32 / BANDS as f32;
        let y_a = (scan_y - dir * trail_h * t1).clamp(img_rect.min.y, img_rect.max.y);
        let y_b = (scan_y - dir * trail_h * t0).clamp(img_rect.min.y, img_rect.max.y);
        let band = Rect::from_min_max(
            Pos2::new(img_rect.min.x, y_a.min(y_b)),
            Pos2::new(img_rect.max.x, y_a.max(y_b)),
        );
        if band.is_positive() {
            let alpha = 52.0 * (1.0 - t0).powi(2);
            painter.rect_filled(band, CornerRadius::ZERO, cyan(alpha));
        }
    }

    let beam_a = Pos2::new(img_rect.min.x, scan_y);
    let beam_b = Pos2::new(img_rect.max.x, scan_y);
    painter.line_segment([beam_a, beam_b], Stroke::new(10.0, cyan(34.0)));
    painter.line_segment([beam_a, beam_b], Stroke::new(4.0, ice(115.0)));
    painter.line_segment([beam_a, beam_b], Stroke::new(1.8, hot(245.0)));

    for phase_shift in [0.0_f64, 0.52] {
        let u = ((now * 0.75 + phase_shift) % 1.0) as f32;
        let px = img_rect.min.x + img_rect.width() * u;
        let span = (img_rect.width() * 0.08).clamp(24.0, 90.0);
        painter.line_segment(
            [
                Pos2::new((px - span).max(img_rect.min.x), scan_y),
                Pos2::new((px + span).min(img_rect.max.x), scan_y),
            ],
            Stroke::new(3.0, emerald(170.0)),
        );
        painter.circle_filled(Pos2::new(px, scan_y), 3.2, hot(250.0));
    }

    // Emitter chevrons on left/right edges
    painter.circle_filled(beam_a, 4.0, cyan(235.0));
    painter.circle_filled(beam_b, 4.0, cyan(235.0));

    // 5. Crisp perimeter & HUD corner brackets.
    painter.rect_stroke(
        img_rect.expand(1.0),
        CornerRadius::ZERO,
        Stroke::new(1.5, cyan(110.0)),
        StrokeKind::Outside,
    );
    let hud_arm = 26.0_f32
        .min(img_rect.width() * 0.18)
        .min(img_rect.height() * 0.18);
    paint_corner_brackets_with_arm(
        painter,
        img_rect.expand(2.0),
        hud_arm,
        Stroke::new(2.6, cyan(225.0)),
    );

    // 6. Top-center dark-glass Cyber Telemetry HUD bar.
    let (headline, accent_bar, frac) = if state.completed_at.is_some() {
        (
            format!("◈ SCAN COMPLETE // {} DIMS LOCKED", state.kept_dims),
            emerald(240.0),
            1.0_f32,
        )
    } else if state.total == 0 {
        let elapsed = (now - state.started_at).max(0.0);
        (
            format!("◈ NEURAL SCAN // REGION ACQUISITION ({elapsed:.1}s)"),
            cyan(240.0),
            0.12 + 0.18 * pulse,
        )
    } else {
        let pct = (state.processed as f32 / state.total.max(1) as f32 * 100.0).min(100.0);
        (
            format!(
                "◈ LIVE DECODING // {:03}/{:03} ({:02.0}%) · DIMS {}",
                state.processed, state.total, pct, state.kept_dims
            ),
            cyan(240.0),
            (state.processed as f32 / state.total.max(1) as f32).clamp(0.02, 1.0),
        )
    };

    let text_galley = painter.layout_no_wrap(headline, FontId::monospace(12.5), hot(245.0));
    let bar_w = (text_galley.size().x + 56.0).clamp(260.0, (avail_rect.width() - 32.0).max(260.0));
    let bar_h = text_galley.size().y + 20.0;
    let hud_rect = Rect::from_min_size(
        Pos2::new(avail_rect.center().x - bar_w * 0.5, avail_rect.min.y + 12.0),
        Vec2::new(bar_w, bar_h),
    );
    painter.rect_filled(
        hud_rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(6, 15, 28, sc(228.0)),
    );
    painter.rect_stroke(
        hud_rect,
        CornerRadius::same(6),
        Stroke::new(1.3, accent_bar),
        StrokeKind::Outside,
    );
    painter.galley(hud_rect.min + Vec2::new(12.0, 6.0), text_galley, hot(245.0));

    // Animated signal activity bars on the right of the HUD bar.
    for i in 0..4 {
        let h_frac = 0.35 + 0.65 * ((now * 10.0 + i as f64 * 1.1).sin() * 0.5 + 0.5) as f32;
        let bx = hud_rect.max.x - 28.0 + (i as f32) * 5.0;
        let by0 = hud_rect.min.y + 16.0 - h_frac * 9.0;
        painter.line_segment(
            [Pos2::new(bx, hud_rect.min.y + 16.0), Pos2::new(bx, by0)],
            Stroke::new(2.5, accent_bar),
        );
    }

    // Bottom cyber progress track inside HUD bar.
    let track = Rect::from_min_max(
        Pos2::new(hud_rect.min.x + 10.0, hud_rect.max.y - 6.0),
        Pos2::new(hud_rect.max.x - 10.0, hud_rect.max.y - 3.0),
    );
    painter.rect_filled(track, CornerRadius::same(2), ice(45.0));
    let fill_w = track.width() * frac;
    if fill_w > 1.0 {
        painter.rect_filled(
            Rect::from_min_size(track.min, Vec2::new(fill_w, track.height())),
            CornerRadius::same(2),
            accent_bar,
        );
    }
}

/// Layer 1: draw dimension polygon, highlight fills, lock-on pulse, selection brackets, hover crosshairs.
#[expect(clippy::too_many_arguments)]
pub fn paint_item_polygon(
    painter: &egui::Painter,
    item: &AnnotationItem,
    selected: bool,
    hovered: bool,
    dimmed: bool,
    outline_only: bool,
    reveal: f32,
    marking_scale: f32,
    pal: Palette,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    let ms = if marking_scale.is_finite() {
        marking_scale.clamp(0.5, 2.5)
    } else {
        1.0
    };
    let clamped_reveal = reveal.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - clamped_reveal).powi(3);
    if ease <= 0.01 {
        return;
    }

    let base_color = pal.gauge_color(item.gauge.as_deref());
    let draw_color = scale_color_alpha(base_color, ease);

    let points: Vec<Pos2> = item
        .polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| to_screen(pt.x, pt.y))
        .collect();

    if dimmed && !selected && !hovered {
        if points.len() >= 2 {
            let faint = scale_color_alpha(base_color, 0.27 * ease);
            painter.add(egui::Shape::closed_line(
                points,
                Stroke::new(1.2 * ms, faint),
            ));
        }
        return;
    }

    if points.len() >= 3 && (!outline_only || selected || hovered) {
        let fill_alpha = if selected {
            58.0
        } else if hovered {
            46.0
        } else {
            24.0
        };
        let fill_color = Color32::from_rgba_unmultiplied(
            base_color.r(),
            base_color.g(),
            base_color.b(),
            ((fill_alpha * ease).round().clamp(0.0, 255.0)) as u8,
        );
        painter.add(egui::Shape::convex_polygon(
            points.clone(),
            fill_color,
            Stroke::NONE,
        ));
    }

    if points.len() >= 2 {
        let width = (if selected {
            3.2
        } else if hovered {
            2.6
        } else {
            1.8
        }) * ms;
        painter.add(egui::Shape::closed_line(
            points,
            Stroke::new(width, draw_color),
        ));
    }

    let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
        return;
    };
    let screen_box = Rect::from_min_max(to_screen(min_x, min_y), to_screen(max_x, max_y));

    if clamped_reveal < 0.999 {
        let pulse_alpha = ((230.0 * (1.0 - ease)).round().clamp(0.0, 255.0)) as u8;
        let lock_color = Color32::from_rgba_unmultiplied(0, 229, 255, pulse_alpha);
        paint_corner_brackets(
            painter,
            screen_box.expand(16.0 * (1.0 - ease) + 3.0),
            Stroke::new(2.2, lock_color),
        );
    }

    if selected {
        let ring = screen_box.expand(5.0);
        let sel_color = scale_color_alpha(pal.selected, ease);
        painter.rect_stroke(
            ring,
            CornerRadius::same(4),
            Stroke::new(2.2, sel_color),
            StrokeKind::Outside,
        );
        paint_corner_brackets(painter, ring.expand(3.0), Stroke::new(2.8, sel_color));
    } else if hovered {
        let ring = screen_box.expand(4.0);
        let hov_color = scale_color_alpha(pal.accent, ease);
        painter.rect_stroke(
            ring,
            CornerRadius::same(4),
            Stroke::new(2.0, hov_color),
            StrokeKind::Outside,
        );
        paint_hover_crosshairs(painter, ring, Stroke::new(1.6, hov_color));
    }
}

/// Layer 2: draw CAD callout leader polyline + anchor dot underneath badges.
pub fn paint_item_leader(
    painter: &egui::Painter,
    leader_pts: &[Pos2],
    base_color: Color32,
    selected: bool,
    hovered: bool,
    reveal: f32,
    marking_scale: f32,
) {
    if leader_pts.len() < 2 {
        return;
    }
    let ms = if marking_scale.is_finite() {
        marking_scale.clamp(0.5, 2.5)
    } else {
        1.0
    };
    let clamped_reveal = reveal.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - clamped_reveal).powi(3);
    if ease <= 0.05 {
        return;
    }

    let anchor = leader_pts[0];
    let stroke_w = (if selected {
        2.4
    } else if hovered {
        2.0
    } else {
        1.6
    }) * ms;
    let halo_color = scale_color_alpha(Color32::WHITE, 0.9 * ease);
    let line_color = scale_color_alpha(base_color, 0.95 * ease);

    // Draw polyline segments progressively up to `ease`.
    let total_len: f32 = leader_pts.windows(2).map(|w| w[0].distance(w[1])).sum();
    let max_draw = total_len * ease;
    let mut drawn = 0.0_f32;
    for seg in leader_pts.windows(2) {
        let seg_len = seg[0].distance(seg[1]);
        if seg_len <= 1e-3 {
            continue;
        }
        let end = if drawn + seg_len <= max_draw {
            seg[1]
        } else if drawn < max_draw {
            let t = ((max_draw - drawn) / seg_len).clamp(0.0, 1.0);
            seg[0].lerp(seg[1], t)
        } else {
            break;
        };
        painter.line_segment([seg[0], end], Stroke::new(stroke_w + 1.8 * ms, halo_color));
        painter.line_segment([seg[0], end], Stroke::new(stroke_w, line_color));
        drawn += seg_len;
    }

    painter.circle_filled(anchor, 3.8 * ms, halo_color);
    painter.circle_filled(anchor, 2.5 * ms, line_color);
}

/// Layer 3: draw pill badge on top of all leader lines.
#[expect(clippy::too_many_arguments)]
pub fn paint_item_badge(
    painter: &egui::Painter,
    badge_rect: Rect,
    galley: std::sync::Arc<egui::Galley>,
    base_color: Color32,
    selected: bool,
    outline_only: bool,
    reveal: f32,
    marking_scale: f32,
    pal: Palette,
) {
    let ms = if marking_scale.is_finite() {
        marking_scale.clamp(0.5, 2.5)
    } else {
        1.0
    };
    let clamped_reveal = reveal.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - clamped_reveal).powi(3);
    if ease <= 0.05 {
        return;
    }
    let draw_color = scale_color_alpha(base_color, ease);
    let text_color = if outline_only {
        draw_color
    } else {
        scale_color_alpha(Color32::WHITE, ease)
    };

    if clamped_reveal < 0.999 {
        let glow_a = ((180.0 * (1.0 - ease)).round().clamp(0.0, 255.0)) as u8;
        painter.rect_stroke(
            badge_rect.expand(3.0 * ms),
            CornerRadius::same((5.0 * ms).round().clamp(2.0, 12.0) as u8),
            Stroke::new(1.5, Color32::from_rgba_unmultiplied(0, 229, 255, glow_a)),
            StrokeKind::Outside,
        );
    }

    let r_out = (4.0 * ms).round().clamp(2.0, 10.0) as u8;
    let r_in = (3.0 * ms).round().clamp(1.0, 8.0) as u8;
    if outline_only {
        let border_w = (if selected { 2.4 } else { 1.8 }) * ms;
        painter.rect_stroke(
            badge_rect,
            CornerRadius::same(r_in),
            Stroke::new(border_w, draw_color),
            StrokeKind::Inside,
        );
        if selected {
            painter.rect_stroke(
                badge_rect.expand(1.5 * ms),
                CornerRadius::same(r_out),
                Stroke::new(1.8 * ms, scale_color_alpha(pal.selected, ease)),
                StrokeKind::Outside,
            );
        }
    } else {
        let border_color = scale_color_alpha(
            if selected {
                pal.selected
            } else {
                Color32::WHITE
            },
            ease,
        );
        painter.rect_filled(
            badge_rect.expand(1.2 * ms),
            CornerRadius::same(r_out),
            border_color,
        );
        painter.rect_filled(badge_rect, CornerRadius::same(r_in), draw_color);
    }
    painter.galley(
        badge_rect.min + Vec2::new(5.0 * ms, 2.0 * ms),
        galley,
        text_color,
    );
}

/// Paint a user-defined OCR exclusion rectangle with label pill and 8 resize handles when selected/hovered.
pub fn paint_exclusion_rect(
    painter: &egui::Painter,
    rect: Rect,
    label: &str,
    selected: bool,
    hovered: bool,
) {
    if !rect.is_positive() {
        return;
    }
    let fill = Color32::from_rgba_unmultiplied(220, 38, 38, if selected { 48 } else { 32 });
    let stroke_col = Color32::from_rgb(220, 38, 38);
    let stroke_w = if selected {
        2.2
    } else if hovered {
        1.8
    } else {
        1.4
    };
    painter.rect_filled(rect, CornerRadius::ZERO, fill);
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(stroke_w, stroke_col),
        StrokeKind::Outside,
    );
    let galley =
        painter.layout_no_wrap(label.to_owned(), FontId::proportional(11.0), Color32::WHITE);
    let pill_size = galley.size() + Vec2::new(10.0, 4.0);
    let pill_rect = Rect::from_min_size(
        Pos2::new(rect.min.x, (rect.min.y - pill_size.y).max(rect.min.y)),
        pill_size,
    );
    painter.rect_filled(pill_rect, CornerRadius::same(2), stroke_col);
    painter.galley(pill_rect.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);

    if selected || hovered {
        let mid_x = rect.center().x;
        let mid_y = rect.center().y;
        let pts = [
            rect.left_top(),
            Pos2::new(mid_x, rect.min.y),
            rect.right_top(),
            Pos2::new(rect.max.x, mid_y),
            rect.right_bottom(),
            Pos2::new(mid_x, rect.max.y),
            rect.left_bottom(),
            Pos2::new(rect.min.x, mid_y),
        ];
        for pt in pts {
            let hr = Rect::from_center_size(pt, Vec2::splat(8.0));
            painter.rect_filled(hr, CornerRadius::ZERO, Color32::WHITE);
            painter.rect_stroke(
                hr,
                CornerRadius::ZERO,
                Stroke::new(1.5, stroke_col),
                StrokeKind::Outside,
            );
        }
    }
}

fn scale_color_alpha(c: Color32, mul: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        c.r(),
        c.g(),
        c.b(),
        ((f32::from(c.a()) * mul).round().clamp(0.0, 255.0)) as u8,
    )
}

fn paint_corner_brackets(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let arm = (rect.width().min(rect.height()) * 0.35).clamp(7.0, 14.0);
    paint_corner_brackets_with_arm(painter, rect, arm, stroke);
}

fn paint_corner_brackets_with_arm(painter: &egui::Painter, rect: Rect, arm: f32, stroke: Stroke) {
    let corners = [
        (rect.left_top(), Vec2::new(arm, 0.0), Vec2::new(0.0, arm)),
        (rect.right_top(), Vec2::new(-arm, 0.0), Vec2::new(0.0, arm)),
        (
            rect.left_bottom(),
            Vec2::new(arm, 0.0),
            Vec2::new(0.0, -arm),
        ),
        (
            rect.right_bottom(),
            Vec2::new(-arm, 0.0),
            Vec2::new(0.0, -arm),
        ),
    ];
    for (corner, dx, dy) in corners {
        painter.line_segment([corner, corner + dx], stroke);
        painter.line_segment([corner, corner + dy], stroke);
    }
}

fn paint_hover_crosshairs(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let tick = 10.0;
    let c = rect.center();
    painter.line_segment(
        [
            Pos2::new(c.x, rect.min.y),
            Pos2::new(c.x, rect.min.y - tick),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(c.x, rect.max.y),
            Pos2::new(c.x, rect.max.y + tick),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(rect.min.x, c.y),
            Pos2::new(rect.min.x - tick, c.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(rect.max.x, c.y),
            Pos2::new(rect.max.x + tick, c.y),
        ],
        stroke,
    );
}

fn nearest_point_on_rect(pos: Pos2, rect: Rect) -> Pos2 {
    Pos2::new(
        pos.x.clamp(rect.min.x, rect.max.x),
        pos.y.clamp(rect.min.y, rect.max.y),
    )
}

/// Hit-test screen coordinates against `(item_id, screen_box, badge_rect)` in draw order:
/// badges have priority (topmost wins), then smallest matching dimension `screen_box`.
pub fn hit_test_screen_markings(pos: Pos2, entries: &[(usize, Rect, Rect)]) -> Option<usize> {
    if !pos.x.is_finite() || !pos.y.is_finite() {
        return None;
    }
    for &(id, _, badge_rect) in entries.iter().rev() {
        if badge_rect.expand(3.0).contains(pos) {
            return Some(id);
        }
    }
    let mut best: Option<(f32, usize)> = None;
    for &(id, screen_box, _) in entries {
        if screen_box.expand(6.0).contains(pos) {
            let area = screen_box.width().max(1.0) * screen_box.height().max(1.0);
            if best.is_none_or(|(best_area, _)| area < best_area) {
                best = Some((area, id));
            }
        }
    }
    best.map(|(_, id)| id)
}

/// Collect unique `item_id`s whose `screen_box` or `badge_rect` intersects `marquee`.
pub fn markings_in_marquee(marquee: Rect, entries: &[(usize, Rect, Rect)]) -> Vec<usize> {
    let mut hits = Vec::new();
    for &(id, screen_box, badge_rect) in entries {
        if (screen_box.intersects(marquee) || badge_rect.intersects(marquee)) && !hits.contains(&id)
        {
            hits.push(id);
        }
    }
    hits
}

/// Paint a crisp marquee multi-selection rectangle with a live item count badge.
pub fn paint_marquee_box(painter: &egui::Painter, marquee: Rect, hit_count: usize, pal: Palette) {
    if !marquee.is_positive() {
        return;
    }
    let fill =
        Color32::from_rgba_unmultiplied(pal.selected.r(), pal.selected.g(), pal.selected.b(), 38);
    painter.rect_filled(marquee, CornerRadius::same(2), fill);
    painter.rect_stroke(
        marquee,
        CornerRadius::same(2),
        Stroke::new(1.8, pal.selected),
        StrokeKind::Outside,
    );
    let label = format!("선택 {hit_count}건");
    let galley = painter.layout_no_wrap(label, FontId::proportional(11.5), Color32::WHITE);
    let size = galley.size() + Vec2::new(10.0, 4.0);
    let pill = Rect::from_min_size(Pos2::new(marquee.max.x + 4.0, marquee.max.y + 4.0), size);
    painter.rect_filled(pill, CornerRadius::same(4), pal.selected);
    painter.galley(pill.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
}

/// Map a screen-space drag rectangle into clamped image-space `(x0, y0, x1, y1)` pixels.
/// Returns `None` if the drag is too tiny (< 6px on screen and < 4px in image) or outside the image.
pub fn screen_rect_to_image_bbox(
    screen_rect: Rect,
    img_rect: Rect,
    zoom: f32,
    img_w: u32,
    img_h: u32,
) -> Option<(f32, f32, f32, f32)> {
    if !zoom.is_finite() || zoom <= 0.0 || img_w < 4 || img_h < 4 {
        return None;
    }
    if screen_rect.width() < 6.0 && screen_rect.height() < 6.0 {
        return None;
    }
    let max_x = img_w as f32;
    let max_y = img_h as f32;
    let x0 = ((screen_rect.min.x - img_rect.min.x) / zoom).clamp(0.0, max_x);
    let y0 = ((screen_rect.min.y - img_rect.min.y) / zoom).clamp(0.0, max_y);
    let x1 = ((screen_rect.max.x - img_rect.min.x) / zoom).clamp(0.0, max_x);
    let y1 = ((screen_rect.max.y - img_rect.min.y) / zoom).clamp(0.0, max_y);
    if (x1 - x0) < 4.0 || (y1 - y0) < 4.0 {
        return None;
    }
    Some((x0, y0, x1, y1))
}

/// Paint an emerald preview box while `Alt + Drag`ging to add a new marking on the canvas.
pub fn paint_add_marking_box(
    painter: &egui::Painter,
    rect: Rect,
    img_box: Option<(f32, f32, f32, f32)>,
    pal: Palette,
) {
    if !rect.is_positive() {
        return;
    }
    let color = if img_box.is_some() {
        pal.confirmed
    } else {
        pal.muted
    };
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 42);
    painter.rect_filled(rect, CornerRadius::same(2), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(2.0, color),
        StrokeKind::Outside,
    );
    paint_corner_brackets(painter, rect.expand(3.0), Stroke::new(2.2, color));

    let label = match img_box {
        Some((x0, y0, x1, y1)) => format!("+ 마킹 추가 ({:.0}×{:.0} px)", x1 - x0, y1 - y0),
        None => "도면 안으로 드래그".to_owned(),
    };
    let galley = painter.layout_no_wrap(label, FontId::proportional(11.5), Color32::WHITE);
    let size = galley.size() + Vec2::new(10.0, 4.0);
    let pill = Rect::from_min_size(Pos2::new(rect.max.x + 4.0, rect.max.y + 4.0), size);
    painter.rect_filled(pill, CornerRadius::same(4), color);
    painter.galley(pill.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
}

/// Anchor a badge's dropdown menu directly below `badge_rect`, flipping above near the bottom edge.
pub fn compute_badge_dropdown_pos(badge_rect: Rect, menu_size: Vec2, avail_rect: Rect) -> Pos2 {
    let min_x = avail_rect.min.x + 6.0;
    let max_x = (avail_rect.max.x - menu_size.x - 6.0).max(min_x);
    let x = badge_rect.min.x.clamp(min_x, max_x);
    let below_y = badge_rect.max.y + 4.0;
    let y = if below_y + menu_size.y <= avail_rect.max.y - 6.0 {
        below_y
    } else {
        (badge_rect.min.y - menu_size.y - 4.0).max(avail_rect.min.y + 6.0)
    };
    Pos2::new(x, y)
}

pub fn format_overlay_label(item: &AnnotationItem, show_text_with_gauge: bool) -> String {
    let gauge_part = match (item.gauge.as_deref(), item.status) {
        (Some(g), InspectionStatus::Auto) => g.to_owned(),
        (Some(g), InspectionStatus::NeedsReview) => format!("{g}·검토"),
        (Some(g), InspectionStatus::Confirmed) => format!("{g}·확정"),
        (None, InspectionStatus::Confirmed) => "확정".to_owned(),
        (None, InspectionStatus::Auto | InspectionStatus::NeedsReview) => "검토".to_owned(),
    };
    if !show_text_with_gauge {
        return format!("#{} {gauge_part} ▼", item.id);
    }
    let raw = item.raw_text.as_deref().unwrap_or("-");
    let trimmed: String = raw.chars().take(14).collect();
    if raw.chars().count() > 14 {
        format!("#{} {trimmed}… → {gauge_part} ▼", item.id)
    } else {
        format!("#{} {trimmed} → {gauge_part} ▼", item.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn loupe_crop_rect_clamps_to_image_bounds_and_pads_small_boxes() {
        let (x0, y0, cw, ch) = compute_loupe_crop_rect(800, 600, (10.0, 12.0, 40.0, 28.0));
        assert_eq!(x0, 0);
        assert_eq!(y0, 0);
        assert!((220..=800).contains(&cw));
        assert!((84..=600).contains(&ch));

        let (rx0, ry0, rcw, rch) = compute_loupe_crop_rect(800, 600, (760.0, 560.0, 795.0, 595.0));
        assert_eq!(rx0 + rcw, 800);
        assert_eq!(ry0 + rch, 600);
    }

    #[test]
    fn loupe_crop_rect_with_range_scales_padding_monotonically() {
        let bbox = (900.0, 600.0, 1020.0, 650.0);
        let (_, _, w_tight, h_tight) = compute_loupe_crop_rect_with_range(2000, 1400, bbox, 0.5);
        let (_, _, w_mid, h_mid) = compute_loupe_crop_rect_with_range(2000, 1400, bbox, 1.0);
        let (_, _, w_wide, h_wide) = compute_loupe_crop_rect_with_range(2000, 1400, bbox, 2.5);
        assert!(w_tight < w_mid && w_mid < w_wide);
        assert!(h_tight < h_mid && h_mid < h_wide);

        let (ex0, ey0, ecw, ech) =
            compute_loupe_crop_rect_with_range(2000, 1400, (1950.0, 1360.0, 1995.0, 1395.0), 3.0);
        assert!(ex0 + ecw <= 2000);
        assert!(ey0 + ech <= 1400);
        assert!(ecw > 0 && ech > 0);
    }

    #[test]
    fn build_loupe_crop_preserves_target_dimensions_and_highlights_pixels() {
        let mut img = RgbImage::from_pixel(640, 480, Rgb([255, 255, 255]));
        for y in 180..210 {
            for x in 200..280 {
                img.put_pixel(x, y, Rgb([20, 40, 60]));
            }
        }
        let crop = build_loupe_crop(&img, (200.0, 180.0, 280.0, 210.0), 260, 82);
        assert!(crop.meta.out_w <= 260);
        assert!(crop.meta.out_h <= 82);
        assert!(crop.meta.scale > 0.0 && crop.meta.scale <= 1.0);
        assert!(
            crop.image
                .pixels()
                .iter()
                .any(|p| p.r() < 80 && p.b() < 100)
        );
    }

    #[test]
    fn badge_layout_avoids_overlap_between_adjacent_boxes() {
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(800.0, 600.0));
        let box_a = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(60.0, 20.0));
        let box_b = Rect::from_min_size(Pos2::new(102.0, 104.0), Vec2::new(60.0, 20.0));
        let badge_size = Vec2::new(72.0, 22.0);

        let mut placed = Vec::new();
        let rect_a =
            compute_badge_layout(box_a, badge_size, canvas, 0, &[], &placed, &[]).badge_rect;
        placed.push(rect_a);
        let rect_b =
            compute_badge_layout(box_b, badge_size, canvas, 0, &[], &placed, &[]).badge_rect;

        assert!(!rect_a.intersects(rect_b));
        assert!(canvas.contains_rect(rect_a));
        assert!(canvas.contains_rect(rect_b));
    }

    #[test]
    fn badge_layout_avoids_other_dimension_boxes_and_badges() {
        let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(1000.0, 800.0));
        let badge_size = Vec2::new(72.0, 22.0);
        let mut dim_boxes = Vec::new();
        for row in 0..3 {
            for col in 0..3 {
                let x = 260.0 + (col as f32) * 85.0;
                let y = 240.0 + (row as f32) * 44.0;
                dim_boxes.push(Rect::from_min_size(Pos2::new(x, y), Vec2::new(68.0, 24.0)));
            }
        }
        let dim_obstacles: Vec<Option<Rect>> =
            dim_boxes.iter().map(|r| Some(r.expand(4.0))).collect();
        let mut placed_rects = Vec::new();
        let mut leaders = Vec::new();

        for (idx, &bbox) in dim_boxes.iter().enumerate() {
            let layout = compute_badge_layout(
                bbox,
                badge_size,
                canvas,
                idx,
                &dim_obstacles,
                &placed_rects,
                &leaders,
            );
            for (di, &dbox) in dim_boxes.iter().enumerate() {
                assert!(
                    !layout.badge_rect.intersects(dbox),
                    "badge {idx} overlapped dim {di}: badge={:?}, dim={:?}",
                    layout.badge_rect,
                    dbox
                );
            }
            for (pi, &prev) in placed_rects.iter().enumerate() {
                assert!(
                    !layout.badge_rect.intersects(prev),
                    "badge {idx} overlapped badge {pi}: {:?} vs {:?}",
                    layout.badge_rect,
                    prev
                );
            }
            for seg in layout.leader_pts.windows(2) {
                leaders.push((seg[0], seg[1]));
            }
            placed_rects.push(layout.badge_rect);
        }
    }

    #[test]
    fn leader_polyline_connects_anchor_to_badge_edge_cleanly() {
        let dim = Rect::from_min_size(Pos2::new(200.0, 200.0), Vec2::new(60.0, 24.0));
        let badge_right = Rect::from_min_size(Pos2::new(300.0, 180.0), Vec2::new(72.0, 22.0));
        let pts = compute_leader_polyline(dim, badge_right);
        assert_eq!(pts.len(), 3);
        assert!((pts[0].x - dim.max.x).abs() <= 0.1);
        assert_eq!(pts[2], Pos2::new(badge_right.min.x, badge_right.center().y));
    }

    #[test]
    fn scan_hud_state_tracks_real_progress_and_target_y() {
        let mut hud = ScanHudState::new(10.0);
        // Phase 1 sweeps smoothly across [0, 1].
        let p1 = hud.update_scan_y(1000.0, 10.5);
        assert!((0.0..=1.0).contains(&p1));

        // Phase 2 follows active detected chunk center.
        hud.detected_polygons = vec![
            vec![Point { x: 100.0, y: 180.0 }, Point { x: 200.0, y: 220.0 }],
            vec![Point { x: 100.0, y: 780.0 }, Point { x: 200.0, y: 820.0 }],
        ];
        hud.chunk_size = 1;
        hud.total = 2;
        hud.processed = 1; // active chunk is index 1 (center y = 800 -> 0.8)
        let p2 = hud.update_scan_y(1000.0, 10.6);
        assert!(
            p2 > p1,
            "beam should advance toward active chunk: {p2} vs {p1}"
        );
    }

    #[test]
    fn display_texture_image_caps_oversized_sides_without_touching_normal_images() {
        let normal = RgbImage::from_pixel(320, 200, Rgb([250, 250, 250]));
        let exact = make_display_texture_image(&normal, 8192);
        assert_eq!(exact.resolution(), [320, 200]);

        let huge = RgbImage::from_pixel(1200, 600, Rgb([10, 20, 30]));
        let capped = make_display_texture_image(&huge, 400);
        assert_eq!(capped.resolution(), [400, 200]);
    }

    #[test]
    fn screen_hit_test_prefers_badge_and_matches_small_screen_boxes() {
        let small = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(40.0, 20.0));
        let outer = Rect::from_min_size(Pos2::new(90.0, 90.0), Vec2::new(120.0, 60.0));
        let badge1 = Rect::from_min_size(Pos2::new(250.0, 80.0), Vec2::new(60.0, 22.0));
        let badge2 = Rect::from_min_size(Pos2::new(180.0, 170.0), Vec2::new(60.0, 22.0));
        let entries = vec![(1, outer, badge1), (2, small, badge2)];

        // Clicking badge1 hits #1 directly even though outside outer polygon.
        assert_eq!(hit_test_screen_markings(badge1.center(), &entries), Some(1));
        // Clicking inside overlap prefers smaller box (#2).
        assert_eq!(hit_test_screen_markings(small.center(), &entries), Some(2));
        // Clicking far away hits nothing.
        assert_eq!(
            hit_test_screen_markings(Pos2::new(500.0, 500.0), &entries),
            None
        );
    }

    #[test]
    fn marquee_selection_collects_items_hitting_either_box_or_badge() {
        let entries = vec![
            (
                1,
                Rect::from_min_size(Pos2::new(50.0, 50.0), Vec2::new(40.0, 20.0)),
                Rect::from_min_size(Pos2::new(50.0, 15.0), Vec2::new(60.0, 20.0)),
            ),
            (
                2,
                Rect::from_min_size(Pos2::new(200.0, 200.0), Vec2::new(40.0, 20.0)),
                Rect::from_min_size(Pos2::new(260.0, 180.0), Vec2::new(60.0, 20.0)),
            ),
            (
                3,
                Rect::from_min_size(Pos2::new(500.0, 500.0), Vec2::new(40.0, 20.0)),
                Rect::from_min_size(Pos2::new(560.0, 500.0), Vec2::new(60.0, 20.0)),
            ),
        ];
        // Marquee covers box #1 and badge #2 (misses #3 completely).
        let marquee = Rect::from_min_max(Pos2::new(40.0, 45.0), Pos2::new(270.0, 190.0));
        assert_eq!(markings_in_marquee(marquee, &entries), vec![1, 2]);
    }

    #[test]
    fn badge_dropdown_pos_places_below_and_flips_above_near_bottom_edge() {
        let avail = Rect::from_min_max(Pos2::new(400.0, 0.0), Pos2::new(1200.0, 700.0));
        let menu = Vec2::new(160.0, 200.0);

        let high = Rect::from_min_size(Pos2::new(500.0, 100.0), Vec2::new(70.0, 22.0));
        let pos_high = compute_badge_dropdown_pos(high, menu, avail);
        assert_eq!(pos_high, Pos2::new(500.0, 126.0));

        let low = Rect::from_min_size(Pos2::new(1150.0, 620.0), Vec2::new(70.0, 22.0));
        let pos_low = compute_badge_dropdown_pos(low, menu, avail);
        assert_eq!(pos_low.x, 1034.0);
        assert_eq!(pos_low.y, 416.0);
    }

    #[test]
    fn screen_rect_to_image_bbox_maps_clamps_and_rejects_degenerate() {
        let img_rect = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(400.0, 300.0));
        let zoom = 2.0; // underlying image 200x150

        // Normal interior drag
        let s1 = Rect::from_min_max(Pos2::new(120.0, 70.0), Pos2::new(200.0, 110.0));
        assert_eq!(
            screen_rect_to_image_bbox(s1, img_rect, zoom, 200, 150),
            Some((10.0, 10.0, 50.0, 30.0))
        );

        // Edge clamping
        let s2 = Rect::from_min_max(Pos2::new(60.0, 40.0), Pos2::new(550.0, 400.0));
        assert_eq!(
            screen_rect_to_image_bbox(s2, img_rect, zoom, 200, 150),
            Some((0.0, 0.0, 200.0, 150.0))
        );

        // Too small on screen
        let tiny = Rect::from_min_max(Pos2::new(120.0, 70.0), Pos2::new(123.0, 73.0));
        assert_eq!(
            screen_rect_to_image_bbox(tiny, img_rect, zoom, 200, 150),
            None
        );

        // Completely outside image
        let outside = Rect::from_min_max(Pos2::new(520.0, 70.0), Pos2::new(600.0, 130.0));
        assert_eq!(
            screen_rect_to_image_bbox(outside, img_rect, zoom, 200, 150),
            None
        );
    }
}
