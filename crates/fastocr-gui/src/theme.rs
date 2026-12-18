//! Native Windows CAD workstation color palette, light/dark themes, and spacing defaults.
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
                canvas_bg: Color32::from_rgb(214, 219, 226),
                panel_bg: Color32::from_rgb(243, 243, 243),
                card_bg: Color32::from_rgb(255, 255, 255),
                card_hover: Color32::from_rgb(233, 238, 244),
                border: Color32::from_rgb(209, 213, 219),
                surface_subtle: Color32::from_rgb(235, 237, 240),
                dim_overlay: Color32::from_rgba_unmultiplied(18, 22, 28, 72),
                text: Color32::from_rgb(31, 35, 40),
                muted: Color32::from_rgb(87, 96, 106),
                accent: Color32::from_rgb(0, 95, 184),
                accent_bg: Color32::from_rgb(229, 241, 251),
                accent_text: Color32::WHITE,
                auto: Color32::from_rgb(0, 99, 177),
                auto_bg: Color32::from_rgb(230, 241, 250),
                review: Color32::from_rgb(194, 89, 0),
                review_bg: Color32::from_rgb(252, 240, 228),
                confirmed: Color32::from_rgb(16, 124, 65),
                confirmed_bg: Color32::from_rgb(230, 244, 236),
                selected: Color32::from_rgb(217, 119, 6),
                danger: Color32::from_rgb(196, 43, 28),
                danger_bg: Color32::from_rgb(252, 235, 233),
            },
            ThemeMode::Dark => Self {
                mode,
                canvas_bg: Color32::from_rgb(30, 30, 30),
                panel_bg: Color32::from_rgb(37, 37, 38),
                card_bg: Color32::from_rgb(45, 45, 48),
                card_hover: Color32::from_rgb(56, 56, 61),
                border: Color32::from_rgb(62, 62, 66),
                surface_subtle: Color32::from_rgb(51, 51, 55),
                dim_overlay: Color32::from_rgba_unmultiplied(0, 0, 0, 125),
                text: Color32::from_rgb(228, 228, 228),
                muted: Color32::from_rgb(160, 160, 164),
                accent: Color32::from_rgb(14, 99, 156),
                accent_bg: Color32::from_rgb(38, 79, 120),
                accent_text: Color32::WHITE,
                auto: Color32::from_rgb(78, 168, 222),
                auto_bg: Color32::from_rgb(28, 52, 70),
                review: Color32::from_rgb(224, 134, 62),
                review_bg: Color32::from_rgb(66, 44, 26),
                confirmed: Color32::from_rgb(62, 180, 118),
                confirmed_bg: Color32::from_rgb(26, 56, 40),
                selected: Color32::from_rgb(235, 179, 44),
                danger: Color32::from_rgb(229, 98, 88),
                danger_bg: Color32::from_rgb(68, 30, 28),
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
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(3);
    visuals.widgets.inactive.bg_fill = pal.card_bg;
    visuals.widgets.inactive.weak_bg_fill = pal.card_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(3);
    visuals.widgets.hovered.bg_fill = pal.card_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.accent);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(3);
    visuals.widgets.active.bg_fill = pal.accent_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2, pal.accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(3);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.window_stroke = Stroke::new(1.0, pal.border);

    let egui_theme = match mode {
        ThemeMode::Light => egui::Theme::Light,
        ThemeMode::Dark => egui::Theme::Dark,
    };
    let mut style = (*ctx.style_of(egui_theme)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(12);
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(15.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(12.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0, FontFamily::Monospace),
    );

    ctx.set_theme(egui_theme);
    ctx.set_style_of(egui_theme, style);
}
