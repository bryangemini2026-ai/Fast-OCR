//! Pure drawing canvas helpers: thumbnail/loupe crops, spotlight dimming, and collision-free overlays.
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2,
};
use fastocr_render::{AnnotationItem, InspectionStatus};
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

/// Compute a generous, image-clamped crop rectangle `(x0, y0, w, h)` around `bbox`.
pub fn compute_loupe_crop_rect(
    img_w: u32,
    img_h: u32,
    bbox: (f32, f32, f32, f32),
) -> (u32, u32, u32, u32) {
    let w_total = img_w.max(1);
    let h_total = img_h.max(1);
    let (min_x, min_y, max_x, max_y) = bbox;
    let bw = (max_x - min_x).max(4.0);
    let bh = (max_y - min_y).max(4.0);
    let pad = (bw.max(bh) * 0.45).max(44.0);

    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let want_w = (bw + pad * 2.0).max(220.0).min(w_total as f32);
    let want_h = (bh + pad * 1.6).max(84.0).min(h_total as f32);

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

/// Extract a cropped region centered on `bbox`, scaling down proportionally only if it exceeds `(max_w, max_h)`.
pub fn build_loupe_crop(
    image: &RgbImage,
    bbox: (f32, f32, f32, f32),
    max_w: u32,
    max_h: u32,
) -> LoupeCrop {
    let img_w = image.width().max(1);
    let img_h = image.height().max(1);
    let (crop_x, crop_y, crop_w, crop_h) = compute_loupe_crop_rect(img_w, img_h, bbox);

    let scale_w = max_w.max(1) as f32 / crop_w.max(1) as f32;
    let scale_h = max_h.max(1) as f32 / crop_h.max(1) as f32;
    let scale = scale_w.min(scale_h).min(1.0);
    let out_w = ((crop_w as f32 * scale).round() as u32).clamp(1, max_w.max(1));
    let out_h = ((crop_h as f32 * scale).round() as u32).clamp(1, max_h.max(1));

    let mut rgb = Vec::with_capacity((out_w * out_h * 3) as usize);
    for oy in 0..out_h {
        let sy = (crop_y + ((u64::from(oy) * u64::from(crop_h)) / u64::from(out_h)) as u32)
            .min(img_h - 1);
        for ox in 0..out_w {
            let sx = (crop_x + ((u64::from(ox) * u64::from(crop_w)) / u64::from(out_w)) as u32)
                .min(img_w - 1);
            rgb.extend_from_slice(&image.get_pixel(sx, sy).0);
        }
    }

    LoupeCrop {
        image: ColorImage::from_rgb([out_w as usize, out_h as usize], &rgb),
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

/// Maximum OpenGL texture edge used when uploading huge CAD scans to the viewport.
pub const MAX_DISPLAY_TEXTURE_SIDE: u32 = 8192;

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
    let mut rgb = Vec::with_capacity((target_w * target_h * 3) as usize);

    for ty in 0..target_h {
        let sy = ((u64::from(ty) * u64::from(h)) / u64::from(target_h)) as u32;
        for tx in 0..target_w {
            let sx = ((u64::from(tx) * u64::from(w)) / u64::from(target_w)) as u32;
            let px = image.get_pixel(sx.min(w - 1), sy.min(h - 1)).0;
            rgb.extend_from_slice(&px);
        }
    }
    ColorImage::from_rgb([target_w as usize, target_h as usize], &rgb)
}

/// Downscale a page image into a compact RGB thumbnail texture payload.
pub fn make_thumbnail(image: &RgbImage, max_width: u32) -> ColorImage {
    let w = image.width().max(1);
    let h = image.height().max(1);
    let target_w = max_width.min(w).max(1);
    let target_h = ((u64::from(h) * u64::from(target_w)) / u64::from(w)).max(1) as u32;
    let mut rgb = Vec::with_capacity((target_w * target_h * 3) as usize);

    for ty in 0..target_h {
        let sy = ((u64::from(ty) * u64::from(h)) / u64::from(target_h)) as u32;
        for tx in 0..target_w {
            let sx = ((u64::from(tx) * u64::from(w)) / u64::from(target_w)) as u32;
            let px = image.get_pixel(sx.min(w - 1), sy.min(h - 1)).0;
            rgb.extend_from_slice(&px);
        }
    }
    ColorImage::from_rgb([target_w as usize, target_h as usize], &rgb)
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

/// Pick a non-overlapping pill position around `screen_box`, staying within `canvas_rect`.
pub fn compute_badge_rect(
    screen_box: Rect,
    badge_size: Vec2,
    canvas_rect: Rect,
    placed: &[Rect],
) -> Rect {
    let min_x = canvas_rect.min.x + 4.0;
    let max_x = (canvas_rect.max.x - badge_size.x - 4.0).max(min_x);
    let min_y = canvas_rect.min.y + 4.0;
    let max_y = (canvas_rect.max.y - badge_size.y - 4.0).max(min_y);

    let candidates = [
        Pos2::new(screen_box.min.x, screen_box.min.y - badge_size.y - 6.0),
        Pos2::new(screen_box.max.x + 6.0, screen_box.min.y),
        Pos2::new(screen_box.min.x, screen_box.max.y + 6.0),
        Pos2::new(screen_box.min.x - badge_size.x - 6.0, screen_box.min.y),
    ];

    for raw_pos in candidates {
        let clamped = Pos2::new(raw_pos.x.clamp(min_x, max_x), raw_pos.y.clamp(min_y, max_y));
        let rect = Rect::from_min_size(clamped, badge_size);
        if placed
            .iter()
            .all(|other| !other.expand(2.0).intersects(rect))
        {
            return rect;
        }
    }

    // Fallback: nudge upward/downward from top edge until clear (bounded iterations).
    let base_x = candidates[0].x.clamp(min_x, max_x);
    let mut y = candidates[0].y.clamp(min_y, max_y);
    let step = badge_size.y + 3.0;
    for dir in [1.0_f32, -1.0_f32] {
        let mut try_y = y;
        for _ in 0..8 {
            let rect =
                Rect::from_min_size(Pos2::new(base_x, try_y.clamp(min_y, max_y)), badge_size);
            if placed
                .iter()
                .all(|other| !other.expand(2.0).intersects(rect))
            {
                return rect;
            }
            try_y += dir * step;
        }
        y = candidates[0].y.clamp(min_y, max_y);
    }

    Rect::from_min_size(Pos2::new(base_x, y), badge_size)
}

/// Tracks real-time staggered pop-in reveal animation for one marked page.
#[derive(Debug, Clone)]
pub struct PageRevealAnim {
    ordered_ids: Vec<usize>,
    started_at: f64,
    per_item_delay: f64,
    pop_duration: f64,
}

impl PageRevealAnim {
    /// Order page markings top-to-bottom (row-banded) then left-to-right for natural scanning reveal.
    pub fn from_items(items: &[AnnotationItem], started_at: f64) -> Self {
        let mut keyed: Vec<((i32, i32), usize)> = items
            .iter()
            .map(|item| {
                let (band_y, band_x) = match finite_bbox(&item.polygon) {
                    Some((min_x, min_y, _, _)) => {
                        ((min_y / 32.0).floor() as i32, min_x.round() as i32)
                    }
                    None => (i32::MAX, item.id as i32),
                };
                ((band_y, band_x), item.id)
            })
            .collect();
        keyed.sort_by_key(|(pos, id)| (*pos, *id));

        let ordered_ids: Vec<usize> = keyed.into_iter().map(|(_, id)| id).collect();
        let per_item_delay = (1.4 / ordered_ids.len().max(1) as f64).clamp(0.025, 0.085);
        Self {
            ordered_ids,
            started_at,
            per_item_delay,
            pop_duration: 0.28,
        }
    }

    /// Return `None` before an item begins appearing, or `Some(0.0..=1.0)` once revealed.
    pub fn item_progress(&self, item_id: usize, now: f64) -> Option<f32> {
        let Some(pos) = self.ordered_ids.iter().position(|id| *id == item_id) else {
            return Some(1.0);
        };
        let age = now - (self.started_at + (pos as f64) * self.per_item_delay);
        if age < 0.0 {
            None
        } else {
            Some((age / self.pop_duration).clamp(0.0, 1.0) as f32)
        }
    }

    /// Count how many items have started or finished revealing at `now`.
    pub fn revealed_count(&self, now: f64) -> usize {
        if self.ordered_ids.is_empty() {
            return 0;
        }
        let elapsed = now - self.started_at;
        if elapsed < 0.0 {
            return 0;
        }
        let started = (elapsed / self.per_item_delay).floor() as usize + 1;
        started.min(self.ordered_ids.len())
    }

    pub fn total_count(&self) -> usize {
        self.ordered_ids.len()
    }

    pub fn is_finished(&self, now: f64) -> bool {
        if self.ordered_ids.is_empty() {
            return true;
        }
        let end = self.started_at
            + ((self.ordered_ids.len().saturating_sub(1)) as f64) * self.per_item_delay
            + self.pop_duration;
        now >= end
    }
}

/// Paint a cyberpunk-style scan effect (neon beam, glow trail, local grid, HUD brackets and
/// readout) across `img_rect` while OCR is running on this page. Cheap: a few dozen shapes.
pub fn paint_scanline_overlay(
    painter: &egui::Painter,
    img_rect: Rect,
    time_sec: f64,
    _accent: Color32,
) {
    if !img_rect.is_positive() {
        return;
    }
    let cyan = |a: u8| Color32::from_rgba_unmultiplied(0, 255, 230, a);
    let magenta = |a: u8| Color32::from_rgba_unmultiplied(255, 30, 200, a);

    const PERIOD: f64 = 2.2;
    let phase = ((time_sec % PERIOD) / PERIOD) as f32;
    let scan_y = img_rect.min.y + img_rect.height() * phase;
    let pulse = 0.5 + 0.5 * (time_sec * 9.0).sin() as f32;

    // Neon frame, with a faint magenta outer echo.
    painter.rect_stroke(
        img_rect.expand(1.0),
        CornerRadius::ZERO,
        Stroke::new(2.0, cyan(110 + (pulse * 90.0) as u8)),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        img_rect.expand(5.0),
        CornerRadius::ZERO,
        Stroke::new(1.0, magenta(60)),
        StrokeKind::Outside,
    );

    // Glow trail behind the beam: stacked bands fading upward.
    let trail_h = 120.0_f32.min(img_rect.height() * 0.3);
    const BANDS: usize = 12;
    for i in 0..BANDS {
        let t0 = i as f32 / BANDS as f32;
        let t1 = (i + 1) as f32 / BANDS as f32;
        let top = (scan_y - trail_h * t1).max(img_rect.min.y);
        let bot = (scan_y - trail_h * t0).max(img_rect.min.y);
        if bot > top {
            let alpha = (70.0 * (1.0 - t0).powi(2)) as u8;
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(img_rect.min.x, top),
                    Pos2::new(img_rect.max.x, bot),
                ),
                CornerRadius::ZERO,
                cyan(alpha),
            );
        }
    }

    // Digital grid revealed only near the beam.
    let grid_h = 90.0_f32;
    let g_top = (scan_y - grid_h).max(img_rect.min.y);
    let g_bot = (scan_y + grid_h * 0.4).min(img_rect.max.y);
    let step = (img_rect.width() / 28.0).clamp(14.0, 64.0);
    let mut x = img_rect.min.x;
    while x <= img_rect.max.x {
        painter.line_segment(
            [Pos2::new(x, g_top), Pos2::new(x, g_bot)],
            Stroke::new(1.0, cyan(34)),
        );
        x += step;
    }
    let mut y = img_rect.min.y + ((g_top - img_rect.min.y) / step).floor() * step;
    while y <= g_bot {
        if y >= g_top {
            painter.line_segment(
                [Pos2::new(img_rect.min.x, y), Pos2::new(img_rect.max.x, y)],
                Stroke::new(1.0, cyan(34)),
            );
        }
        y += step;
    }

    // Beam: magenta halo, cyan glow, white-hot core.
    let beam = |dy: f32, w: f32, c: Color32| {
        painter.line_segment(
            [
                Pos2::new(img_rect.min.x, scan_y + dy),
                Pos2::new(img_rect.max.x, scan_y + dy),
            ],
            Stroke::new(w, c),
        );
    };
    beam(0.0, 9.0, cyan(40));
    beam(0.0, 5.0, cyan(90));
    beam(-3.0, 1.5, magenta(190));
    beam(0.0, 2.0, Color32::WHITE);

    // Vertical secondary beam sweeping horizontally (slower), forming a targeting crosshair.
    let vphase = ((time_sec % (PERIOD * 1.7)) / (PERIOD * 1.7)) as f32;
    let scan_x = img_rect.min.x + img_rect.width() * vphase;
    painter.line_segment(
        [
            Pos2::new(scan_x, img_rect.min.y),
            Pos2::new(scan_x, img_rect.max.y),
        ],
        Stroke::new(1.0, magenta(110)),
    );
    painter.circle_stroke(
        Pos2::new(scan_x, scan_y),
        6.0 + pulse * 4.0,
        Stroke::new(1.5, Color32::WHITE),
    );

    // HUD corner brackets.
    let arm = 28.0_f32
        .min(img_rect.width() * 0.2)
        .min(img_rect.height() * 0.2);
    let hud = Stroke::new(3.0, cyan(230));
    for (corner, dx, dy) in [
        (img_rect.left_top(), 1.0, 1.0),
        (img_rect.right_top(), -1.0, 1.0),
        (img_rect.left_bottom(), 1.0, -1.0),
        (img_rect.right_bottom(), -1.0, -1.0),
    ] {
        painter.line_segment([corner, corner + Vec2::new(arm * dx, 0.0)], hud);
        painter.line_segment([corner, corner + Vec2::new(0.0, arm * dy)], hud);
    }

    // Readout next to the beam.
    let label_pos = Pos2::new(
        (img_rect.min.x + 12.0).min(img_rect.max.x),
        (scan_y + 6.0)
            .min(img_rect.max.y - 16.0)
            .max(img_rect.min.y),
    );
    painter.text(
        label_pos,
        egui::Align2::LEFT_TOP,
        format!("SCANNING // {:03.0}%", phase * 100.0),
        FontId::monospace(13.0),
        cyan(235),
    );
}
/// Draw polygon highlight, selection corner brackets / hover crosshairs, leader line, and pill badge.
#[expect(clippy::too_many_arguments)]
pub fn paint_item_overlay(
    painter: &egui::Painter,
    item: &AnnotationItem,
    selected: bool,
    hovered: bool,
    dimmed: bool,
    show_text_with_gauge: bool,
    reveal: f32,
    zoom: f32,
    pal: Palette,
    canvas_rect: Rect,
    placed_badges: &mut Vec<Rect>,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    let clamped_reveal = reveal.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - clamped_reveal).powi(3);
    if ease <= 0.01 {
        return;
    }

    let base_color = pal.status_fg(item.status);
    let scale_alpha = |c: Color32, mul: f32| {
        Color32::from_rgba_unmultiplied(
            c.r(),
            c.g(),
            c.b(),
            ((f32::from(c.a()) * mul).round().clamp(0.0, 255.0)) as u8,
        )
    };
    let draw_color = scale_alpha(base_color, ease);

    let points: Vec<Pos2> = item
        .polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| to_screen(pt.x, pt.y))
        .collect();

    if dimmed && !selected && !hovered {
        if points.len() >= 2 {
            let faint = scale_alpha(base_color, 0.27 * ease);
            painter.add(egui::Shape::closed_line(points, Stroke::new(1.2, faint)));
        }
        return;
    }

    if points.len() >= 3 {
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
        let width = if selected {
            3.2
        } else if hovered {
            2.6
        } else {
            1.8
        };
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
        let pulse_alpha = ((215.0 * (1.0 - ease)).round().clamp(0.0, 255.0)) as u8;
        let pulse_color = Color32::from_rgba_unmultiplied(
            pal.selected.r(),
            pal.selected.g(),
            pal.selected.b(),
            pulse_alpha,
        );
        painter.rect_stroke(
            screen_box.expand(14.0 * (1.0 - ease)),
            CornerRadius::same(4),
            Stroke::new(2.2, pulse_color),
            StrokeKind::Outside,
        );
    }

    if selected {
        let ring = screen_box.expand(5.0);
        let sel_color = scale_alpha(pal.selected, ease);
        painter.rect_stroke(
            ring,
            CornerRadius::same(4),
            Stroke::new(2.2, sel_color),
            StrokeKind::Outside,
        );
        paint_corner_brackets(painter, ring.expand(3.0), Stroke::new(2.8, sel_color));
    } else if hovered {
        let ring = screen_box.expand(4.0);
        let hov_color = scale_alpha(pal.accent, ease);
        painter.rect_stroke(
            ring,
            CornerRadius::same(4),
            Stroke::new(2.0, hov_color),
            StrokeKind::Outside,
        );
        paint_hover_crosshairs(painter, ring, Stroke::new(1.6, hov_color));
    }

    let label = format_overlay_label(item, show_text_with_gauge);
    let font_size = (13.0 * zoom.clamp(0.7, 1.3)).clamp(11.0, 17.5);
    let text_color = scale_alpha(Color32::WHITE, ease);
    let galley = painter.layout_no_wrap(label, FontId::proportional(font_size), text_color);
    let badge_size = galley.size() + Vec2::new(10.0, 4.0);
    let badge_rect = compute_badge_rect(screen_box, badge_size, canvas_rect, placed_badges);
    placed_badges.push(badge_rect);

    if badge_rect.distance_to_pos(screen_box.center()) > (screen_box.height() * 0.5 + 14.0) {
        let anchor = nearest_point_on_rect(badge_rect.center(), screen_box);
        let badge_edge = nearest_point_on_rect(anchor, badge_rect);
        painter.line_segment(
            [badge_edge, anchor],
            Stroke::new(1.2, scale_alpha(base_color, 0.7 * ease)),
        );
    }

    let border_color = scale_alpha(
        if selected {
            pal.selected
        } else {
            Color32::WHITE
        },
        ease,
    );
    painter.rect_filled(badge_rect.expand(1.2), CornerRadius::same(4), border_color);
    painter.rect_filled(badge_rect, CornerRadius::same(3), draw_color);
    painter.galley(badge_rect.min + Vec2::new(5.0, 2.0), galley, text_color);
}

fn paint_corner_brackets(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let arm = (rect.width().min(rect.height()) * 0.35).clamp(7.0, 14.0);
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

fn format_overlay_label(item: &AnnotationItem, show_text_with_gauge: bool) -> String {
    let gauge_part = match (item.gauge.as_deref(), item.status) {
        (Some(g), InspectionStatus::Auto) => g.to_owned(),
        (Some(g), InspectionStatus::NeedsReview) => format!("{g}·검토"),
        (Some(g), InspectionStatus::Confirmed) => format!("{g}·확정"),
        (None, InspectionStatus::Confirmed) => "확정".to_owned(),
        (None, InspectionStatus::Auto | InspectionStatus::NeedsReview) => "검토".to_owned(),
    };
    if !show_text_with_gauge {
        return format!("#{} {gauge_part}", item.id);
    }
    let raw = item.raw_text.as_deref().unwrap_or("-");
    let trimmed: String = raw.chars().take(14).collect();
    if raw.chars().count() > 14 {
        format!("#{} {trimmed}… → {gauge_part}", item.id)
    } else {
        format!("#{} {trimmed} → {gauge_part}", item.id)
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
        let rect_a = compute_badge_rect(box_a, badge_size, canvas, &placed);
        placed.push(rect_a);
        let rect_b = compute_badge_rect(box_b, badge_size, canvas, &placed);

        assert!(!rect_a.intersects(rect_b));
        assert!(canvas.contains_rect(rect_a));
        assert!(canvas.contains_rect(rect_b));
    }

    #[test]
    fn page_reveal_anim_orders_top_to_bottom_and_progresses_smoothly() {
        use fastocr_parse::Kind;
        use fastocr_render::Point;
        use fastocr_rules::MatchedBy;

        let make_item = |id: usize, x: f32, y: f32| AnnotationItem {
            id,
            page: 1,
            polygon: vec![
                Point { x, y },
                Point { x: x + 30.0, y },
                Point {
                    x: x + 30.0,
                    y: y + 12.0,
                },
                Point { x, y: y + 12.0 },
            ],
            raw_text: Some("10".to_owned()),
            kind: Kind::Length,
            nominal: Some(10.0),
            tolerance: None,
            thread_pitch: None,
            chamfer_angle_deg: None,
            detection_confidence: Some(0.95),
            recognition_confidence: Some(0.95),
            auto_gauge: Some("V.C".to_owned()),
            gauge: Some("V.C".to_owned()),
            matched_by: MatchedBy::ToleranceRule,
            applied_tolerance_plus_minus: None,
            status: InspectionStatus::Auto,
            review_reasons: vec![],
            manual_override: false,
            inspector_note: None,
        };

        let empty = PageRevealAnim::from_items(&[], 10.0);
        assert_eq!(empty.total_count(), 0);
        assert!(empty.is_finished(10.0));

        // ID 1 is below ID 2, ID 3 is right of ID 2 -> reveal order must be [2, 3, 1].
        let items = [
            make_item(1, 20.0, 200.0),
            make_item(2, 10.0, 12.0),
            make_item(3, 120.0, 18.0),
        ];
        let anim = PageRevealAnim::from_items(&items, 10.0);
        assert_eq!(anim.total_count(), 3);
        assert_eq!(anim.revealed_count(10.0), 1);
        assert!(anim.item_progress(2, 10.0).is_some());
        assert!(anim.item_progress(1, 10.0).is_none());
        assert!(!anim.is_finished(10.0));

        assert_eq!(anim.revealed_count(15.0), 3);
        assert_eq!(anim.item_progress(1, 15.0), Some(1.0));
        assert!(anim.is_finished(15.0));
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
}
