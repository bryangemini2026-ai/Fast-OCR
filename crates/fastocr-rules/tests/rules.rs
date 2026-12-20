use std::path::Path;

use fastocr_parse::{Kind, ParsedDimension, parse_dimension};
use fastocr_rules::{
    DecisionReason, FeedbackSample, LearnedTier, LearningStore, MatchedBy, ReviewStatus,
    RuleConfig, RuleContext, RuleEngine, RuleError, ToleranceRuleConfig,
};

fn draft_engine() -> RuleEngine {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("config/gauge_rules.yaml"))
        .unwrap();
    RuleEngine::from_yaml_file(path).unwrap()
}

fn parse_ok(text: &str) -> ParsedDimension<'_> {
    parse_dimension(Some(text), Some(0.95), Some(0.98))
}

#[test]
fn loads_repo_draft_yaml() {
    let engine = draft_engine();
    let d = engine.evaluate(&parse_ok("60.0"), &RuleContext::default());
    assert_eq!(d.gauge.as_deref(), Some("V.C"));
    assert_eq!(d.status, ReviewStatus::Auto);
    assert_eq!(
        engine.configured_gauges(),
        vec!["R.G", "C.G", "3차원", "V.C", "M.M", "줄자"]
    );
}

#[test]
fn kind_rules_match_radius_chamfer_angle_gdt_and_thread() {
    let engine = draft_engine();
    let ctx = RuleContext::default();

    for (raw, expected_gauge, expected_status) in [
        ("R12", "R.G", ReviewStatus::Auto),
        ("C5", "C.G", ReviewStatus::Auto),
        ("2 × 45°", "C.G", ReviewStatus::Auto),
        ("45°", "3차원", ReviewStatus::Auto),
        ("|⌖|⌀0.05|A|B|", "3차원", ReviewStatus::NeedsReview),
        ("M10×1.5", "V.C", ReviewStatus::NeedsReview),
    ] {
        let d = engine.evaluate(&parse_ok(raw), &ctx);
        assert_eq!(d.gauge.as_deref(), Some(expected_gauge), "for {raw}");
        assert_eq!(d.matched_by, MatchedBy::KindRule, "for {raw}");
        assert_eq!(d.status, expected_status, "for {raw}");
        assert_eq!(d.applied_tolerance_plus_minus, None, "for {raw}");
    }
}

#[test]
fn kind_rules_take_priority_over_tight_tolerances() {
    let engine = draft_engine();
    let ctx = RuleContext::default();

    for (raw, expected_gauge) in [
        ("R4 ± 0.01", "R.G"),
        ("C2 ± 0.01", "C.G"),
        ("45° ± 0.01°", "3차원"),
    ] {
        let d = engine.evaluate(&parse_ok(raw), &ctx);
        assert_eq!(d.gauge.as_deref(), Some(expected_gauge), "for {raw}");
        assert_eq!(d.matched_by, MatchedBy::KindRule, "for {raw}");
        assert_eq!(d.status, ReviewStatus::Auto, "for {raw}");
    }
}

#[test]
fn tolerance_width_buckets_and_ieee754_boundaries() {
    let engine = draft_engine();
    let ctx = RuleContext::default();

    let cases = [
        ("50±0.03", "M.M", 0.03),
        // 0.05 - (-0.01) = 0.06, half = 0.03 (IEEE-754 boundary)
        ("50 +0.05/-0.01", "M.M", 0.03),
        ("Ø25 +0.02/-0.01", "M.M", 0.015),
        ("30 +0.05/0", "M.M", 0.025),
        ("10 -0.02/-0.05", "M.M", 0.015),
        ("50±0.031", "V.C", 0.031),
        ("120.00±0.05", "V.C", 0.05),
        ("50±0.5", "V.C", 0.5),
        ("50±0.51", "V.C", 0.51),
        ("50 +0.8/-0.4", "V.C", 0.6),
    ];

    for (raw, expected_gauge, expected_hw) in cases {
        let d = engine.evaluate(&parse_ok(raw), &ctx);
        assert_eq!(d.gauge.as_deref(), Some(expected_gauge), "for {raw}");
        assert_eq!(d.matched_by, MatchedBy::ToleranceRule, "for {raw}");
        assert_eq!(d.status, ReviewStatus::Auto, "for {raw}");
        let hw = d.applied_tolerance_plus_minus.unwrap();
        assert!((hw - expected_hw).abs() < 1e-9, "for {raw}: got {hw}");
    }
}

#[test]
fn general_tolerance_only_assigns_tape_measure_at_2mm() {
    let engine = draft_engine();
    let ctx = RuleContext::default();

    // Default ±0.5 never selects 줄자, even for >= 300mm dimensions.
    for (raw, expected_gauge, expected_match) in [
        ("60.0", "V.C", MatchedBy::DefaultGeneralToleranceRule),
        ("299.9", "V.C", MatchedBy::DefaultGeneralToleranceRule),
        ("300.0", "V.C", MatchedBy::DefaultGeneralToleranceRule),
        ("Ø400", "V.C", MatchedBy::DefaultGeneralToleranceRule),
    ] {
        let d = engine.evaluate(&parse_ok(raw), &ctx);
        assert_eq!(d.gauge.as_deref(), Some(expected_gauge), "for {raw}");
        assert_eq!(d.matched_by, expected_match, "for {raw}");
        assert_eq!(d.status, ReviewStatus::Auto, "for {raw}");
    }

    // Sub-2.0 general tolerances (0.3, 0.5, 1.0, 1.99) select V.C; >= 2.0 selects 줄자.
    for (hw, expected_gauge) in [
        (0.03, "M.M"),
        (0.3, "V.C"),
        (0.5, "V.C"),
        (1.0, "V.C"),
        (1.99, "V.C"),
        (2.0, "줄자"),
        (3.0, "줄자"),
    ] {
        let d = engine.evaluate_page_with_general_tolerance(&[parse_ok("60.0")], Some(hw));
        assert_eq!(d[0].gauge.as_deref(), Some(expected_gauge), "for ±{hw}");
    }
}

#[test]
fn custom_large_nominal_and_explicit_tight_tolerance_priority() {
    let yaml = r#"
version: 1
general_tolerance:
  default_plus_minus: 0.2
  large_nominal_mm: 300.0
  large_nominal_gauge: 줄자
tolerance_rules:
  - max_plus_minus: 0.03
    gauge: M.M
  - max_plus_minus: 2.0
    exclusive: true
    gauge: V.C
  - max_plus_minus: null
    gauge: 줄자
explicit_tolerance_rules:
  - max_plus_minus: 0.03
    gauge: M.M
  - max_plus_minus: null
    gauge: V.C
"#;
    let engine = RuleEngine::from_yaml_str(yaml).unwrap();
    let dims = vec![
        parse_ok("일반공차 ±0.02"),
        parse_ok("60.0"),
        parse_ok("350.0"),
        parse_ok("350.0±0.02"),
    ];
    let decisions = engine.evaluate_page(&dims);
    assert_eq!(decisions[0].gauge, None);
    assert_eq!(decisions[0].status, ReviewStatus::NeedsReview);

    // Page general tolerance ±0.02 applies to normal dimensions -> M.M
    assert_eq!(decisions[1].gauge.as_deref(), Some("M.M"));
    assert_eq!(decisions[1].matched_by, MatchedBy::PageGeneralToleranceRule);
    assert_eq!(decisions[1].status, ReviewStatus::Auto);

    // Large nominal >= 300.0 without explicit tolerance -> LargeGeneralTolerance (줄자)
    assert_eq!(decisions[2].gauge.as_deref(), Some("줄자"));
    assert_eq!(decisions[2].matched_by, MatchedBy::LargeGeneralTolerance);
    assert_eq!(decisions[2].status, ReviewStatus::Auto);

    // Explicit tight tolerance on 350.0 overrides general tolerance -> M.M
    assert_eq!(decisions[3].gauge.as_deref(), Some("M.M"));
    assert_eq!(decisions[3].matched_by, MatchedBy::ToleranceRule);
    assert_eq!(decisions[3].status, ReviewStatus::Auto);

    // Boxed critical dimension skips large_nominal_mm override too.
    let boxed_decisions =
        engine.evaluate_page_with_options(&dims, None, Some(&[false, false, true, false]));
    assert_eq!(boxed_decisions[2].gauge.as_deref(), Some("M.M"));
    assert_eq!(
        boxed_decisions[2].matched_by,
        MatchedBy::PageGeneralToleranceRule
    );
}

#[test]
fn conflicting_general_tolerances_on_same_page_require_review() {
    let engine = draft_engine();
    let dims = vec![
        parse_ok("일반공차 ±0.1"),
        parse_ok("일반공차 ±0.3"),
        parse_ok("50.0"),
        parse_ok("50.0±0.02"),
    ];
    let decisions = engine.evaluate_page(&dims);

    // Dimension without explicit tolerance falls back to default, but flags conflict.
    assert_eq!(decisions[2].gauge.as_deref(), Some("V.C"));
    assert_eq!(
        decisions[2].matched_by,
        MatchedBy::DefaultGeneralToleranceRule
    );
    assert_eq!(decisions[2].status, ReviewStatus::NeedsReview);
    assert!(
        decisions[2]
            .review_reasons
            .contains(&DecisionReason::ConflictingGeneralTolerance)
    );

    // Dimension with its own explicit tolerance is unaffected by general tolerance conflict.
    assert_eq!(decisions[3].gauge.as_deref(), Some("M.M"));
    assert_eq!(decisions[3].status, ReviewStatus::Auto);
}

#[test]
fn identical_general_tolerances_on_page_do_not_conflict() {
    let engine = draft_engine();
    let dims = vec![
        parse_ok("일반공차 ±0.02"),
        parse_ok("±0.02"),
        parse_ok("40.0"),
    ];
    let decisions = engine.evaluate_page(&dims);
    assert_eq!(decisions[2].gauge.as_deref(), Some("M.M"));
    assert_eq!(decisions[2].status, ReviewStatus::Auto);
}

#[test]
fn needs_review_from_parser_is_never_downgraded_to_auto() {
    let engine = draft_engine();
    let ctx = RuleContext::default();

    let low_conf = parse_dimension(Some("50±0.02"), Some(0.95), Some(0.50));
    let d_low = engine.evaluate(&low_conf, &ctx);
    assert_eq!(d_low.gauge.as_deref(), Some("M.M"));
    assert_eq!(d_low.status, ReviewStatus::NeedsReview);

    let unknown = parse_ok("020");
    let d_unk = engine.evaluate(&unknown, &ctx);
    assert_eq!(d_unk.gauge, None);
    assert_eq!(d_unk.matched_by, MatchedBy::Unmatched);
    assert_eq!(d_unk.status, ReviewStatus::NeedsReview);
}

#[test]
fn custom_yaml_changes_gauges_and_thresholds_without_code_changes() {
    let yaml = r#"
version: 1
kind_rules:
  - kind: Diameter
    gauge: AirGauge
    requires_review: false
general_tolerance:
  default_plus_minus: 0.05
  large_nominal_mm: 500.0
  large_nominal_gauge: LaserTracker
tolerance_rules:
  - max_plus_minus: 0.1
    gauge: Micrometer
  - max_plus_minus: null
    gauge: Caliper
"#;
    let engine = RuleEngine::from_yaml_str(yaml).unwrap();
    let ctx = RuleContext::default();

    let diam = engine.evaluate(&parse_ok("Ø20"), &ctx);
    assert_eq!(diam.gauge.as_deref(), Some("AirGauge"));

    let len = engine.evaluate(&parse_ok("100.0"), &ctx);
    assert_eq!(len.gauge.as_deref(), Some("Micrometer"));

    let big = engine.evaluate(&parse_ok("500.0"), &ctx);
    assert_eq!(big.gauge.as_deref(), Some("LaserTracker"));
}

#[test]
fn rejects_invalid_yaml_schemas() {
    let base_gen = "general_tolerance:\n  default_plus_minus: 0.2\n  large_nominal_mm: 300.0\n  large_nominal_gauge: 줄자\n";
    let base_tol = "tolerance_rules:\n  - max_plus_minus: 0.03\n    gauge: M.M\n  - max_plus_minus: null\n    gauge: 줄자\n";

    // Syntax error
    assert!(matches!(
        RuleEngine::from_yaml_str("version: [unclosed"),
        Err(RuleError::Parse(_))
    ));
    // Unknown field
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!("version: 1\nextra: 123\n{base_gen}{base_tol}")),
        Err(RuleError::Parse(_))
    ));
    // Duplicate YAML key
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!("version: 1\nversion: 1\n{base_gen}{base_tol}")),
        Err(RuleError::Parse(_))
    ));
    // Unsupported version
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!("version: 2\n{base_gen}{base_tol}")),
        Err(RuleError::UnsupportedVersion(2))
    ));
    // Duplicate kind rule
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\nkind_rules:\n  - kind: Radius\n    gauge: R.G\n  - kind: Radius\n    gauge: V.C\n{base_gen}{base_tol}"
        )),
        Err(RuleError::DuplicateKind(_))
    ));
    // Unsupported kind in kind_rules (Unknown / GeneralTolerance)
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\nkind_rules:\n  - kind: Unknown\n    gauge: V.C\n{base_gen}{base_tol}"
        )),
        Err(RuleError::UnsupportedRuleKind(_))
    ));
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\nkind_rules:\n  - kind: GeneralTolerance\n    gauge: V.C\n{base_gen}{base_tol}"
        )),
        Err(RuleError::UnsupportedRuleKind(_))
    ));
    // Empty gauge
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\ngeneral_tolerance:\n  default_plus_minus: 0.2\n  large_nominal_mm: 300.0\n  large_nominal_gauge: \"  \"\n{base_tol}"
        )),
        Err(RuleError::EmptyGauge)
    ));
    // Empty tolerance_rules
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!("version: 1\n{base_gen}tolerance_rules: []\n")),
        Err(RuleError::EmptyToleranceRules)
    ));
    // Non-positive threshold
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\ngeneral_tolerance:\n  default_plus_minus: 0.0\n  large_nominal_mm: 300.0\n  large_nominal_gauge: 줄자\n{base_tol}"
        )),
        Err(RuleError::InvalidThreshold(_))
    ));
    // Non-ascending tolerance order
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\n{base_gen}tolerance_rules:\n  - max_plus_minus: 0.5\n    gauge: V.C\n  - max_plus_minus: 0.03\n    gauge: M.M\n  - max_plus_minus: null\n    gauge: 줄자\n"
        )),
        Err(RuleError::InvalidToleranceOrder)
    ));
    // Half-specified large_nominal_mm / large_nominal_gauge
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\ngeneral_tolerance:\n  default_plus_minus: 0.2\n  large_nominal_mm: 300.0\n{base_tol}"
        )),
        Err(RuleError::EmptyGauge)
    ));
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\ngeneral_tolerance:\n  default_plus_minus: 0.2\n  large_nominal_gauge: 줄자\n{base_tol}"
        )),
        Err(RuleError::InvalidThreshold(_))
    ));
    // Missing trailing null tolerance bucket
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\n{base_gen}tolerance_rules:\n  - max_plus_minus: 0.03\n    gauge: M.M\n  - max_plus_minus: 0.5\n    gauge: V.C\n"
        )),
        Err(RuleError::InvalidToleranceOrder)
    ));
    // Middle null tolerance bucket
    assert!(matches!(
        RuleEngine::from_yaml_str(&format!(
            "version: 1\n{base_gen}tolerance_rules:\n  - max_plus_minus: null\n    gauge: V.C\n  - max_plus_minus: null\n    gauge: 줄자\n"
        )),
        Err(RuleError::InvalidToleranceOrder)
    ));
}

#[test]
fn explicit_tolerance_never_uses_tape_while_2mm_general_tolerance_does() {
    let engine = draft_engine();
    let dims = [
        parse_ok("일반공차 ±2.0"),
        parse_ok("50±5"),
        parse_ok("50 +9/-1"),
        parse_ok("50"),
        parse_ok("400"),
    ];
    let d = engine.evaluate_page(&dims);
    assert_eq!(d[1].gauge.as_deref(), Some("V.C"));
    assert_eq!(d[2].gauge.as_deref(), Some("V.C"));
    assert_eq!(d[3].gauge.as_deref(), Some("줄자"));
    assert_eq!(d[4].gauge.as_deref(), Some("줄자"));

    // Explicit tolerance >= 2.0 still maps to V.C even under ±2.0 page general tolerance.
    let d_exp = engine.evaluate_page_with_general_tolerance(&[parse_ok("50±2.0")], Some(2.0));
    assert_eq!(d_exp[0].gauge.as_deref(), Some("V.C"));
}

#[test]
fn user_general_tolerance_override_applies_only_to_untoleranced() {
    let engine = draft_engine();
    assert!((engine.default_general_tolerance_plus_minus() - 0.5).abs() < 1e-12);
    let dims = [parse_ok("50"), parse_ok("50±0.02"), parse_ok("50±0.1")];

    // ±1.0 stays V.C (줄자 only triggers at ±2.0).
    let d1 = engine.evaluate_page_with_general_tolerance(&dims, Some(1.0));
    assert_eq!(d1[0].gauge.as_deref(), Some("V.C"));
    assert_eq!(d1[0].applied_tolerance_plus_minus, Some(1.0));
    assert_eq!(d1[0].matched_by, MatchedBy::PageGeneralToleranceRule);

    // ±2.0 assigns 줄자 to untoleranced dims while explicit tolerances ignore the override.
    let d2 = engine.evaluate_page_with_general_tolerance(&dims, Some(2.0));
    assert_eq!(d2[0].gauge.as_deref(), Some("줄자"));
    assert_eq!(d2[0].applied_tolerance_plus_minus, Some(2.0));
    assert_eq!(d2[0].matched_by, MatchedBy::PageGeneralToleranceRule);
    assert_eq!(d2[1].gauge.as_deref(), Some("M.M"));
    assert_eq!(d2[2].gauge.as_deref(), Some("V.C"));

    let d_nan = engine.evaluate_page_with_general_tolerance(&dims, Some(f64::NAN));
    assert_eq!(d_nan[0].matched_by, MatchedBy::DefaultGeneralToleranceRule);
}

#[test]
fn boxed_critical_dimension_never_selects_tape_measure_at_2mm_general_tolerance() {
    let engine = draft_engine();
    let dims = [parse_ok("310.0"), parse_ok("967.0"), parse_ok("23.0")];
    let boxed = [true, false, true];

    let d = engine.evaluate_page_with_options(&dims, Some(2.0), Some(&boxed));
    assert_eq!(d[0].gauge.as_deref(), Some("V.C"));
    assert_eq!(d[1].gauge.as_deref(), Some("줄자"));
    assert_eq!(d[2].gauge.as_deref(), Some("V.C"));

    let d_tight = engine.evaluate_page_with_options(&dims, Some(0.03), Some(&boxed));
    assert_eq!(d_tight[0].gauge.as_deref(), Some("M.M"));
    assert_eq!(d_tight[1].gauge.as_deref(), Some("M.M"));
    assert_eq!(d_tight[2].gauge.as_deref(), Some("M.M"));
}

#[test]
fn inherited_explicit_rules_cannot_assign_tape() {
    let yaml = "version: 1\ngeneral_tolerance:\n  default_plus_minus: 0.2\n  large_nominal_mm: 300.0\n  large_nominal_gauge: 줄자\ntolerance_rules:\n  - max_plus_minus: 0.5\n    gauge: V.C\n  - max_plus_minus: null\n    gauge: 줄자\n";
    let engine = RuleEngine::from_yaml_str(yaml).unwrap();
    let d = engine.evaluate_page(&[parse_ok("50±5")]);
    assert_eq!(d[0].gauge, None);
    assert!(d[0].review_reasons.contains(&DecisionReason::UnsafeGauge));
    assert_eq!(d[0].status, ReviewStatus::NeedsReview);
    assert_eq!(
        engine.evaluate_page(&[parse_ok("50±0.2")])[0]
            .gauge
            .as_deref(),
        Some("V.C")
    );
}

#[test]
fn rule_config_roundtrips_repo_draft_yaml_and_evaluates_identically() {
    let engine = draft_engine();
    let config = engine.to_config();
    assert_eq!(config, RuleConfig::default_preset());

    let yaml = config.to_yaml_string().unwrap();
    let reloaded = RuleEngine::from_yaml_str(&yaml).unwrap();
    assert_eq!(reloaded.to_config(), config);

    let samples = [
        parse_ok("R12"),
        parse_ok("C3"),
        parse_ok("45°"),
        parse_ok("M10×1.5"),
        parse_ok("50±0.02"),
        parse_ok("50±0.2"),
        parse_ok("310.0"),
        parse_ok("967.0"),
    ];
    let boxed = [false, false, false, false, false, false, true, false];
    for tol_override in [None, Some(0.5), Some(2.0)] {
        assert_eq!(
            engine.evaluate_page_with_options(&samples, tol_override, Some(&boxed)),
            reloaded.evaluate_page_with_options(&samples, tol_override, Some(&boxed))
        );
    }
}

#[test]
fn rule_config_saves_edits_with_special_scalars_and_reloads_from_disk() {
    let dir = std::env::temp_dir().join(format!("fastocr-rules-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("nested").join("custom_rules.yaml");

    let mut cfg = draft_engine().to_config();
    cfg.general_tolerance.default_plus_minus = 0.25;
    cfg.general_tolerance.large_nominal_mm = Some(300.0);
    cfg.general_tolerance.large_nominal_gauge = Some("A:B #1".to_owned());
    cfg.kind_rules
        .iter_mut()
        .find(|kr| kr.kind == Kind::Radius)
        .unwrap()
        .gauge = "true".to_owned();
    cfg.tolerance_rules.insert(
        1,
        ToleranceRuleConfig {
            max_plus_minus: Some(0.5),
            exclusive: false,
            gauge: "D.G".to_owned(),
            requires_review: true,
            note: Some("중간: 구간 #2".to_owned()),
        },
    );

    let saved_engine = cfg.save_yaml_file(&path).unwrap();
    let disk_engine = RuleEngine::from_yaml_file(&path).unwrap();
    assert_eq!(saved_engine.to_config(), disk_engine.to_config());
    assert_eq!(
        disk_engine
            .evaluate(&parse_ok("R10"), &RuleContext::default())
            .gauge
            .as_deref(),
        Some("true")
    );
    assert_eq!(
        disk_engine
            .evaluate(&parse_ok("350"), &RuleContext::default())
            .gauge
            .as_deref(),
        Some("A:B #1")
    );
    let d_mid = disk_engine.evaluate_page_with_general_tolerance(&[parse_ok("50")], Some(0.4));
    assert_eq!(d_mid[0].gauge.as_deref(), Some("D.G"));
    assert_eq!(d_mid[0].status, ReviewStatus::NeedsReview);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rule_config_rejects_invalid_edits_without_overwriting_disk() {
    let dir = std::env::temp_dir().join(format!("fastocr-rules-err-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rules.yaml");
    std::fs::write(&path, "sentinel: keep").unwrap();

    let mut bad_empty = RuleConfig::default_preset();
    bad_empty.tolerance_rules[0].gauge = "   ".to_owned();
    assert!(matches!(
        bad_empty.save_yaml_file(&path),
        Err(RuleError::EmptyGauge)
    ));

    let mut bad_order = RuleConfig::default_preset();
    bad_order.tolerance_rules[0].max_plus_minus = Some(3.0);
    assert!(matches!(
        bad_order.save_yaml_file(&path),
        Err(RuleError::InvalidToleranceOrder)
    ));

    let mut bad_large = RuleConfig::default_preset();
    bad_large.general_tolerance.large_nominal_mm = Some(300.0);
    bad_large.general_tolerance.large_nominal_gauge = None;
    assert!(matches!(
        bad_large.save_yaml_file(&path),
        Err(RuleError::EmptyGauge)
    ));

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel: keep");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn learning_requires_opt_in_distinct_votes_and_keeps_yaml() {
    let engine = draft_engine();
    let mut store = LearningStore::default();
    assert!(!store.record_sample(vote(1, "R12", "3차원")));
    store.config.enabled = true;
    store.config.min_samples = 1;
    store.config.min_confidence = 0.1;
    assert!(store.record_sample(vote(1, "R12", "3차원")));
    assert!(!store.record_sample(vote(1, "R12", "3차원")));
    assert!(store.record_sample(vote(2, "R12", "3차원")));
    let dim = parse_ok("R12");
    let ctx = RuleContext::default();
    let original = engine.evaluate(&dim, &ctx);
    let mut decision = original.clone();
    assert!(store.apply_to_decision(&dim, &ctx, &mut decision).is_none());
    assert_eq!(decision, original);
    assert!(store.summarize_patterns().is_empty());
    assert!(store.record_sample(vote(3, "R12", "3차원")));
    let pred = store.apply_to_decision(&dim, &ctx, &mut decision).unwrap();
    assert_eq!(pred.tier, LearnedTier::ExactText);
    assert_eq!(pred.gauge, "3차원");
    assert_eq!(decision.gauge, original.gauge);
    assert_eq!(decision.matched_by, MatchedBy::KindRule);
    assert_eq!(decision.status, ReviewStatus::NeedsReview);
    assert!(
        decision
            .review_reasons
            .contains(&DecisionReason::LearningSuggestion)
    );
    assert!(store.record_sample(vote(4, "R12", "V.C")));
    assert_eq!(
        store.suggest_yaml_improvements(&engine.to_config())[0].confidence,
        0.75
    );
    assert!(store.record_sample(vote(5, "R12", "V.C")));
    assert!(
        store
            .suggest_yaml_improvements(&engine.to_config())
            .is_empty()
    );
    assert!(store.summarize_patterns().is_empty());
}

fn vote(id: u64, raw: &str, gauge: &str) -> FeedbackSample {
    let dim = parse_ok(raw);
    let d = draft_engine().evaluate(&dim, &RuleContext::default());
    FeedbackSample {
        source_id: format!("{id:064x}"),
        timestamp_ms: id,
        normalized_text: Some(raw.to_owned()),
        kind: dim.kind,
        nominal: dim.nominal,
        has_explicit_tolerance: dim.tolerance.is_some(),
        applied_tolerance_plus_minus: d.applied_tolerance_plus_minus,
        is_boxed_critical: false,
        base_gauge: d.gauge,
        chosen_gauge: gauge.to_owned(),
    }
}

#[test]
fn learning_rejects_risky_samples_and_predictions() {
    let mut store = LearningStore::default();
    store.config.enabled = true;
    for raw in ["50±0.05", "M8×1.25", "020", "일반공차 ±0.5", "R12"] {
        let mut sample = vote(1, raw, "줄자");
        sample.is_boxed_critical = raw == "R12";
        assert!(!store.record_sample(sample), "{raw}");
    }
    assert!(!store.record_sample(vote(1, "R12", "R.G")));
    for (id, raw) in [(1, "Ø20"), (2, "Ø80"), (3, "Ø300")] {
        assert!(store.record_sample(vote(id, raw, "3차원")));
    }
    let engine = draft_engine();
    let ctx = RuleContext::default();
    let dim = parse_ok("Ø120");
    let mut decision = engine.evaluate(&dim, &ctx);
    let hint = store.apply_to_decision(&dim, &ctx, &mut decision).unwrap();
    assert_eq!(hint.tier, LearnedTier::CoarseFeature);
    assert_eq!(decision.gauge.as_deref(), Some("V.C"));
    for (dim, ctx) in [
        (parse_dimension(Some("Ø120"), Some(0.99), Some(0.55)), ctx),
        (
            dim,
            RuleContext {
                is_boxed_critical: true,
                ..ctx
            },
        ),
        (parse_ok("Ø120±0.5"), ctx),
    ] {
        let original = engine.evaluate(&dim, &ctx);
        let mut d = original.clone();
        assert!(store.apply_to_decision(&dim, &ctx, &mut d).is_none());
        assert_eq!(d, original);
    }
}

#[test]
fn learning_store_roundtrips_filters_old_schema_and_retracts_candidates() {
    let path = std::env::temp_dir().join(format!("fastocr-feedback-{}.json", std::process::id()));
    let mut store = LearningStore::default();
    store.config.enabled = true;
    for (id, raw) in [(1, "R12"), (2, "R8"), (3, "R10")] {
        assert!(store.record_sample(vote(id, raw, "3차원")));
    }
    store.save_file(&path).unwrap();
    let mut loaded = LearningStore::load_file(&path);
    assert_eq!(loaded, store);
    let config = RuleConfig::default_preset();
    let suggestions = loaded.suggest_yaml_improvements(&config);
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].kind, Kind::Radius);
    assert_eq!(suggestions[0].current_gauge.as_deref(), Some("R.G"));
    let key = loaded.summarize_patterns()[0].pattern_key.clone();
    assert!(loaded.remove_pattern(&key) > 0);
    assert_eq!(loaded.pop_recent(1), 0);
    store.config.enabled = false;
    assert!(store.suggest_yaml_improvements(&config).is_empty());
    store.version = 1;
    store.save_file(&path).unwrap();
    assert_eq!(LearningStore::load_file(&path), LearningStore::default());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bracketed_values_preserve_text_and_never_set_page_tolerance() {
    for text in ["[310.0]", "［Ø310.0］"] {
        let dim = parse_ok(text);
        assert_eq!(dim.raw_text, Some(text));
        assert_eq!(dim.nominal, Some(310.0));
        let d = draft_engine().evaluate_page_with_general_tolerance(&[dim], Some(2.0));
        assert_eq!(d[0].gauge.as_deref(), Some("V.C"));
        assert!(d[0].review_reasons.contains(&DecisionReason::BoxedCritical));
        assert_eq!(d[0].status, ReviewStatus::NeedsReview);
    }
    for raw in ["[±2.0]", "[310H7]", "[310.0"] {
        assert_eq!(parse_ok(raw).kind, Kind::Unknown);
    }
}

#[test]
fn protected_dimensions_use_shipped_limits_even_under_site_overrides() {
    let mut cfg = draft_engine().to_config();
    cfg.boxed_tolerance_rules.last_mut().unwrap().gauge = "줄자".into();
    cfg.explicit_tolerance_rules.last_mut().unwrap().gauge = "줄자".into();
    cfg.kind_rules.push(fastocr_rules::KindRuleConfig {
        kind: Kind::Length,
        gauge: "줄자".into(),
        requires_review: false,
        note: None,
    });
    let engine = RuleEngine::from_config(&cfg).unwrap();
    for (raw, boxed) in [
        ("310", true),
        ("310±2.0", true),
        ("310±2.0", false),
        ("Ø100", true),
    ] {
        let d = engine.evaluate(
            &parse_ok(raw),
            &RuleContext {
                is_boxed_critical: boxed,
                ..Default::default()
            },
        );
        assert_eq!(d.gauge, None, "{raw}");
        assert_eq!(d.status, ReviewStatus::NeedsReview);
        assert!(d.review_reasons.contains(&DecisionReason::UnsafeGauge));
    }
    let safe = draft_engine().evaluate_page_with_options(
        &[parse_ok("310"), parse_ok("310")],
        Some(2.0),
        Some(&[true, false]),
    );
    assert_eq!(safe[0].gauge.as_deref(), Some("V.C"));
    assert_eq!(safe[0].status, ReviewStatus::NeedsReview);
    assert_eq!(safe[1].gauge.as_deref(), Some("줄자"));
    assert_eq!(safe[1].status, ReviewStatus::Auto);
}

#[test]
fn cmm_three_d_is_allowed_on_protected_dimensions_while_tape_stays_blocked() {
    use fastocr_rules::quality::gauge_allowed;
    for (kind, boxed, explicit) in [
        (Kind::Length, true, false),
        (Kind::Length, true, true),
        (Kind::Length, false, true),
        (Kind::Diameter, true, true),
        (Kind::Thread, false, false),
        (Kind::GdtFrame, false, false),
        (Kind::Radius, false, false),
        (Kind::Chamfer, false, false),
    ] {
        assert!(
            gauge_allowed(kind, boxed, explicit, "3차원"),
            "3차원 should always be allowed for {kind:?} boxed={boxed} explicit={explicit}"
        );
    }
    for (kind, boxed, explicit) in [
        (Kind::Length, true, false),
        (Kind::Length, false, true),
        (Kind::Thread, false, false),
        (Kind::GdtFrame, false, false),
    ] {
        assert!(
            !gauge_allowed(kind, boxed, explicit, "줄자"),
            "줄자 must stay blocked for {kind:?} boxed={boxed} explicit={explicit}"
        );
    }
}

#[test]
fn tape_measure_is_freely_manual_but_auto_only_allows_tolerance_at_least_2mm() {
    use fastocr_rules::quality::{auto_gauge_allowed, manual_gauge_allowed};
    // Manual selection allows both 3차원 and 줄자 on every dimension kind/protection state.
    for (kind, boxed, explicit) in [
        (Kind::Length, true, false),
        (Kind::Length, true, true),
        (Kind::Length, false, true),
        (Kind::Diameter, true, true),
        (Kind::Thread, false, false),
        (Kind::GdtFrame, false, false),
        (Kind::Radius, false, false),
        (Kind::Chamfer, false, false),
    ] {
        assert!(manual_gauge_allowed(kind, boxed, explicit, "줄자"));
        assert!(manual_gauge_allowed(kind, boxed, explicit, "3차원"));
    }
    // Malformed strings remain blocked on protected dimensions.
    assert!(!manual_gauge_allowed(Kind::Length, true, false, " 줄 자 "));

    // Auto selection blocks 줄자 whenever applied tolerance < 2.0 or protected/non-linear kind.
    assert!(!auto_gauge_allowed(
        Kind::Length,
        false,
        false,
        Some(0.5),
        "줄자"
    ));
    assert!(!auto_gauge_allowed(
        Kind::Length,
        false,
        false,
        Some(1.99),
        "줄자"
    ));
    assert!(auto_gauge_allowed(
        Kind::Length,
        false,
        false,
        Some(2.0),
        "줄자"
    ));
    assert!(auto_gauge_allowed(
        Kind::Diameter,
        false,
        false,
        Some(3.0),
        "줄자"
    ));
    assert!(!auto_gauge_allowed(
        Kind::Length,
        true,
        false,
        Some(2.0),
        "줄자"
    ));
    assert!(!auto_gauge_allowed(
        Kind::Length,
        false,
        true,
        Some(2.0),
        "줄자"
    ));
    assert!(!auto_gauge_allowed(
        Kind::Radius,
        false,
        false,
        Some(2.0),
        "줄자"
    ));

    // Custom YAML assigning 줄자 to ±0.5 must be rejected by RuleEngine::evaluate.
    let mut cfg = draft_engine().to_config();
    cfg.tolerance_rules[1].gauge = "줄자".into();
    let custom = RuleEngine::from_config(&cfg).unwrap();
    let d = custom.evaluate_page_with_general_tolerance(&[parse_ok("50.0")], Some(0.5));
    assert_eq!(d[0].gauge, None);
    assert_eq!(d[0].status, ReviewStatus::NeedsReview);
    assert!(d[0].review_reasons.contains(&DecisionReason::UnsafeGauge));

    let d_ok = custom.evaluate_page_with_general_tolerance(&[parse_ok("50.0")], Some(2.0));
    assert_eq!(d_ok[0].gauge.as_deref(), Some("줄자"));
    assert_eq!(d_ok[0].status, ReviewStatus::Auto);
}
