use std::{
    env,
    path::{Path, PathBuf},
};

use fastocr_parse::{Kind, Tolerance, parse_dimension};
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, CSV_HEADERS, DocumentAnnotation, FontFace, InspectionStatus,
    PageAnnotation, Point, RenderError, RenderOptions, SCHEMA_VERSION, gauge_rgb,
    render_page_overlay, write_csv,
};
use fastocr_rules::{Decision, DecisionReason, MatchedBy, ReviewStatus};
use image::{Rgb, RgbImage};

fn load_test_font() -> FontFace {
    match FontFace::load_system_malgun() {
        Ok(font) => font,
        Err(RenderError::FontNotFound(_)) => {
            let windir = env::var_os("WINDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            for candidate in ["arial.ttf", "segoeui.ttf", "tahoma.ttf"] {
                let path = windir.join("Fonts").join(candidate);
                if let Ok(font) = FontFace::from_file(&path) {
                    return font;
                }
            }
            panic!("no Windows system font found for render tests");
        }
        Err(err) => panic!("failed to load system font: {err}"),
    }
}

fn rect_poly(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Point> {
    vec![
        Point { x: x0, y: y0 },
        Point { x: x1, y: y0 },
        Point { x: x1, y: y1 },
        Point { x: x0, y: y1 },
    ]
}

#[allow(clippy::too_many_arguments)]
fn sample_item(
    id: usize,
    page: usize,
    poly: Vec<Point>,
    raw_text: Option<&str>,
    det: Option<f32>,
    rec: Option<f32>,
    gauge: Option<&str>,
    matched_by: MatchedBy,
    applied_tol: Option<f64>,
    status: ReviewStatus,
    reasons: Vec<DecisionReason>,
) -> AnnotationItem {
    let parsed = parse_dimension(raw_text, det, rec);
    let decision = Decision {
        gauge: gauge.map(str::to_owned),
        matched_by,
        applied_tolerance_plus_minus: applied_tol,
        status,
        review_reasons: reasons,
    };
    AnnotationItem::from_evaluated(
        id,
        page,
        poly,
        raw_text.map(str::to_owned),
        det,
        rec,
        &parsed,
        &decision,
    )
}

#[test]
fn missing_font_returns_font_not_found() {
    let missing = Path::new("definitely_missing_fastocr_font_12345.ttf");
    let err = FontFace::from_file(missing).unwrap_err();
    assert!(matches!(err, RenderError::FontNotFound(_)));
}

#[test]
fn overlay_renders_korean_badges_and_handles_edge_polygons() {
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(900, 600, Rgb([255, 255, 255]));

    let mut confirmed = sample_item(
        3,
        1,
        rect_poly(520.0, 220.0, 620.0, 250.0),
        Some("45°"),
        Some(0.95),
        Some(0.98),
        Some("3차원"),
        MatchedBy::KindRule,
        None,
        ReviewStatus::Auto,
        vec![],
    );
    confirmed.status = InspectionStatus::Confirmed;

    let items = vec![
        sample_item(
            1,
            1,
            rect_poly(80.0, 100.0, 200.0, 130.0),
            Some("400.0"),
            Some(0.97),
            Some(0.99),
            Some("줄자"),
            MatchedBy::LargeGeneralTolerance,
            None,
            ReviewStatus::Auto,
            vec![],
        ),
        sample_item(
            2,
            1,
            rect_poly(280.0, 100.0, 420.0, 130.0),
            Some("±0.2"),
            Some(0.92),
            Some(0.95),
            None,
            MatchedBy::Unmatched,
            None,
            ReviewStatus::NeedsReview,
            vec![],
        ),
        confirmed,
        // Edge cases: empty polygon, NaN coordinates, out-of-bounds box
        sample_item(
            4,
            1,
            vec![],
            Some("R5"),
            Some(0.95),
            Some(0.96),
            Some("R.G"),
            MatchedBy::KindRule,
            None,
            ReviewStatus::Auto,
            vec![],
        ),
        sample_item(
            5,
            1,
            vec![
                Point {
                    x: f32::NAN,
                    y: 10.0,
                },
                Point { x: 10.0, y: 10.0 },
            ],
            Some("C2"),
            Some(0.95),
            Some(0.96),
            Some("C.G"),
            MatchedBy::KindRule,
            None,
            ReviewStatus::Auto,
            vec![],
        ),
        sample_item(
            6,
            1,
            rect_poly(-20.0, -10.0, 40.0, 20.0),
            Some("60.0"),
            Some(0.95),
            Some(0.95),
            Some("V.C"),
            MatchedBy::DefaultGeneralToleranceRule,
            Some(0.2),
            ReviewStatus::Auto,
            vec![],
        ),
    ];

    let rendered = render_page_overlay(&canvas, &items, &font, &RenderOptions::default());
    assert_eq!(rendered.dimensions(), canvas.dimensions());

    let tape_rgb = gauge_rgb(Some("줄자"));
    let cmm_rgb = gauge_rgb(Some("3차원"));
    let vc_rgb = gauge_rgb(Some("V.C"));
    let none_rgb = gauge_rgb(None);
    let mut tape_px = 0usize;
    let mut cmm_px = 0usize;
    let mut vc_px = 0usize;
    let mut none_px = 0usize;
    for px in rendered.pixels() {
        if px.0 == tape_rgb {
            tape_px += 1;
        } else if px.0 == cmm_rgb {
            cmm_px += 1;
        } else if px.0 == vc_rgb {
            vc_px += 1;
        } else if px.0 == none_rgb {
            none_px += 1;
        }
    }
    assert!(tape_px > 150, "expected 줄자 colored pixels, got {tape_px}");
    assert!(cmm_px > 150, "expected 3차원 colored pixels, got {cmm_px}");
    assert!(vc_px > 150, "expected V.C colored pixels, got {vc_px}");
    assert!(
        none_px > 150,
        "expected 미할당 colored pixels, got {none_px}"
    );
}

#[test]
fn adjacent_items_avoid_stacking_badges_in_same_spot() {
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(600, 400, Rgb([255, 255, 255]));
    let opts = RenderOptions {
        draw_legend: false,
        font_size_px: Some(18.0),
        badge_scale: 1.0,
        badge_outline_only: false,
    };

    let item1 = sample_item(
        1,
        1,
        rect_poly(200.0, 180.0, 300.0, 210.0),
        Some("60.0"),
        Some(0.95),
        Some(0.96),
        Some("V.C"),
        MatchedBy::DefaultGeneralToleranceRule,
        Some(0.2),
        ReviewStatus::Auto,
        vec![],
    );
    let mut item2 = item1.clone();
    item2.id = 2;
    item2.status = InspectionStatus::NeedsReview;
    item2.gauge = Some("M.M".to_owned());

    let single = render_page_overlay(&canvas, std::slice::from_ref(&item1), &font, &opts);
    let both = render_page_overlay(&canvas, &[item1, item2], &font, &opts);

    let single_colored = single.pixels().filter(|p| p.0 != [255, 255, 255]).count();
    let both_colored = both.pixels().filter(|p| p.0 != [255, 255, 255]).count();
    assert!(
        both_colored > single_colored + 400,
        "second badge should not overwrite the first: single={single_colored}, both={both_colored}"
    );
}

#[test]
fn csv_export_has_bom_exact_headers_and_expected_columns() {
    let mut item_sym = sample_item(
        1,
        1,
        rect_poly(10.0, 20.0, 110.0, 50.0),
        Some("50±0.03"),
        Some(0.94),
        Some(0.89),
        Some("M.M"),
        MatchedBy::ToleranceRule,
        Some(0.03),
        ReviewStatus::Auto,
        vec![],
    );
    item_sym.status = InspectionStatus::Confirmed;

    let item_asym = sample_item(
        2,
        1,
        rect_poly(20.0, 80.0, 140.0, 110.0),
        Some("30 +0.05/0"),
        Some(0.96),
        Some(0.93),
        Some("M.M"),
        MatchedBy::ToleranceRule,
        Some(0.025),
        ReviewStatus::Auto,
        vec![],
    );

    let mut item_gen = sample_item(
        3,
        2,
        rect_poly(40.0, 90.0, 150.0, 120.0),
        Some("60.0"),
        Some(0.71),
        Some(0.92),
        Some("V.C"),
        MatchedBy::DefaultGeneralToleranceRule,
        Some(0.2),
        ReviewStatus::NeedsReview,
        vec![],
    );
    item_gen.nominal = Some(-0.0);

    let mut item_gdt = sample_item(
        4,
        2,
        vec![],
        None,
        None,
        Some(0.95),
        None,
        MatchedBy::Unmatched,
        None,
        ReviewStatus::NeedsReview,
        vec![],
    );
    item_gdt.kind = Kind::GdtFrame;
    item_gdt.tolerance = Some(Tolerance {
        lower: -0.05,
        upper: -0.02,
    });

    let doc = DocumentAnnotation::new(
        "sample.tif",
        "config/gauge_rules.yaml",
        vec![
            PageAnnotation {
                page: 1,
                width_px: 1000,
                height_px: 800,
                dpi: Some((300.0, 300.0)),
                image_file: Some("page-0001.png".to_owned()),
                items: vec![item_sym, item_asym],
            },
            PageAnnotation {
                page: 2,
                width_px: 1000,
                height_px: 800,
                dpi: None,
                image_file: Some("page-0002.png".to_owned()),
                items: vec![item_gen, item_gdt],
            },
        ],
    );

    let mut buf = Vec::new();
    write_csv(&mut buf, &doc).unwrap();
    assert!(buf.starts_with(&[0xEF, 0xBB, 0xBF]));

    let text = String::from_utf8(buf[3..].to_vec()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], CSV_HEADERS.join(","));
    assert_eq!(
        lines[1],
        "1,\"10,20;110,20;110,50;10,50\",50±0.03,Length,50,±0.03,M.M,0.8900,Confirmed"
    );
    assert_eq!(
        lines[2],
        "1,\"20,80;140,80;140,110;20,110\",30 +0.05/0,Length,30,+0.05/0,M.M,0.9300,Auto"
    );
    assert_eq!(
        lines[3],
        "2,\"40,90;150,90;150,120;40,120\",60.0,Length,0,±0.2 (일반공차),V.C,0.7100,NeedsReview"
    );
    assert_eq!(lines[4], "2,,,GdtFrame,,-0.02/-0.05,,,NeedsReview");
}

#[test]
fn document_annotation_json_round_trip_and_version_check() {
    let dir = env::temp_dir().join(format!("fastocr-render-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let json_path = dir.join("results.json");

    let item = sample_item(
        1,
        1,
        rect_poly(10.0, 20.0, 80.0, 40.0),
        Some("R12"),
        Some(0.95),
        Some(0.97),
        Some("R.G"),
        MatchedBy::KindRule,
        None,
        ReviewStatus::Auto,
        vec![],
    );
    let doc = DocumentAnnotation::new(
        "plate.tiff",
        "config/gauge_rules.yaml",
        vec![PageAnnotation {
            page: 1,
            width_px: 1600,
            height_px: 1040,
            dpi: Some((300.0, 300.0)),
            image_file: Some("page-0001.png".to_owned()),
            items: vec![item],
        }],
    );

    doc.write_json_file(&json_path).unwrap();
    let reloaded = DocumentAnnotation::from_json_file(&json_path).unwrap();
    assert_eq!(reloaded.schema_version, SCHEMA_VERSION);
    assert_eq!(reloaded.notice, ADVISORY_NOTICE);
    assert_eq!(reloaded, doc);

    let bad_path = dir.join("bad.json");
    let bad_json = serde_json::to_string(&doc)
        .unwrap()
        .replace("\"schema_version\":1", "\"schema_version\":99")
        .replace("\"schema_version\": 1", "\"schema_version\": 99");
    std::fs::write(&bad_path, bad_json).unwrap();
    let err = DocumentAnnotation::from_json_file(&bad_path).unwrap_err();
    assert!(matches!(err, RenderError::UnsupportedSchemaVersion(99)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dense_adjacent_dimensions_avoid_neighbor_boxes_and_draw_leader_lines() {
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(900, 600, Rgb([255, 255, 255]));
    let opts = RenderOptions {
        draw_legend: false,
        font_size_px: Some(18.0),
        badge_scale: 1.0,
        badge_outline_only: false,
    };

    // 4 tightly stacked dimension boxes at the center.
    let items: Vec<AnnotationItem> = (0..4)
        .map(|i| {
            let y0 = 220.0 + i as f32 * 34.0;
            sample_item(
                i + 1,
                1,
                rect_poly(360.0, y0, 440.0, y0 + 26.0),
                Some("50.0"),
                Some(0.95),
                Some(0.96),
                Some("V.C"),
                MatchedBy::DefaultGeneralToleranceRule,
                Some(0.5),
                ReviewStatus::Auto,
                vec![],
            )
        })
        .collect();

    let rendered = render_page_overlay(&canvas, &items, &font, &opts);

    // Every box interior (excluding its 2px outline) should remain clean white — no badge placed on top of a neighbor dim.
    for i in 0..4 {
        let y_mid = 220 + (i as u32) * 34 + 13;
        let clean_inside = (365..435)
            .filter(|&x| rendered.get_pixel(x, y_mid).0 == [255, 255, 255])
            .count();
        assert!(
            clean_inside > 60,
            "dimension {i} interior was overwritten by a badge: clean={clean_inside}"
        );
    }

    // Leader lines (exact solid color) and offset badges (96% blended) extend cleanly outside dim boxes.
    let vc_rgb = gauge_rgb(Some("V.C"));
    let leader_side_pixels = (160..390)
        .flat_map(|y| (240..356).chain(445..580).map(move |x| (x, y)))
        .filter(|&(x, y)| rendered.get_pixel(x, y).0 == vc_rgb)
        .count();
    let offset_colored_pixels = (150..410)
        .flat_map(|y| (220..580).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            !(358..=442).contains(&x) && rendered.get_pixel(x, y).0 != [255, 255, 255]
        })
        .count();
    assert!(
        leader_side_pixels >= 20 && offset_colored_pixels > 400,
        "expected visible leader lines ({leader_side_pixels}) and offset badges ({offset_colored_pixels}) outside dim boxes"
    );
}

#[test]
fn numbering_overlay_supports_transparent_boxed_plain_and_duplicates() {
    use fastocr_render::{
        NumberingOverlayItem, NumberingRenderOptions, NumberingStyle, render_numbering_overlay,
        write_numbering_csv_file,
    };
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(520, 200, Rgb([230, 240, 250]));
    let items = vec![
        NumberingOverlayItem {
            x: 80.0,
            y: 100.0,
            box_rect: Some((40.0, 70.0, 120.0, 130.0)),
            anchor: Some((80.0, 150.0)),
            number: Some(1),
            style: NumberingStyle::BoxedTransparent,
            is_duplicate: false,
            text_rgb: None,
            border_rgb: None,
            group: Some("그룹 A".to_owned()),
        },
        NumberingOverlayItem {
            x: 200.0,
            y: 100.0,
            box_rect: None,
            anchor: None,
            number: Some(2),
            style: NumberingStyle::PlainNoBackground,
            is_duplicate: false,
            text_rgb: Some([12, 160, 40]),
            border_rgb: None,
            group: None,
        },
        NumberingOverlayItem {
            x: 320.0,
            y: 100.0,
            box_rect: Some((280.0, 70.0, 360.0, 130.0)),
            anchor: None,
            number: Some(2),
            style: NumberingStyle::BoxedTransparent,
            is_duplicate: true,
            text_rgb: None,
            border_rgb: None,
            group: Some("그룹 B".to_owned()),
        },
        NumberingOverlayItem {
            x: 440.0,
            y: 100.0,
            box_rect: None,
            anchor: Some((440.0, 150.0)),
            number: Some(3),
            style: NumberingStyle::CircleTransparent,
            is_duplicate: false,
            text_rgb: Some([20, 40, 200]),
            border_rgb: Some([180, 0, 180]),
            group: Some("그룹 C".to_owned()),
        },
    ];
    let opts = NumberingRenderOptions {
        font_size_px: 28.0,
        text_rgb: [0, 0, 255],
        border_rgb: [0, 0, 0],
    };
    let rendered = render_numbering_overlay(&canvas, &items, &font, &opts);
    // BoxedTransparent top border is black and interior background remains transparent (light blue)
    assert_eq!(rendered.get_pixel(80, 70).0, [0, 0, 0]);
    assert_eq!(rendered.get_pixel(45, 76).0, [230, 240, 250]);
    // Duplicate box has red background and yellow text pixels
    let has_red = (285..355)
        .flat_map(|x| (75..125).map(move |y| (x, y)))
        .any(|(x, y)| rendered.get_pixel(x, y).0[0] > 200 && rendered.get_pixel(x, y).0[1] < 80);
    let has_yellow = (285..355)
        .flat_map(|x| (75..125).map(move |y| (x, y)))
        .any(|(x, y)| rendered.get_pixel(x, y).0[0] > 220 && rendered.get_pixel(x, y).0[1] > 200);
    assert!(
        has_red && has_yellow,
        "expected red bg + yellow text on duplicate"
    );
    // PlainNoBackground honors per-item green text override
    let has_green = (180..220)
        .flat_map(|x| (80..120).map(move |y| (x, y)))
        .any(|(x, y)| {
            let p = rendered.get_pixel(x, y).0;
            p[1] > 140 && p[0] < 100 && p[2] < 100
        });
    assert!(has_green, "expected per-item green text override");
    // CircleTransparent honors custom magenta border color
    let has_circle_border = (410..470)
        .flat_map(|x| (70..130).map(move |y| (x, y)))
        .any(|(x, y)| rendered.get_pixel(x, y).0 == [180, 0, 180]);
    assert!(
        has_circle_border,
        "expected circle border pixels in custom border color"
    );

    let csv_path = std::env::temp_dir().join(format!("fastocr-num-{}.csv", std::process::id()));
    write_numbering_csv_file(&csv_path, &[(1, items)]).unwrap();
    let bytes = std::fs::read(&csv_path).unwrap();
    let _ = std::fs::remove_file(&csv_path);
    assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    assert!(text.contains("그룹"));
    assert!(text.contains("그룹 A"));
    assert!(text.contains("투명테두리박스"));
    assert!(text.contains("원형테두리"));
    assert!(text.contains("배경없음숫자"));
    assert!(text.contains("중복"));
}

#[test]
fn badge_scale_two_x_doubles_rendered_overlay_footprint() {
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(1200, 900, Rgb([255, 255, 255]));
    let items = vec![sample_item(
        1,
        1,
        rect_poly(300.0, 300.0, 380.0, 340.0),
        Some("100.0"),
        Some(0.95),
        Some(0.96),
        Some("V.C"),
        MatchedBy::DefaultGeneralToleranceRule,
        Some(0.5),
        ReviewStatus::Auto,
        vec![],
    )];

    let rendered_1x = render_page_overlay(
        &canvas,
        &items,
        &font,
        &RenderOptions {
            draw_legend: false,
            font_size_px: Some(20.0),
            badge_scale: 1.0,
            badge_outline_only: false,
        },
    );
    let rendered_2x = render_page_overlay(
        &canvas,
        &items,
        &font,
        &RenderOptions {
            draw_legend: false,
            font_size_px: Some(20.0),
            badge_scale: 2.0,
            badge_outline_only: false,
        },
    );
    let rendered_4x = render_page_overlay(
        &canvas,
        &items,
        &font,
        &RenderOptions {
            draw_legend: false,
            font_size_px: Some(20.0),
            badge_scale: 4.0,
            badge_outline_only: false,
        },
    );

    let colored_1x = rendered_1x
        .pixels()
        .filter(|p| p.0 != [255, 255, 255])
        .count();
    let colored_2x = rendered_2x
        .pixels()
        .filter(|p| p.0 != [255, 255, 255])
        .count();
    let colored_4x = rendered_4x
        .pixels()
        .filter(|p| p.0 != [255, 255, 255])
        .count();

    assert!(
        colored_2x > colored_1x * 2,
        "2x badge scale should significantly enlarge rendered footprint: 1x={colored_1x}, 2x={colored_2x}"
    );
    assert!(
        colored_4x > colored_2x * 2,
        "4x badge scale should grow beyond legacy 2.5x cap: 2x={colored_2x}, 4x={colored_4x}"
    );
}

#[test]
fn badge_outline_only_keeps_interior_transparent_with_colored_border_and_text() {
    let font = load_test_font();
    let canvas = RgbImage::from_pixel(600, 400, Rgb([255, 255, 255]));
    let items = vec![sample_item(
        1,
        1,
        rect_poly(180.0, 160.0, 260.0, 190.0),
        Some("50.0"),
        Some(0.95),
        Some(0.96),
        Some("M.M"),
        MatchedBy::DefaultGeneralToleranceRule,
        Some(0.05),
        ReviewStatus::Auto,
        vec![],
    )];

    let filled = render_page_overlay(
        &canvas,
        &items,
        &font,
        &RenderOptions {
            draw_legend: false,
            font_size_px: Some(24.0),
            badge_scale: 2.0,
            badge_outline_only: false,
        },
    );
    let outline = render_page_overlay(
        &canvas,
        &items,
        &font,
        &RenderOptions {
            draw_legend: false,
            font_size_px: Some(24.0),
            badge_scale: 2.0,
            badge_outline_only: true,
        },
    );

    let mm_rgb = gauge_rgb(Some("M.M"));
    let filled_red = filled
        .pixels()
        .filter(|p| p.0[0] > 170 && p.0[1] < 80 && p.0[2] < 80)
        .count();
    let outline_red = outline
        .pixels()
        .filter(|p| p.0[0] > 170 && p.0[1] < 80 && p.0[2] < 80)
        .count();
    let outline_exact_border_or_text = outline.pixels().filter(|p| p.0 == mm_rgb).count();

    assert!(
        outline_exact_border_or_text > 120,
        "expected colored border and text pixels in outline-only mode, got {outline_exact_border_or_text}"
    );
    assert!(
        outline_red < filled_red / 2,
        "outline-only badge interior should stay transparent: outline_red={outline_red}, filled_red={filled_red}"
    );
}
