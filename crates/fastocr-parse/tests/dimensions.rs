use fastocr_parse::{
    Kind, ParsedDimension, ReviewReason, Status, Tolerance, detect_notes_zones,
    is_dimension_related, is_notes_section_header, parse_dimension, promote_adjacent_gdt_frames,
};

fn read(text: &str) -> ParsedDimension<'_> {
    let value = parse_dimension(Some(text), Some(0.98), Some(0.99));
    assert_eq!(value.raw_text, Some(text));
    value
}

macro_rules! simple {
    ($($case:ident: $raw:literal, $kind:ident, $nominal:expr;)*) => {$(
        #[test]
        fn $case() {
            let value = read($raw);
            assert_eq!(value.status, Status::Parsed);
            assert!(value.review_reasons.is_empty());
            assert_eq!(value.kind, Kind::$kind);
            assert_eq!(value.nominal, Some($nominal));
            assert_eq!(value.tolerance, None);
        }
    )*};
}

simple! {
    integer: "48", Length, 48.0;
    decimal_precision: "60.00", Length, 60.0;
    fractional: "0.05", Length, 0.05;
    implicit_integer: ".75", Length, 0.75;
    millimeters: "  50.4 mm  ", Length, 50.4;
    diameter: "Ø20", Diameter, 20.0;
    diameter_lower: "ø 6.5", Diameter, 6.5;
    diameter_unicode: "⌀9", Diameter, 9.0;
    diameter_phi: "Φ10.2", Diameter, 10.2;
    diameter_small_phi: "φ12", Diameter, 12.0;
    radius: "R12", Radius, 12.0;
    radius_fractional: "r .25", Radius, 0.25;
    chamfer: "C5", Chamfer, 5.0;
    chamfer_lower: "c 0.8", Chamfer, 0.8;
    angle: "45°", Angle, 45.0;
    angle_decimal: "22.5 °", Angle, 22.5;
    metric_thread: "M10", Thread, 10.0;
    single_digit_is_not_intrinsically_wrong: "9", Length, 9.0;
}

macro_rules! limits {
    ($($case:ident: $raw:literal, $kind:ident, $nominal:expr, $lower:expr, $upper:expr;)*) => {$(
        #[test]
        fn $case() {
            let value = read($raw);
            assert_eq!(value.status, Status::Parsed);
            assert_eq!(value.kind, Kind::$kind);
            assert_eq!(value.nominal, Some($nominal));
            assert_eq!(value.tolerance, Some(Tolerance { lower: $lower, upper: $upper }));
        }
    )*};
}

limits! {
    symmetric: "120.00±0.05", Length, 120.0, -0.05, 0.05;
    symmetric_ascii: "  Ø8 +/- .03 mm ", Diameter, 8.0, -0.03, 0.03;
    symmetric_radius: "R4 ± 0.2", Radius, 4.0, -0.2, 0.2;
    symmetric_chamfer: "C2±0.1", Chamfer, 2.0, -0.1, 0.1;
    angle_tolerance: "45° ± 0.5°", Angle, 45.0, -0.5, 0.5;
    angle_deviations: "90°+1°/-2°", Angle, 90.0, -2.0, 1.0;
    asymmetric: "Ø25 +0.02/-0.01", Diameter, 25.0, -0.01, 0.02;
    unicode_minus: "12 +0.1 / −0.3", Length, 12.0, -0.3, 0.1;
    stacked: "10\n+0.20\n-0.10", Length, 10.0, -0.10, 0.20;
    zero_lower: "30 +0.05/0", Length, 30.0, 0.0, 0.05;
    zero_upper: "30 0/-0.05", Length, 30.0, -0.05, 0.0;
    same_sign: "10 -0.02/-0.05", Length, 10.0, -0.05, -0.02;
}

#[test]
fn metric_pitch_is_not_a_tolerance() {
    for raw in ["M10×1.5", "m10 x 1.5", "M10X1.5"] {
        let result = read(raw);
        assert_eq!(result.kind, Kind::Thread);
        assert_eq!(result.nominal, Some(10.0));
        assert_eq!(result.thread_pitch, Some(1.5));
        assert_eq!(result.tolerance, None);
        assert_eq!(result.status, Status::Parsed);
    }
}

#[test]
fn angled_chamfer_has_two_distinct_values() {
    for raw in ["2 × 45°", "C2x45°"] {
        let result = read(raw);
        assert_eq!(result.kind, Kind::Chamfer);
        assert_eq!(result.nominal, Some(2.0));
        assert_eq!(result.chamfer_angle_deg, Some(45.0));
        assert_eq!(result.status, Status::Parsed);
    }
}

macro_rules! reject {
    ($($case:ident: $raw:literal, $reason:ident;)*) => {$(
        #[test]
        fn $case() {
            let value = read($raw);
            assert_eq!(value.status, Status::NeedsReview);
            assert_eq!(value.review_reasons, [ReviewReason::$reason]);
            assert_eq!(value.kind, Kind::Unknown);
            assert_eq!(value.nominal, None);
            assert_eq!(value.tolerance, None);
        }
    )*};
}

reject! {
    whitespace_only: " \n ", MissingText;
    ambiguous_diameter: "020", AmbiguousLeadingZero;
    leading_zero_is_generic: "0015.0", AmbiguousLeadingZero;
    ambiguous_letter: "O20", UnsupportedFormat;
    embedded_letter: "1O.2", UnsupportedFormat;
    broken_radius: "R", UnsupportedFormat;
    split_digits: "12 34", UnsupportedFormat;
    repeated_decimal: "10.2.5", UnsupportedFormat;
    incomplete_decimal: "15.", UnsupportedFormat;
    non_finite: "NaN", UnsupportedFormat;
    exponent: "1e3", UnsupportedFormat;
    long_number: "1234567890123456", UnsupportedFormat;
    wrong_unit: "10 cm", UnsupportedFormat;
    missing_magnitude: "20±", InvalidTolerance;
    zero_width_symmetric: "10±0", InvalidTolerance;
    zero_width_asymmetric: "30 0/0", InvalidTolerance;
    equal_limits: "30 +0.05/+0.05", InvalidTolerance;
    inverted_limits: "20-0.2/+0.2", InvalidTolerance;
    missing_limit: "Ø10 +0.1/", InvalidTolerance;
    missing_sign: "30+0.1/0.2", InvalidTolerance;
    malformed_signs: "10±-0.1", InvalidTolerance;
    trailing_tolerance_noise: "10±0.1ABC", InvalidTolerance;
    unsupported_range: "10-12", InvalidTolerance;
    no_implicit_pitch: "M6X", UnsupportedFormat;
    zero_pitch: "M10x0", UnsupportedFormat;
    unknown_thread_class: "M10x1.5-6H", UnsupportedFormat;
    missing_chamfer_angle: "2x45", UnsupportedFormat;
    invalid_chamfer_angle: "C2x180°", UnsupportedFormat;
    unparsed_qualifier: "Ø20H7", UnsupportedFormat;
    drawing_note: "SCALE 1:2", UnsupportedFormat;
}

#[test]
fn signed_zero_normalizes_negative_zero() {
    let result = read("30 +0.05/-0");
    assert_eq!(result.status, Status::Parsed);
    let tol = Tolerance {
        lower: 0.0,
        upper: 0.05,
    };
    assert_eq!(result.tolerance, Some(tol));
    assert!(!result.tolerance.unwrap().lower.is_sign_negative());
}

#[test]
fn gdt_additional_symbols() {
    for raw in ["|⏤|0.02|", "|⌯|0.05|A|", "|⌰|0.03|A|"] {
        let result = read(raw);
        assert_eq!(result.kind, Kind::GdtFrame);
        assert_eq!(result.nominal, None);
        assert_eq!(result.status, Status::NeedsReview);
        assert_eq!(result.review_reasons, [ReviewReason::RequiresContext]);
    }
}

#[test]
fn gdt_requires_frame_context() {
    let result = read("|⌖|⌀0.05|A|B|");
    assert_eq!(result.kind, Kind::GdtFrame);
    assert_eq!(result.nominal, None);
    assert_eq!(result.status, Status::NeedsReview);
    assert_eq!(result.review_reasons, [ReviewReason::RequiresContext]);
}

#[test]
fn general_tolerance_does_not_invent_a_nominal() {
    for raw in ["±0.1", "일반공차 ±0.1 mm"] {
        let result = read(raw);
        assert_eq!(result.kind, Kind::GeneralTolerance);
        assert_eq!(result.nominal, None);
        assert_eq!(
            result.tolerance,
            Some(Tolerance {
                lower: -0.1,
                upper: 0.1
            })
        );
        assert_eq!(result.status, Status::NeedsReview);
    }
}

#[test]
fn numeric_misread_keeps_candidate_and_original() {
    let value = parse_dimension(Some("9"), Some(0.8548), Some(0.4049));
    assert_eq!(value.raw_text, Some("9"));
    assert_eq!(value.nominal, Some(9.0));
    assert_eq!(value.status, Status::NeedsReview);
    assert_eq!(
        value.review_reasons,
        [ReviewReason::LowRecognitionConfidence]
    );
}

#[test]
fn threshold_is_inclusive() {
    assert_eq!(
        parse_dimension(Some("25"), Some(0.80), Some(0.80)).status,
        Status::Parsed
    );
}

#[test]
fn independent_reasons_are_kept() {
    let value = parse_dimension(Some("  012  "), Some(0.79), Some(0.25));
    assert_eq!(value.raw_text, Some("  012  "));
    assert_eq!(value.status, Status::NeedsReview);
    assert_eq!(
        value.review_reasons,
        [
            ReviewReason::AmbiguousLeadingZero,
            ReviewReason::LowDetectionConfidence,
            ReviewReason::LowRecognitionConfidence
        ]
    );
}

#[test]
fn absent_text_and_scores_are_not_zero() {
    let result = parse_dimension(None, None, None);
    assert_eq!(result.raw_text, None);
    assert_eq!(result.nominal, None);
    assert_eq!(
        result.review_reasons,
        [ReviewReason::MissingText, ReviewReason::InvalidConfidence]
    );
    assert_eq!(result.status, Status::NeedsReview);
}

#[test]
fn out_of_range_or_missing_score_on_either_channel() {
    for bad in [
        None,
        Some(-0.1),
        Some(1.01),
        Some(f32::NAN),
        Some(f32::INFINITY),
    ] {
        for (det, rec) in [(bad, Some(0.95)), (Some(0.99), bad)] {
            let result = parse_dimension(Some("C5"), det, rec);
            assert_eq!(result.review_reasons, [ReviewReason::InvalidConfidence]);
            assert_eq!(result.status, Status::NeedsReview);
        }
    }
}

#[test]
fn dimension_related_filter_keeps_dimensions_and_excludes_non_dimension_text() {
    let kept = [
        "120.00±0.05",
        "Ø20",
        "4-Ø10",
        "Ø20H7",
        "20H7",
        "50 H7/g6",
        "R12",
        "R5 MAX",
        "SR10",
        "C5",
        "C2x45°",
        "2×R5",
        "4-M8×1.25",
        "M10x1.5-6H",
        "45°",
        "일반공차 ±0.1",
        "020",
        "O8.5",
        "1O.2",
        "+0.05",
        "-0.02",
        "+0.02/-0.01",
        "(25)",
        "[50.0]",
        "10-12",
        "10~15",
        "10 MAX",
        "MAX 10",
        "T=3.2",
        "PT 1/4",
        "G1/4",
        "Tr20x4",
        "깊이 12",
        "Ø10 관통",
        "|⌖|⌀0.05|A|B|",
    ];
    for text in kept {
        let parsed = parse_dimension(Some(text), Some(0.95), Some(0.95));
        assert!(
            is_dimension_related(&parsed),
            "expected dimension-related to KEEP '{text}', got filtered"
        );
    }

    let empty_parsed = parse_dimension(None, Some(0.95), Some(0.95));
    assert!(!is_dimension_related(&empty_parsed));

    let excluded = [
        "",
        "   ",
        "도면번호",
        "품명",
        "재질 SUS304",
        "척도 1:2",
        "SCALE 1:2",
        "SECTION A-A",
        "DETAIL B",
        "DATE 2026-12-18",
        "2026-12-18",
        "26.12.18",
        "DWG-2024-001",
        "010-1234-5678",
        "REV.02",
        "A3",
        "SHEET 1/2",
        "1/2",
        "SUS304",
        "AL6061-T6",
        "S45C",
        "SCM440",
        "MC901",
        "C3604",
        "HRC 58±2",
        "열처리 850°C",
        "Ra 3.2",
        "1. ALL UNSPECIFIED RADII ARE R2 UNLESS OTHERWISE NOTED",
        "1. 도면의 모든 모서리는 면취할 것",
        "2) SEE NOTE 3 FOR FINISH DETAILS",
        "123456789012",
        "체결 토크 20",
        "작성 홍길동 2026",
        "A",
        "R",
        "0",
        "NaN",
        "투영C-C",
        "단면 L-L",
        "주기 2. 다.1) 항 적용",
        "( 주기 3. 나 , 다항 적용 제외 )",
    ];
    for text in excluded {
        let parsed = parse_dimension(Some(text), Some(0.95), Some(0.95));
        assert!(
            !is_dimension_related(&parsed),
            "expected dimension-related to EXCLUDE '{text}', got kept (kind={:?})",
            parsed.kind
        );
    }
}

#[test]
fn gdt_callouts_without_unicode_symbol_parse_as_gdt_frame() {
    for raw in [
        "Ø0.1M",
        "∅0.5M",
        "∅0.1A",
        "S0.5M",
        "00.1",
        "00.3",
        "00.4",
        "( 관통 금지)φ0.1",
        "Ø0.5(관통 금지)",
        "0.05 A",
        "|Ø0.1|A|B|",
        "// 0.05 A",
    ] {
        let result = read(raw);
        assert_eq!(result.kind, Kind::GdtFrame, "expected GdtFrame for '{raw}'");
        assert_eq!(result.nominal, None);
        assert_eq!(result.status, Status::NeedsReview);
        assert_eq!(result.review_reasons, [ReviewReason::RequiresContext]);
        assert!(is_dimension_related(&result));
    }

    // Preserve ambiguous leading-zero multi-digit values and plain decimals
    assert_eq!(
        read("0015.0").review_reasons,
        [ReviewReason::AmbiguousLeadingZero]
    );
    assert_eq!(
        read("0610.0").review_reasons,
        [ReviewReason::AmbiguousLeadingZero]
    );
    assert_eq!(read("0.05").kind, Kind::Length);
}

#[test]
fn adjacent_gdt_promotion_handles_split_frames_and_hole_sublines() {
    let items = vec![
        (Some("2xM8 관통"), (5706.0, 2303.0, 5968.0, 2367.0)),
        (Some("φ0.3"), (5723.0, 2363.0, 5964.0, 2447.0)),
        (Some("④"), (1200.0, 1000.0, 1260.0, 1060.0)),
        (Some("0.05"), (1270.0, 1002.0, 1390.0, 1062.0)),
        (Some("23.0"), (3305.0, 958.0, 3434.0, 1030.0)),
    ];
    let mut parsed: Vec<ParsedDimension<'_>> = items
        .iter()
        .map(|(t, _)| parse_dimension(*t, Some(0.92), Some(0.92)))
        .collect();

    promote_adjacent_gdt_frames(&items, &mut parsed);
    assert_eq!(parsed[1].kind, Kind::GdtFrame);
    assert_eq!(parsed[3].kind, Kind::GdtFrame);
    assert_eq!(parsed[4].kind, Kind::Length);
}

#[test]
fn notes_zone_detector_excludes_notes_block_and_preserves_body() {
    assert!(is_notes_section_header(Some("주기")));
    assert!(is_notes_section_header(Some("주 기 :")));
    assert!(is_notes_section_header(Some("NOTES:")));
    assert!(!is_notes_section_header(Some("주기 2. 다.1) 항 적용")));

    let regions = vec![
        (Some("주기"), (7968.0, 3268.0, 8178.0, 3374.0)),
        (Some("1. 재질"), (7947.0, 3418.0, 8294.0, 3477.0)),
        (Some("2. 용접"), (7940.0, 3900.0, 8108.0, 3960.0)),
        (Some("3. 도장"), (8006.0, 4350.0, 8195.0, 4410.0)),
        (Some("7. 리스트"), (7941.0, 4763.0, 8312.0, 4828.0)),
        (Some("1"), (8052.0, 4921.0, 8102.0, 4979.0)),
        (Some("5"), (8054.0, 5192.0, 8105.0, 5250.0)),
        // Distant title block bottom-right must NOT be absorbed
        (Some("8"), (8811.0, 6560.0, 8861.0, 6615.0)),
        // Main drawing dimension on the left must NOT be inside zone
        (Some("260.0±0.2"), (1689.0, 2396.0, 1910.0, 2459.0)),
    ];
    let zones = detect_notes_zones(&regions, 9921.0, 7015.0);
    assert_eq!(zones.len(), 1);
    assert!(zones[0].contains_center(8077.0, 4950.0));
    assert!(zones[0].contains_center(8079.0, 5221.0));
    assert!(!zones[0].contains_center(8836.0, 6587.0));
    assert!(!zones[0].contains_center(1800.0, 2427.0));
}

#[test]
fn five_or_more_integer_digits_are_excluded_but_four_digits_and_decimals_stay() {
    for big in [
        "10000",
        "12345",
        "12345.0",
        "Ø12345",
        "12345±0.5",
        "01234",
        "123456",
    ] {
        let parsed = parse_dimension(Some(big), Some(0.95), Some(0.95));
        assert!(
            !is_dimension_related(&parsed),
            "expected 5+ digit number '{big}' to be excluded"
        );
    }
    for ok in ["9999", "120.00", "882.50", "2500.0", "10.0005"] {
        let parsed = parse_dimension(Some(ok), Some(0.95), Some(0.95));
        assert!(
            is_dimension_related(&parsed),
            "expected valid dimension '{ok}' to be kept"
        );
    }
}

#[test]
fn notes_zone_does_not_cascade_into_right_side_cad_dimensions() {
    // Modeled on test2.tif where 주기 ends near y=1670 and CAD dimensions start around y=2200.
    let regions = vec![
        (Some("주기"), (7200.0, 1020.0, 7560.0, 1140.0)),
        (Some("1. 보호피막처리"), (7250.0, 1210.0, 7900.0, 1280.0)),
        (
            Some("가. 아연도금 : KS D 8304, 2종, 4급"),
            (7360.0, 1300.0, 8800.0, 1370.0),
        ),
        (
            Some("4. 전 길이에 대한 진직도는 1.0 이내일 것"),
            (7250.0, 1590.0, 8600.0, 1660.0),
        ),
        (Some("9.5"), (7920.0, 2190.0, 8070.0, 2295.0)),
        (Some("C0.5"), (8320.0, 2255.0, 8500.0, 2345.0)),
        (Some("C1.0"), (8855.0, 2225.0, 9040.0, 2315.0)),
        (Some("4개소"), (8855.0, 2300.0, 9040.0, 2375.0)),
        (Some("2개소"), (8320.0, 2320.0, 8500.0, 2395.0)),
        (Some("5.0"), (7310.0, 2310.0, 7450.0, 2410.0)),
        (Some("1.6a"), (7600.0, 2460.0, 7800.0, 2540.0)),
        (Some("16.0"), (8870.0, 2615.0, 9120.0, 2725.0)),
        (Some("-A-"), (8870.0, 2810.0, 9080.0, 2890.0)),
        (Some("15.0"), (7910.0, 4400.0, 8080.0, 4500.0)),
    ];
    let zones = detect_notes_zones(&regions, 9921.0, 7015.0);
    assert_eq!(zones.len(), 1);
    assert!(zones[0].contains_center(7500.0, 1245.0));
    assert!(zones[0].contains_center(7800.0, 1625.0));
    for (text, (x0, y0, x1, y1)) in &regions[4..] {
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        assert!(
            !zones[0].contains_center(cx, cy),
            "CAD dimension '{text:?}' must NOT be swallowed by notes zone"
        );
    }
}

#[test]
fn korean_cad_suffixes_chains_and_depth_callouts_parse_cleanly() {
    let c = read("C1.0, 2개소");
    assert_eq!(c.kind, Kind::Chamfer);
    assert_eq!(c.nominal, Some(1.0));
    assert_eq!(c.status, Status::Parsed);
    assert!(is_dimension_related(&c));

    let d = read("Ø10.0±0.05,4개소");
    assert_eq!(d.kind, Kind::Diameter);
    assert_eq!(d.nominal, Some(10.0));
    assert_eq!(
        d.tolerance,
        Some(Tolerance {
            lower: -0.05,
            upper: 0.05
        })
    );
    assert_eq!(d.status, Status::Parsed);

    let l = read("1.40±0.05,4개소");
    assert_eq!(l.kind, Kind::Length);
    assert_eq!(l.nominal, Some(1.4));
    assert_eq!(
        l.tolerance,
        Some(Tolerance {
            lower: -0.05,
            upper: 0.05
        })
    );
    assert_eq!(l.status, Status::Parsed);

    let r = read("R0.4이하");
    assert_eq!(r.kind, Kind::Radius);
    assert_eq!(r.nominal, Some(0.4));
    assert_eq!(r.status, Status::Parsed);

    let ch = read("217.0X2 = 434.0");
    assert_eq!(ch.kind, Kind::Length);
    assert_eq!(ch.nominal, Some(434.0));
    assert_eq!(ch.status, Status::Parsed);

    let bch = read("[217.0X2 = 434.0]");
    assert_eq!(bch.kind, Kind::Length);
    assert_eq!(bch.nominal, Some(434.0));
    assert!(bch.review_reasons.contains(&ReviewReason::BoxedCritical));
    assert!(is_dimension_related(&bch));

    let th = read("M6, 탭깊이 8.0 이상, 4개소");
    assert_eq!(th.kind, Kind::Thread);
    assert_eq!(th.nominal, Some(6.0));
    assert_eq!(th.status, Status::NeedsReview);
    assert!(th.review_reasons.contains(&ReviewReason::RequiresContext));

    let dp = read("엔드밀깊이 : 9.0 +0.5/-0.0, 관통하지 말것");
    assert_eq!(dp.kind, Kind::Length);
    assert_eq!(dp.nominal, Some(9.0));
    assert_eq!(
        dp.tolerance,
        Some(Tolerance {
            lower: 0.0,
            upper: 0.5
        })
    );
    assert_eq!(dp.status, Status::NeedsReview);
    assert!(dp.review_reasons.contains(&ReviewReason::RequiresContext));

    // Standalone count & surface roughness symbols must remain excluded
    for excluded in ["2개소", "4개소", "1.6a", "6.3a"] {
        let p = parse_dimension(Some(excluded), Some(0.95), Some(0.95));
        assert!(
            !is_dimension_related(&p),
            "expected '{excluded}' to be excluded"
        );
    }
}

#[test]
fn all_zero_and_zero_nominal_prefixed_symbols_are_excluded() {
    for noise in ["00", "000", "R0", "C0", "Ø0"] {
        let p = parse_dimension(Some(noise), Some(0.95), Some(0.95));
        assert!(
            !is_dimension_related(&p),
            "expected zero noise '{noise}' to be excluded"
        );
    }
    for kept in ["00.1", "0015.0", "020", "R0.4이하"] {
        let p = parse_dimension(Some(kept), Some(0.95), Some(0.95));
        assert!(
            is_dimension_related(&p),
            "expected valid dimension '{kept}' to be kept"
        );
    }
}
