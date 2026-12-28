//! Pure domain logic for user-defined exclusion rectangles and inspection numbering.
use std::collections::{BTreeMap, HashSet};

use eframe::egui::{Pos2, Rect, Vec2};
use fastocr_parse::ExclusionZone;
use fastocr_render::{NumberingOverlayItem, NumberingStyle};

/// User-drawn rectangular region excluded from OCR detection / marking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserExclusionRect {
    pub id: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl UserExclusionRect {
    pub fn normalized(self) -> Self {
        Self {
            id: self.id,
            x0: self.x0.min(self.x1),
            y0: self.y0.min(self.y1),
            x1: self.x0.max(self.x1),
            y1: self.y0.max(self.y1),
        }
    }

    pub fn width(self) -> f32 {
        (self.x1 - self.x0).abs()
    }

    pub fn height(self) -> f32 {
        (self.y1 - self.y0).abs()
    }

    pub fn as_tuple(self) -> (f32, f32, f32, f32) {
        let n = self.normalized();
        (n.x0, n.y0, n.x1, n.y1)
    }

    pub fn to_exclusion_zone(self) -> ExclusionZone {
        let n = self.normalized();
        ExclusionZone {
            x0: n.x0,
            y0: n.y0,
            x1: n.x1,
            y1: n.y1,
        }
    }

    pub fn from_norm(id: usize, norm: (f32, f32, f32, f32), img_w: f32, img_h: f32) -> Self {
        let w = img_w.max(1.0);
        let h = img_h.max(1.0);
        let (nx0, ny0, nx1, ny1) = (
            norm.0.clamp(0.0, 1.0),
            norm.1.clamp(0.0, 1.0),
            norm.2.clamp(0.0, 1.0),
            norm.3.clamp(0.0, 1.0),
        );
        Self {
            id,
            x0: nx0.min(nx1) * w,
            y0: ny0.min(ny1) * h,
            x1: nx0.max(nx1) * w,
            y1: ny0.max(ny1) * h,
        }
    }

    pub fn to_norm(self, img_w: f32, img_h: f32) -> (f32, f32, f32, f32) {
        let w = img_w.max(1.0);
        let h = img_h.max(1.0);
        let n = self.normalized();
        (
            (n.x0 / w).clamp(0.0, 1.0),
            (n.y0 / h).clamp(0.0, 1.0),
            (n.x1 / w).clamp(0.0, 1.0),
            (n.y1 / h).clamp(0.0, 1.0),
        )
    }
}

/// Interactive drag handle for moving or resizing an exclusion zone on all edges/corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RectDragHandle {
    Move,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Hit-test 4 corners first, then 4 edges, then interior move area.
pub fn hit_test_exclusion_handle(
    pos: Pos2,
    screen_rect: Rect,
    handle_radius: f32,
) -> Option<RectDragHandle> {
    if !pos.x.is_finite() || !pos.y.is_finite() || !screen_rect.is_positive() {
        return None;
    }
    let r = handle_radius.max(5.0);
    let corners = [
        (screen_rect.left_top(), RectDragHandle::TopLeft),
        (screen_rect.right_top(), RectDragHandle::TopRight),
        (screen_rect.left_bottom(), RectDragHandle::BottomLeft),
        (screen_rect.right_bottom(), RectDragHandle::BottomRight),
    ];
    for (pt, handle) in corners {
        if pos.distance(pt) <= r {
            return Some(handle);
        }
    }
    let in_x = pos.x >= screen_rect.min.x - r && pos.x <= screen_rect.max.x + r;
    let in_y = pos.y >= screen_rect.min.y - r && pos.y <= screen_rect.max.y + r;
    if in_x && (pos.y - screen_rect.min.y).abs() <= r {
        return Some(RectDragHandle::Top);
    }
    if in_x && (pos.y - screen_rect.max.y).abs() <= r {
        return Some(RectDragHandle::Bottom);
    }
    if in_y && (pos.x - screen_rect.min.x).abs() <= r {
        return Some(RectDragHandle::Left);
    }
    if in_y && (pos.x - screen_rect.max.x).abs() <= r {
        return Some(RectDragHandle::Right);
    }
    if screen_rect.contains(pos) {
        return Some(RectDragHandle::Move);
    }
    None
}

/// Apply an image-space drag delta to `orig = (x0, y0, x1, y1)` clamped within `[0, img_dims]`.
pub fn apply_exclusion_drag(
    orig: (f32, f32, f32, f32),
    handle: RectDragHandle,
    delta_img: Vec2,
    img_dims: (f32, f32),
    min_size: f32,
) -> (f32, f32, f32, f32) {
    let img_w = img_dims.0.max(1.0);
    let img_h = img_dims.1.max(1.0);
    let min_w = min_size.max(8.0).min(img_w);
    let min_h = min_size.max(8.0).min(img_h);
    let (mut x0, mut y0, mut x1, mut y1) = (
        orig.0.min(orig.2),
        orig.1.min(orig.3),
        orig.0.max(orig.2),
        orig.1.max(orig.3),
    );
    match handle {
        RectDragHandle::Move => {
            let w = (x1 - x0).clamp(min_w, img_w);
            let h = (y1 - y0).clamp(min_h, img_h);
            x0 = (x0 + delta_img.x).clamp(0.0, (img_w - w).max(0.0));
            y0 = (y0 + delta_img.y).clamp(0.0, (img_h - h).max(0.0));
            x1 = x0 + w;
            y1 = y0 + h;
        }
        RectDragHandle::Left => {
            x0 = (x0 + delta_img.x).clamp(0.0, (x1 - min_w).max(0.0));
        }
        RectDragHandle::Right => {
            x1 = (x1 + delta_img.x).clamp((x0 + min_w).min(img_w), img_w);
        }
        RectDragHandle::Top => {
            y0 = (y0 + delta_img.y).clamp(0.0, (y1 - min_h).max(0.0));
        }
        RectDragHandle::Bottom => {
            y1 = (y1 + delta_img.y).clamp((y0 + min_h).min(img_h), img_h);
        }
        RectDragHandle::TopLeft => {
            x0 = (x0 + delta_img.x).clamp(0.0, (x1 - min_w).max(0.0));
            y0 = (y0 + delta_img.y).clamp(0.0, (y1 - min_h).max(0.0));
        }
        RectDragHandle::TopRight => {
            x1 = (x1 + delta_img.x).clamp((x0 + min_w).min(img_w), img_w);
            y0 = (y0 + delta_img.y).clamp(0.0, (y1 - min_h).max(0.0));
        }
        RectDragHandle::BottomLeft => {
            x0 = (x0 + delta_img.x).clamp(0.0, (x1 - min_w).max(0.0));
            y1 = (y1 + delta_img.y).clamp((y0 + min_h).min(img_h), img_h);
        }
        RectDragHandle::BottomRight => {
            x1 = (x1 + delta_img.x).clamp((x0 + min_w).min(img_w), img_w);
            y1 = (y1 + delta_img.y).clamp((y0 + min_h).min(img_h), img_h);
        }
    }
    (x0, y0, x1, y1)
}

/// Single inspection numbering item stored on the separate Numbering tab layer.
#[derive(Debug, Clone, PartialEq)]
pub struct NumberingItem {
    pub id: usize,
    pub x: f32,
    pub y: f32,
    pub box_rect: Option<(f32, f32, f32, f32)>,
    pub anchor: Option<(f32, f32)>,
    pub number: Option<u32>,
    pub style: NumberingStyle,
    pub custom_color: Option<[u8; 3]>,
    pub group: Option<String>,
}

impl NumberingItem {
    pub fn to_overlay_item(
        &self,
        is_duplicate: bool,
        resolved_text_rgb: [u8; 3],
        resolved_border_rgb: [u8; 3],
    ) -> NumberingOverlayItem {
        NumberingOverlayItem {
            x: self.x,
            y: self.y,
            box_rect: self.box_rect,
            anchor: self.anchor,
            number: self.number,
            style: self.style,
            is_duplicate,
            text_rgb: Some(resolved_text_rgb),
            border_rgb: Some(resolved_border_rgb),
            group: self.group.clone(),
        }
    }
}

/// Default numbering group presets with distinct high-contrast colors.
pub fn default_numbering_groups() -> BTreeMap<String, [u8; 3]> {
    let mut map = BTreeMap::new();
    map.insert("그룹 A".to_owned(), [29, 78, 216]);
    map.insert("그룹 B".to_owned(), [21, 128, 61]);
    map.insert("그룹 C".to_owned(), [217, 119, 6]);
    map.insert("그룹 D".to_owned(), [126, 34, 206]);
    map
}

/// Resolve display/export RGB color: item custom color > group color > default color.
pub fn resolve_numbering_color(
    item: &NumberingItem,
    groups: &BTreeMap<String, [u8; 3]>,
    default_rgb: [u8; 3],
) -> [u8; 3] {
    if let Some(rgb) = item.custom_color {
        return rgb;
    }
    if let Some(group_name) = item.group.as_deref()
        && let Some(&rgb) = groups.get(group_name)
    {
        return rgb;
    }
    default_rgb
}

pub fn apply_numbering_color_to_ids(
    items: &mut [NumberingItem],
    ids: &HashSet<usize>,
    color: Option<[u8; 3]>,
) -> usize {
    let mut changed = 0usize;
    for item in items {
        if ids.contains(&item.id) && item.custom_color != color {
            item.custom_color = color;
            changed += 1;
        }
    }
    changed
}

pub fn apply_numbering_group_to_ids(
    items: &mut [NumberingItem],
    ids: &HashSet<usize>,
    group: Option<String>,
) -> usize {
    let normalized = group.map(|g| g.trim().to_owned()).filter(|g| !g.is_empty());
    let mut changed = 0usize;
    for item in items {
        if ids.contains(&item.id) && item.group != normalized {
            item.group = normalized.clone();
            changed += 1;
        }
    }
    changed
}

pub fn apply_numbering_style_to_ids(
    items: &mut [NumberingItem],
    ids: &HashSet<usize>,
    style: NumberingStyle,
) -> usize {
    let mut changed = 0usize;
    for item in items {
        if ids.contains(&item.id) && item.style != style {
            item.style = style;
            changed += 1;
        }
    }
    changed
}

/// Validation report for a page's numbering sequence (duplicates, missing gaps, empty slots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingValidation {
    pub total_items: usize,
    pub numbered_count: usize,
    pub empty_count: usize,
    pub min_number: Option<u32>,
    pub max_number: Option<u32>,
    pub duplicates: Vec<u32>,
    pub missing: Vec<u32>,
}

impl NumberingValidation {
    pub fn is_ok(&self) -> bool {
        self.duplicates.is_empty() && self.missing.is_empty() && self.empty_count == 0
    }
}

/// Scale a user-facing numbering font size setting (`8..=72`) into image pixels so 300 DPI and 600 DPI drawings match.
pub fn numbering_image_font_px(font_size_setting: f32, img_h: f32) -> f32 {
    let base = if font_size_setting.is_finite() {
        font_size_setting.clamp(8.0, 72.0)
    } else {
        24.0
    };
    let scale = (img_h.max(1.0) / 1400.0).clamp(0.8, 5.0);
    (base * scale).clamp(12.0, 240.0)
}

/// Assign sequential numbers starting at `start_num`, beginning from the candidate closest to top-left `(0, 0)`
/// and greedily advancing to the nearest unvisited candidate.
/// Returns the last assigned number, or `None` if no candidates matched.
pub fn assign_sequential_nearest_from_top_left(
    items: &mut [NumberingItem],
    start_num: u32,
    only_empty: bool,
) -> Option<u32> {
    let mut remaining: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, it)| (!only_empty || it.number.is_none()).then_some(idx))
        .collect();
    if remaining.is_empty() {
        return None;
    }

    let first_pos = remaining
        .iter()
        .enumerate()
        .min_by(|&(_, &ia), &(_, &ib)| {
            let a = &items[ia];
            let b = &items[ib];
            let score_a = a.x.max(0.0) + a.y.max(0.0);
            let score_b = b.x.max(0.0) + b.y.max(0.0);
            score_a
                .total_cmp(&score_b)
                .then_with(|| a.y.total_cmp(&b.y))
                .then_with(|| a.x.total_cmp(&b.x))
        })
        .map(|(pos, _)| pos)?;

    let mut cur_idx = remaining.swap_remove(first_pos);
    let mut next_num = start_num.max(1);
    items[cur_idx].number = Some(next_num);
    let mut last_assigned = next_num;

    while !remaining.is_empty() {
        let cx = items[cur_idx].x;
        let cy = items[cur_idx].y;
        let Some((best_pos, _)) = remaining.iter().enumerate().min_by(|&(_, &ia), &(_, &ib)| {
            let a = &items[ia];
            let b = &items[ib];
            let da = (a.x - cx) * (a.x - cx) + (a.y - cy) * (a.y - cy);
            let db = (b.x - cx) * (b.x - cx) + (b.y - cy) * (b.y - cy);
            da.total_cmp(&db)
                .then_with(|| a.y.total_cmp(&b.y))
                .then_with(|| a.x.total_cmp(&b.x))
        }) else {
            break;
        };
        cur_idx = remaining.swap_remove(best_pos);
        next_num = next_num.saturating_add(1);
        items[cur_idx].number = Some(next_num);
        last_assigned = next_num;
    }

    Some(last_assigned)
}

/// Detect duplicate numbers, missing numbers in `[range_start..=max_num]`, and empty cleared boxes.
pub fn verify_numbering(items: &[NumberingItem], expected_start: u32) -> NumberingValidation {
    let mut counts: BTreeMap<u32, usize> = BTreeMap::new();
    let mut empty_count = 0usize;
    let mut numbered_count = 0usize;
    for item in items {
        match item.number {
            Some(n) => {
                numbered_count += 1;
                *counts.entry(n).or_insert(0) += 1;
            }
            None => {
                empty_count += 1;
            }
        }
    }
    let duplicates: Vec<u32> = counts
        .iter()
        .filter_map(|(&n, &c)| (c >= 2).then_some(n))
        .collect();
    let min_number = counts.keys().next().copied();
    let max_number = counts.keys().next_back().copied();
    let mut missing = Vec::new();
    if let (Some(min_n), Some(max_n)) = (min_number, max_number) {
        let start = expected_start.max(1);
        let range_start = if start <= max_n {
            min_n.min(start)
        } else {
            min_n
        };
        if max_n.saturating_sub(range_start) <= 10_000 {
            for n in range_start..=max_n {
                if !counts.contains_key(&n) {
                    missing.push(n);
                }
            }
        }
    }
    NumberingValidation {
        total_items: items.len(),
        numbered_count,
        empty_count,
        min_number,
        max_number,
        duplicates,
        missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusion_handle_hit_test_covers_corners_edges_and_move() {
        let rect = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(300.0, 200.0));
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(100.0, 100.0), rect, 8.0),
            Some(RectDragHandle::TopLeft)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(300.0, 100.0), rect, 8.0),
            Some(RectDragHandle::TopRight)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(100.0, 200.0), rect, 8.0),
            Some(RectDragHandle::BottomLeft)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(300.0, 200.0), rect, 8.0),
            Some(RectDragHandle::BottomRight)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(200.0, 100.0), rect, 8.0),
            Some(RectDragHandle::Top)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(200.0, 200.0), rect, 8.0),
            Some(RectDragHandle::Bottom)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(100.0, 150.0), rect, 8.0),
            Some(RectDragHandle::Left)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(300.0, 150.0), rect, 8.0),
            Some(RectDragHandle::Right)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(200.0, 150.0), rect, 8.0),
            Some(RectDragHandle::Move)
        );
        assert_eq!(
            hit_test_exclusion_handle(Pos2::new(400.0, 400.0), rect, 8.0),
            None
        );
    }

    #[test]
    fn apply_exclusion_drag_moves_resizes_and_clamps_within_bounds() {
        let orig = (100.0, 100.0, 300.0, 200.0);
        let moved = apply_exclusion_drag(
            orig,
            RectDragHandle::Move,
            Vec2::new(800.0, -500.0),
            (500.0, 400.0),
            20.0,
        );
        assert_eq!(moved, (300.0, 0.0, 500.0, 100.0));

        let resized_l = apply_exclusion_drag(
            orig,
            RectDragHandle::Left,
            Vec2::new(500.0, 0.0),
            (500.0, 400.0),
            20.0,
        );
        assert_eq!(resized_l, (280.0, 100.0, 300.0, 200.0));

        let resized_br = apply_exclusion_drag(
            orig,
            RectDragHandle::BottomRight,
            Vec2::new(40.0, 50.0),
            (500.0, 400.0),
            20.0,
        );
        assert_eq!(resized_br, (100.0, 100.0, 340.0, 250.0));
    }

    #[test]
    fn sequential_fill_orders_top_left_then_nearest_and_respects_only_empty() {
        let mk = |id, x, y, number| NumberingItem {
            id,
            x,
            y,
            box_rect: None,
            anchor: None,
            number,
            style: NumberingStyle::BoxedTransparent,
            custom_color: None,
            group: None,
        };
        let mut items = vec![
            mk(1, 500.0, 500.0, None),
            mk(2, 100.0, 100.0, None),
            mk(3, 180.0, 110.0, None),
            mk(4, 210.0, 200.0, None),
        ];
        assert_eq!(
            assign_sequential_nearest_from_top_left(&mut items, 10, false),
            Some(13)
        );
        assert_eq!(items[1].number, Some(10));
        assert_eq!(items[2].number, Some(11));
        assert_eq!(items[3].number, Some(12));
        assert_eq!(items[0].number, Some(13));

        // only_empty preserves existing numbers
        items[0].number = None;
        assert_eq!(
            assign_sequential_nearest_from_top_left(&mut items, 50, true),
            Some(50)
        );
        assert_eq!(items[1].number, Some(10));
        assert_eq!(items[0].number, Some(50));
    }

    #[test]
    fn verify_numbering_detects_duplicates_missing_and_empty_slots() {
        let mk = |id, number| NumberingItem {
            id,
            x: 0.0,
            y: 0.0,
            box_rect: None,
            anchor: None,
            number,
            style: NumberingStyle::PlainNoBackground,
            custom_color: None,
            group: None,
        };
        let ok = verify_numbering(&[mk(1, Some(1)), mk(2, Some(2)), mk(3, Some(3))], 1);
        assert!(ok.is_ok());

        let bad = verify_numbering(
            &[mk(1, Some(2)), mk(2, Some(2)), mk(3, Some(5)), mk(4, None)],
            1,
        );
        assert!(!bad.is_ok());
        assert_eq!(bad.duplicates, vec![2]);
        assert_eq!(bad.missing, vec![1, 3, 4]);
        assert_eq!(bad.empty_count, 1);
        assert_eq!(bad.numbered_count, 3);
    }

    #[test]
    fn color_precedence_and_batch_group_style_helpers_work() {
        let groups = default_numbering_groups();
        let default_rgb = [10, 20, 30];
        let mut items = vec![
            NumberingItem {
                id: 1,
                x: 10.0,
                y: 20.0,
                box_rect: None,
                anchor: None,
                number: Some(1),
                style: NumberingStyle::PlainNoBackground,
                custom_color: None,
                group: None,
            },
            NumberingItem {
                id: 2,
                x: 30.0,
                y: 40.0,
                box_rect: None,
                anchor: None,
                number: Some(2),
                style: NumberingStyle::BoxedTransparent,
                custom_color: None,
                group: None,
            },
        ];

        assert_eq!(
            resolve_numbering_color(&items[0], &groups, default_rgb),
            default_rgb
        );

        let ids: HashSet<usize> = [1, 2].into_iter().collect();
        assert_eq!(
            apply_numbering_group_to_ids(&mut items, &ids, Some("그룹 A".to_owned())),
            2
        );
        assert_eq!(
            resolve_numbering_color(&items[0], &groups, default_rgb),
            groups["그룹 A"]
        );

        let only_one: HashSet<usize> = [1].into_iter().collect();
        assert_eq!(
            apply_numbering_color_to_ids(&mut items, &only_one, Some([222, 33, 44])),
            1
        );
        // Custom color overrides group color; item 2 keeps group color.
        assert_eq!(
            resolve_numbering_color(&items[0], &groups, default_rgb),
            [222, 33, 44]
        );
        assert_eq!(
            resolve_numbering_color(&items[1], &groups, default_rgb),
            groups["그룹 A"]
        );

        assert_eq!(
            apply_numbering_style_to_ids(&mut items, &ids, NumberingStyle::CircleTransparent),
            2
        );
        let overlay = items[0].to_overlay_item(false, [222, 33, 44], [0, 0, 0]);
        assert_eq!(overlay.style, NumberingStyle::CircleTransparent);
        assert_eq!(overlay.text_rgb, Some([222, 33, 44]));
        assert_eq!(overlay.border_rgb, Some([0, 0, 0]));
        assert_eq!(overlay.group.as_deref(), Some("그룹 A"));
    }
}
