//! Commercial CAD workbench color palette, light/dark themes, and spacing defaults.
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};
use fastocr_render::{InspectionStatus, gauge_rgb};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub mode: ThemeMode,
    pub canvas_bg: Color32,
    pub panel_bg: Color32,
    pub card_bg: Color32,
    pub card_hover: Color32,
    pub border: Color32,
    pub surface_subtle: Color32,
    pub dim_overlay: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_bg: Color32,
    pub accent_text: Color32,
    pub auto: Color32,
    pub auto_bg: Color32,
    pub review: Color32,
    pub review_bg: Color32,
    pub confirmed: Color32,
    pub confirmed_bg: Color32,
    pub selected: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                mode,
                canvas_bg: Color32::from_rgb(220, 227, 236),
                panel_bg: Color32::from_rgb(247, 249, 252),
                card_bg: Color32::from_rgb(255, 255, 255),
                card_hover: Color32::from_rgb(237, 244, 252),
                border: Color32::from_rgb(205, 215, 228),
                surface_subtle: Color32::from_rgb(238, 243, 249),
                dim_overlay: Color32::from_rgba_unmultiplied(15, 23, 42, 72),
                text: Color32::from_rgb(22, 32, 46),
                muted: Color32::from_rgb(91, 103, 122),
                accent: Color32::from_rgb(15, 82, 152),
                accent_bg: Color32::from_rgb(226, 240, 253),
                accent_text: Color32::WHITE,
                auto: Color32::from_rgb(0, 114, 178),
                auto_bg: Color32::from_rgb(227, 242, 250),
                review: Color32::from_rgb(213, 94, 0),
                review_bg: Color32::from_rgb(253, 240, 230),
                confirmed: Color32::from_rgb(0, 158, 115),
                confirmed_bg: Color32::from_rgb(227, 247, 241),
                selected: Color32::from_rgb(245, 158, 11),
                danger: Color32::from_rgb(200, 30, 30),
                danger_bg: Color32::from_rgb(253, 236, 236),
            },
            ThemeMode::Dark => Self {
                mode,
                canvas_bg: Color32::from_rgb(15, 20, 27),
                panel_bg: Color32::from_rgb(22, 29, 39),
                card_bg: Color32::from_rgb(30, 39, 54),
                card_hover: Color32::from_rgb(39, 51, 69),
                border: Color32::from_rgb(51, 65, 85),
                surface_subtle: Color32::from_rgb(20, 27, 37),
                dim_overlay: Color32::from_rgba_unmultiplied(5, 9, 15, 120),
                text: Color32::from_rgb(236, 242, 248),
                muted: Color32::from_rgb(154, 168, 188),
                accent: Color32::from_rgb(56, 189, 248),
                accent_bg: Color32::from_rgb(18, 49, 74),
                accent_text: Color32::from_rgb(11, 18, 27),
                auto: Color32::from_rgb(56, 163, 224),
                auto_bg: Color32::from_rgb(22, 50, 70),
                review: Color32::from_rgb(240, 138, 56),
                review_bg: Color32::from_rgb(64, 38, 20),
                confirmed: Color32::from_rgb(46, 196, 154),
                confirmed_bg: Color32::from_rgb(18, 56, 46),
                selected: Color32::from_rgb(251, 191, 36),
                danger: Color32::from_rgb(248, 113, 113),
                danger_bg: Color32::from_rgb(63, 27, 27),
            },
        }
    }

    pub fn status_fg(&self, status: InspectionStatus) -> Color32 {
        match status {
            InspectionStatus::Auto => self.auto,
            InspectionStatus::NeedsReview => self.review,
            InspectionStatus::Confirmed => self.confirmed,
        }
    }

    pub fn status_bg(&self, status: InspectionStatus) -> Color32 {
        match status {
            InspectionStatus::Auto => self.auto_bg,
            InspectionStatus::NeedsReview => self.review_bg,
            InspectionStatus::Confirmed => self.confirmed_bg,
        }
    }

    pub fn gauge_color(&self, gauge: Option<&str>) -> Color32 {
        let [r, g, b] = gauge_rgb(gauge);
        Color32::from_rgb(r, g, b)
    }

    pub fn gauge_soft_bg(&self, gauge: Option<&str>) -> Color32 {
        let fg = self.gauge_color(gauge);
        let base = self.card_bg;
        let weight = match self.mode {
            ThemeMode::Light => 0.14_f32,
            ThemeMode::Dark => 0.25_f32,
        };
        let blend = |a: u8, b: u8| -> u8 {
            ((f32::from(a) * weight + f32::from(b) * (1.0 - weight))
                .round()
                .clamp(0.0, 255.0)) as u8
        };
        Color32::from_rgb(
            blend(fg.r(), base.r()),
            blend(fg.g(), base.g()),
            blend(fg.b(), base.b()),
        )
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let pal = Palette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Light => Visuals::light(),
        ThemeMode::Dark => Visuals::dark(),
    };

    visuals.panel_fill = pal.panel_bg;
    visuals.window_fill = pal.card_bg;
    visuals.extreme_bg_color = pal.card_bg;
    visuals.faint_bg_color = pal.card_hover;
    visuals.override_text_color = Some(pal.text);
    visuals.selection.bg_fill = pal.accent_bg;
    visuals.selection.stroke = Stroke::new(1.2, pal.accent);

    visuals.widgets.noninteractive.bg_fill = pal.card_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);
    visuals.widgets.inactive.bg_fill = pal.card_bg;
    visuals.widgets.inactive.weak_bg_fill = pal.card_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = pal.card_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.2, pal.accent);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = pal.accent_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.4, pal.accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, pal.border);

    let egui_theme = match mode {
        ThemeMode::Light => egui::Theme::Light,
        ThemeMode::Dark => egui::Theme::Dark,
    };
    let mut style = (*ctx.style_of(egui_theme)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(14);
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(17.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );

    ctx.set_theme(egui_theme);
    ctx.set_style_of(egui_theme, style);
}
