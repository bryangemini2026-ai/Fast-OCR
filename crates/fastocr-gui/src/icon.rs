//! Programmatically rasterized 64x64 industrial caliper window icon.
use eframe::egui::IconData;

pub fn build_app_icon() -> IconData {
    const SIZE: u32 = 64;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let coverage = rounded_rect_coverage(fx, fy, 2.0, 2.0, 62.0, 62.0, 13.0);
            if coverage <= 0.0 {
                continue;
            }

            let t = (fx + fy) / 128.0;
            let mut r = 15.0 * (1.0 - t) + 10.0 * t;
            let mut g = 76.0 * (1.0 - t) + 48.0 * t;
            let mut b = 129.0 * (1.0 - t) + 84.0 * t;

            // Subtle inner precision ring border
            let inner = rounded_rect_coverage(fx, fy, 4.0, 4.0, 60.0, 60.0, 11.0);
            if coverage - inner > 0.15 && fy < 26.0 {
                r += 24.0;
                g += 48.0;
                b += 68.0;
            }

            // Vernier caliper vertical beam & top/sliding jaws in crisp white
            let on_beam = (16.5..=23.5).contains(&fx) && (12.0..=52.0).contains(&fy);
            let on_top_jaw = (16.5..=46.0).contains(&fx)
                && (12.0..=19.5).contains(&fy)
                && (fx <= 36.0 || fy <= 19.5 - (fx - 36.0) * 0.55);
            let on_slider = (16.5..=44.0).contains(&fx)
                && (28.0..=35.5).contains(&fy)
                && (fx <= 34.0 || fy <= 35.5 - (fx - 34.0) * 0.55);
            let on_clamp = (13.0..=17.0).contains(&fx) && (29.0..=34.5).contains(&fy);

            if on_beam || on_top_jaw || on_slider || on_clamp {
                r = 248.0;
                g = 250.0;
                b = 252.0;
            }

            // Cyan precision graduation marks along the right edge of the scale
            let on_tick = (31.0..=48.0).contains(&fx)
                && ((39.5..=41.5).contains(&fy)
                    || ((44.5..=46.5).contains(&fy) && fx <= 43.0)
                    || (49.5..=51.5).contains(&fy));
            if on_tick {
                r = 56.0;
                g = 189.0;
                b = 248.0;
            }

            let idx = ((y * SIZE + x) * 4) as usize;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (coverage * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}

fn rounded_rect_coverage(
    x: f32,
    y: f32,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    radius: f32,
) -> f32 {
    let cx = x.clamp(min_x + radius, max_x - radius);
    let cy = y.clamp(min_y + radius, max_y - radius);
    let dist = if x >= min_x + radius && x <= max_x - radius {
        (y - cy).abs()
    } else if y >= min_y + radius && y <= max_y - radius {
        (x - cx).abs()
    } else {
        ((x - cx).powi(2) + (y - cy).powi(2)).sqrt()
    };

    if x >= min_x && x <= max_x && y >= min_y && y <= max_y {
        if (x < min_x + radius || x > max_x - radius) && (y < min_y + radius || y > max_y - radius)
        {
            (radius + 0.7 - dist).clamp(0.0, 1.0)
        } else {
            1.0
        }
    } else {
        0.0
    }
}
