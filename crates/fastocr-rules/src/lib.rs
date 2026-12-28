//! Conservative YAML gauge selection rules and offline self-learning feedback store.
pub mod learning;
pub mod quality;

use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::Path,
};

use fastocr_parse::{Kind, ParsedDimension, ReviewReason, Status, Tolerance};
use serde::{Deserialize, Serialize};
use serde_saphyr::{DuplicateKeyPolicy, Options};
use thiserror::Error;

const MAX_YAML_BYTES: u64 = 1024 * 1024;
const TOLERANCE_EPSILON: f64 = 1e-9;

#[derive(Debug, Error)]
pub enum RuleError {
    #[error("{0}")]
    Quality(String),
    #[error("failed to read rules file: {0}")]
    Io(#[from] std::io::Error),
    #[error("rules file exceeds {0} byte limit")]
    TooLarge(u64),
    #[error("invalid YAML rules: {0}")]
    Parse(String),
    #[error("unsupported rules schema version {0}; expected 1")]
    UnsupportedVersion(u32),
    #[error("duplicate kind rule for {0:?}")]
    DuplicateKind(Kind),
    #[error("kind_rules cannot match {0:?}")]
    UnsupportedRuleKind(Kind),
    #[error("gauge name must not be empty")]
    EmptyGauge,
    #[error("tolerance_rules must contain at least one rule")]
    EmptyToleranceRules,
    #[error("invalid positive finite threshold for {0}")]
    InvalidThreshold(&'static str),
    #[error("tolerance_rules must be strictly ascending and end with max_plus_minus: null")]
    InvalidToleranceOrder,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRuleConfig {
    version: u32,
    #[serde(default)]
    kind_rules: Vec<RawKindRule>,
    general_tolerance: RawGeneralToleranceConfig,
    tolerance_rules: Vec<RawToleranceRule>,
    /// Rules for dimensions with explicit individual tolerances; defaults to `tolerance_rules`.
    #[serde(default)]
    explicit_tolerance_rules: Option<Vec<RawToleranceRule>>,
    /// Rules for boxed basic/critical dimensions; defaults to `explicit_tolerance_rules`.
    #[serde(default)]
    boxed_tolerance_rules: Option<Vec<RawToleranceRule>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKindRule {
    kind: Kind,
    gauge: String,
    #[serde(default)]
    requires_review: bool,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeneralToleranceConfig {
    default_plus_minus: f64,
    #[serde(default)]
    large_nominal_mm: Option<f64>,
    #[serde(default)]
    large_nominal_gauge: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToleranceRule {
    max_plus_minus: Option<f64>,
    #[serde(default)]
    exclusive: bool,
    gauge: String,
    #[serde(default)]
    requires_review: bool,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Clone)]
struct KindRule {
    kind: Kind,
    gauge: String,
    requires_review: bool,
    note: Option<String>,
}

#[derive(Debug, Clone)]
struct GeneralToleranceConfig {
    default_plus_minus: f64,
    large_nominal: Option<(f64, String)>,
}

#[derive(Debug, Clone)]
struct ToleranceRule {
    max_plus_minus: Option<f64>,
    exclusive: bool,
    gauge: String,
    requires_review: bool,
    note: Option<String>,
}

/// Editable gauge rule config synchronized 1:1 with `config/gauge_rules.yaml`.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleConfig {
    pub version: u32,
    pub kind_rules: Vec<KindRuleConfig>,
    pub general_tolerance: GeneralToleranceRuleConfig,
    pub tolerance_rules: Vec<ToleranceRuleConfig>,
    pub explicit_tolerance_rules: Vec<ToleranceRuleConfig>,
    pub boxed_tolerance_rules: Vec<ToleranceRuleConfig>,
}

/// Editable dimension-kind override rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindRuleConfig {
    pub kind: Kind,
    pub gauge: String,
    pub requires_review: bool,
    pub note: Option<String>,
}

/// Editable general-tolerance and optional large-nominal override configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneralToleranceRuleConfig {
    pub default_plus_minus: f64,
    pub large_nominal_mm: Option<f64>,
    pub large_nominal_gauge: Option<String>,
}

/// Editable tolerance half-width bucket (`max_plus_minus: None` is the catch-all last row).
#[derive(Debug, Clone, PartialEq)]
pub struct ToleranceRuleConfig {
    pub max_plus_minus: Option<f64>,
    pub exclusive: bool,
    pub gauge: String,
    pub requires_review: bool,
    pub note: Option<String>,
}

impl RuleConfig {
    /// Standard default preset matching `config/gauge_rules.yaml`.
    pub fn default_preset() -> Self {
        Self {
            version: 1,
            kind_rules: vec![
                KindRuleConfig {
                    kind: Kind::Radius,
                    gauge: "R.G".to_owned(),
                    requires_review: false,
                    note: Some("반지름(R) 치수".to_owned()),
                },
                KindRuleConfig {
                    kind: Kind::Chamfer,
                    gauge: "C.G".to_owned(),
                    requires_review: false,
                    note: Some("모따기(C) 치수".to_owned()),
                },
                KindRuleConfig {
                    kind: Kind::Angle,
                    gauge: "3차원".to_owned(),
                    requires_review: false,
                    note: Some("각도 치수".to_owned()),
                },
                KindRuleConfig {
                    kind: Kind::GdtFrame,
                    gauge: "3차원".to_owned(),
                    requires_review: true,
                    note: Some("기하공차 프레임 (단일 영역 문맥 부족)".to_owned()),
                },
                KindRuleConfig {
                    kind: Kind::Thread,
                    gauge: "V.C".to_owned(),
                    requires_review: true,
                    note: Some("나사 치수 초안 (나사 게이지 별도 확인 필요)".to_owned()),
                },
            ],
            general_tolerance: GeneralToleranceRuleConfig {
                default_plus_minus: 0.5,
                large_nominal_mm: None,
                large_nominal_gauge: None,
            },
            tolerance_rules: vec![
                ToleranceRuleConfig {
                    max_plus_minus: Some(0.03),
                    exclusive: false,
                    gauge: "M.M".to_owned(),
                    requires_review: false,
                    note: Some("정밀 공차 (±0.03 이하)".to_owned()),
                },
                ToleranceRuleConfig {
                    max_plus_minus: Some(2.0),
                    exclusive: true,
                    gauge: "V.C".to_owned(),
                    requires_review: false,
                    note: Some("일반 공차 (±0.03 초과 ~ ±2.0 미만)".to_owned()),
                },
                ToleranceRuleConfig {
                    max_plus_minus: None,
                    exclusive: false,
                    gauge: "줄자".to_owned(),
                    requires_review: false,
                    note: Some("±2.0 이상 공통공차 (사각 박스 중요치수 제외)".to_owned()),
                },
            ],
            explicit_tolerance_rules: vec![
                ToleranceRuleConfig {
                    max_plus_minus: Some(0.03),
                    exclusive: false,
                    gauge: "M.M".to_owned(),
                    requires_review: false,
                    note: Some("정밀 개별 공차 (±0.03 이하)".to_owned()),
                },
                ToleranceRuleConfig {
                    max_plus_minus: None,
                    exclusive: false,
                    gauge: "V.C".to_owned(),
                    requires_review: false,
                    note: Some("개별 공차 명시 (줄자 제외)".to_owned()),
                },
            ],
            boxed_tolerance_rules: vec![
                ToleranceRuleConfig {
                    max_plus_minus: Some(0.03),
                    exclusive: false,
                    gauge: "M.M".to_owned(),
                    requires_review: false,
                    note: Some("사각 박스 중요치수 (±0.03 이하)".to_owned()),
                },
                ToleranceRuleConfig {
                    max_plus_minus: None,
                    exclusive: false,
                    gauge: "V.C".to_owned(),
                    requires_review: false,
                    note: Some("사각 박스 중요치수 (±0.03 초과, 줄자 제외)".to_owned()),
                },
            ],
        }
    }

    /// Validate and render this config as readable UTF-8 YAML verified by `RuleEngine::from_yaml_str`.
    pub fn to_yaml_string(&self) -> Result<String, RuleError> {
        let engine = RuleEngine::from_config(self)?;
        let normalized = engine.to_config();
        let mut out = String::from(
            "# 사내 계측기 선정 기준서 (YAML 수정 또는 GUI 환경 설정에서 편집 가능)\n",
        );
        out.push_str(&format!("version: {}\n\n", normalized.version));

        out.push_str("# 우선순위 1: 치수 유형 규칙 (공차폭 규칙보다 우선)\n");
        if normalized.kind_rules.is_empty() {
            out.push_str("kind_rules: []\n\n");
        } else {
            out.push_str("kind_rules:\n");
            for kr in &normalized.kind_rules {
                out.push_str(&format!("  - kind: {}\n", yaml_kind_name(kr.kind)));
                out.push_str(&format!("    gauge: {}\n", format_yaml_scalar(&kr.gauge)));
                if kr.requires_review {
                    out.push_str("    requires_review: true\n");
                }
                if let Some(note) = &kr.note {
                    out.push_str(&format!("    note: {}\n", format_yaml_scalar(note)));
                }
            }
            out.push('\n');
        }

        out.push_str("# 일반공차 기준 (개별 공차 미기재 Length/Diameter 적용)\n");
        out.push_str("general_tolerance:\n");
        out.push_str(&format!(
            "  default_plus_minus: {}\n",
            format_yaml_f64(normalized.general_tolerance.default_plus_minus)
        ));
        match (
            normalized.general_tolerance.large_nominal_mm,
            &normalized.general_tolerance.large_nominal_gauge,
        ) {
            (Some(mm), Some(gauge)) => {
                out.push_str(&format!("  large_nominal_mm: {}\n", format_yaml_f64(mm)));
                out.push_str(&format!(
                    "  large_nominal_gauge: {}\n\n",
                    format_yaml_scalar(gauge)
                ));
            }
            _ => {
                out.push_str("  large_nominal_mm: null\n");
                out.push_str("  large_nominal_gauge: null\n\n");
            }
        }

        write_tolerance_section(
            &mut out,
            "# 우선순위 2/3: 공차 반폭((upper - lower) / 2) 기준 오름차순 구간",
            "tolerance_rules",
            &normalized.tolerance_rules,
        );
        out.push('\n');
        write_tolerance_section(
            &mut out,
            "# 개별 공차가 도면에 명시된 치수 전용 구간 (줄자 제외)",
            "explicit_tolerance_rules",
            &normalized.explicit_tolerance_rules,
        );
        out.push('\n');
        write_tolerance_section(
            &mut out,
            "# 사각 박스 중요치수 전용 구간 (줄자 제외)",
            "boxed_tolerance_rules",
            &normalized.boxed_tolerance_rules,
        );

        let _ = RuleEngine::from_yaml_str(&out)?;
        Ok(out)
    }

    /// Validate, serialize to YAML, write to `path`, and return the reloaded `RuleEngine`.
    pub fn save_yaml_file(&self, path: impl AsRef<Path>) -> Result<RuleEngine, RuleError> {
        let yaml = self.to_yaml_string()?;
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path_ref, yaml.as_bytes())?;
        RuleEngine::from_yaml_str(&yaml)
    }
}

/// Page-level context supplied when evaluating individual parsed dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RuleContext {
    pub general_tolerance: Option<Tolerance>,
    pub conflicting_general_tolerance: bool,
    pub is_boxed_critical: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatchedBy {
    KindRule,
    LargeGeneralTolerance,
    ToleranceRule,
    PageGeneralToleranceRule,
    DefaultGeneralToleranceRule,
    LearnedFeedback,
    Unmatched,
}

pub use learning::{
    FeedbackSample, LearnedPatternSummary, LearnedPrediction, LearnedTier, LearningConfig,
    LearningStore, RuleImprovementSuggestion,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewStatus {
    Auto,
    NeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum DecisionReason {
    #[error("boxed critical dimension requires individual review")]
    BoxedCritical,
    #[error("gauge conflicts with protected dimension policy")]
    UnsafeGauge,
    #[error("learning candidate differs from approved rules")]
    LearningSuggestion,
    #[error(transparent)]
    Parse(#[from] ReviewReason),
    #[error("matched rule requires manual review")]
    RuleRequiresReview,
    #[error("no gauge rule applies to this dimension")]
    UnmatchedDimension,
    #[error("conflicting general tolerance notes on page")]
    ConflictingGeneralTolerance,
}

/// Advisory gauge recommendation. Final inspection sign-off always stays with the inspector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub gauge: Option<String>,
    pub matched_by: MatchedBy,
    pub applied_tolerance_plus_minus: Option<f64>,
    pub status: ReviewStatus,
    pub review_reasons: Vec<DecisionReason>,
}

/// Validated YAML gauge rule engine.
#[derive(Debug, Clone)]
pub struct RuleEngine {
    kind_rules: Vec<KindRule>,
    general_tolerance: GeneralToleranceConfig,
    tolerance_rules: Vec<ToleranceRule>,
    explicit_tolerance_rules: Vec<ToleranceRule>,
    boxed_tolerance_rules: Vec<ToleranceRule>,
}

impl RuleEngine {
    /// Parse and validate YAML gauge rules from a string.
    pub fn from_yaml_str(yaml: &str) -> Result<Self, RuleError> {
        let mut options = Options::default();
        options.duplicate_keys = DuplicateKeyPolicy::Error;
        let raw: RawRuleConfig = serde_saphyr::from_str_with_options(yaml, options)
            .map_err(|err| RuleError::Parse(err.to_string()))?;
        validate_config(raw)
    }

    /// Read, bound-check (1 MiB max), parse, and validate YAML gauge rules from disk.
    pub fn from_yaml_file(path: impl AsRef<Path>) -> Result<Self, RuleError> {
        Self::from_yaml_str(&Self::read_yaml(path.as_ref())?)
    }

    fn read_yaml(path: &Path) -> Result<String, RuleError> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_YAML_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_YAML_BYTES {
            return Err(RuleError::TooLarge(MAX_YAML_BYTES));
        }
        let text = String::from_utf8(bytes).map_err(|err| RuleError::Parse(err.to_string()))?;
        Ok(text)
    }

    /// Parse and validate YAML gauge rules from an editable `RuleConfig`.
    pub fn from_config(config: &RuleConfig) -> Result<Self, RuleError> {
        let raw = RawRuleConfig {
            version: config.version,
            kind_rules: config
                .kind_rules
                .iter()
                .map(|kr| RawKindRule {
                    kind: kr.kind,
                    gauge: kr.gauge.clone(),
                    requires_review: kr.requires_review,
                    note: kr.note.clone(),
                })
                .collect(),
            general_tolerance: RawGeneralToleranceConfig {
                default_plus_minus: config.general_tolerance.default_plus_minus,
                large_nominal_mm: config.general_tolerance.large_nominal_mm,
                large_nominal_gauge: config.general_tolerance.large_nominal_gauge.clone(),
            },
            tolerance_rules: config
                .tolerance_rules
                .iter()
                .map(raw_tolerance_from_config)
                .collect(),
            explicit_tolerance_rules: Some(
                config
                    .explicit_tolerance_rules
                    .iter()
                    .map(raw_tolerance_from_config)
                    .collect(),
            ),
            boxed_tolerance_rules: Some(
                config
                    .boxed_tolerance_rules
                    .iter()
                    .map(raw_tolerance_from_config)
                    .collect(),
            ),
        };
        validate_config(raw)
    }

    /// Export validated engine rules into an editable `RuleConfig`.
    pub fn to_config(&self) -> RuleConfig {
        let (large_nominal_mm, large_nominal_gauge) = match &self.general_tolerance.large_nominal {
            Some((mm, gauge)) => (Some(*mm), Some(gauge.clone())),
            None => (None, None),
        };
        RuleConfig {
            version: 1,
            kind_rules: self
                .kind_rules
                .iter()
                .map(|kr| KindRuleConfig {
                    kind: kr.kind,
                    gauge: kr.gauge.clone(),
                    requires_review: kr.requires_review,
                    note: kr.note.clone(),
                })
                .collect(),
            general_tolerance: GeneralToleranceRuleConfig {
                default_plus_minus: self.general_tolerance.default_plus_minus,
                large_nominal_mm,
                large_nominal_gauge,
            },
            tolerance_rules: tolerance_configs_from_rules(&self.tolerance_rules),
            explicit_tolerance_rules: tolerance_configs_from_rules(&self.explicit_tolerance_rules),
            boxed_tolerance_rules: tolerance_configs_from_rules(&self.boxed_tolerance_rules),
        }
    }

    /// Evaluate a single parsed dimension using explicit context.
    pub fn evaluate(&self, dim: &ParsedDimension<'_>, ctx: &RuleContext) -> Decision {
        let ctx = RuleContext {
            is_boxed_critical: ctx.is_boxed_critical
                || dim.review_reasons.contains(&ReviewReason::BoxedCritical),
            ..*ctx
        };
        let mut review_reasons: Vec<DecisionReason> = dim
            .review_reasons
            .iter()
            .copied()
            .filter(|reason| *reason != ReviewReason::BoxedCritical)
            .map(DecisionReason::Parse)
            .collect();

        if ctx.is_boxed_critical {
            review_reasons.push(DecisionReason::BoxedCritical);
        }
        if matches!(dim.kind, Kind::GdtFrame | Kind::Thread) {
            push_unique(&mut review_reasons, DecisionReason::RuleRequiresReview);
        }
        if matches!(dim.kind, Kind::Unknown | Kind::GeneralTolerance) {
            if dim.kind == Kind::Unknown && review_reasons.is_empty() {
                review_reasons.push(DecisionReason::UnmatchedDimension);
            }
            return Decision {
                gauge: None,
                matched_by: MatchedBy::Unmatched,
                applied_tolerance_plus_minus: None,
                status: ReviewStatus::NeedsReview,
                review_reasons,
            };
        }

        let (gauge, matched_by, applied_tolerance_plus_minus) = if let Some(kind_rule) =
            self.kind_rules.iter().find(|r| r.kind == dim.kind)
            && !((ctx.is_boxed_critical || dim.tolerance.is_some())
                && matches!(dim.kind, Kind::Length | Kind::Diameter))
        {
            if kind_rule.requires_review {
                push_unique(&mut review_reasons, DecisionReason::RuleRequiresReview);
            }
            (Some(kind_rule.gauge.clone()), MatchedBy::KindRule, None)
        } else if let Some(tol) = dim.tolerance {
            let half_width = (tol.upper - tol.lower) * 0.5;
            let table = if ctx.is_boxed_critical {
                &self.boxed_tolerance_rules
            } else {
                &self.explicit_tolerance_rules
            };
            let rule = match_rule_in(table, half_width);
            if rule.requires_review {
                push_unique(&mut review_reasons, DecisionReason::RuleRequiresReview);
            }
            (
                Some(rule.gauge.clone()),
                MatchedBy::ToleranceRule,
                Some(half_width),
            )
        } else {
            if ctx.conflicting_general_tolerance {
                push_unique(
                    &mut review_reasons,
                    DecisionReason::ConflictingGeneralTolerance,
                );
            }
            if !ctx.is_boxed_critical
                && let Some((limit_mm, gauge)) = &self.general_tolerance.large_nominal
                && dim
                    .nominal
                    .is_some_and(|n| n + TOLERANCE_EPSILON >= *limit_mm)
            {
                (Some(gauge.clone()), MatchedBy::LargeGeneralTolerance, None)
            } else {
                let (half_width, matched_by) = if let Some(tol) = ctx.general_tolerance {
                    (
                        (tol.upper - tol.lower) * 0.5,
                        MatchedBy::PageGeneralToleranceRule,
                    )
                } else {
                    (
                        self.general_tolerance.default_plus_minus,
                        MatchedBy::DefaultGeneralToleranceRule,
                    )
                };
                let rules_table = if ctx.is_boxed_critical {
                    &self.boxed_tolerance_rules
                } else {
                    &self.tolerance_rules
                };
                let rule = match_rule_in(rules_table, half_width);
                if rule.requires_review {
                    push_unique(&mut review_reasons, DecisionReason::RuleRequiresReview);
                }
                (Some(rule.gauge.clone()), matched_by, Some(half_width))
            }
        };

        let gauge = gauge.filter(|name| {
            let allowed = quality::auto_gauge_allowed(
                dim.kind,
                ctx.is_boxed_critical,
                dim.tolerance.is_some(),
                applied_tolerance_plus_minus,
                name,
            );
            if !allowed {
                review_reasons.push(DecisionReason::UnsafeGauge);
            }
            allowed
        });
        let status = if dim.status == Status::NeedsReview || !review_reasons.is_empty() {
            ReviewStatus::NeedsReview
        } else {
            ReviewStatus::Auto
        };

        Decision {
            gauge,
            matched_by,
            applied_tolerance_plus_minus,
            status,
            review_reasons,
        }
    }

    /// Derive page general-tolerance context once and evaluate every region on the page.
    pub fn evaluate_page(&self, dims: &[ParsedDimension<'_>]) -> Vec<Decision> {
        self.evaluate_page_with_options(dims, None, None)
    }

    /// Default general tolerance half-width (± mm) from the YAML config.
    pub fn default_general_tolerance_plus_minus(&self) -> f64 {
        self.general_tolerance.default_plus_minus
    }

    /// Like `evaluate_page`, but a valid user `override_plus_minus` (finite, > 0) replaces
    /// the page/default general tolerance for dimensions without individual tolerances.
    pub fn evaluate_page_with_general_tolerance(
        &self,
        dims: &[ParsedDimension<'_>],
        override_plus_minus: Option<f64>,
    ) -> Vec<Decision> {
        self.evaluate_page_with_options(dims, override_plus_minus, None)
    }

    /// Evaluate a page with optional user general-tolerance override and per-region
    /// boxed critical-dimension flags (`boxed_flags`).
    pub fn evaluate_page_with_options(
        &self,
        dims: &[ParsedDimension<'_>],
        override_plus_minus: Option<f64>,
        boxed_flags: Option<&[bool]>,
    ) -> Vec<Decision> {
        let base_ctx = if let Some(hw) = override_plus_minus.filter(|v| v.is_finite() && *v > 0.0) {
            RuleContext {
                general_tolerance: Some(Tolerance {
                    lower: -hw,
                    upper: hw,
                }),
                conflicting_general_tolerance: false,
                is_boxed_critical: false,
            }
        } else {
            let mut page_tols = dims
                .iter()
                .filter(|d| d.kind == Kind::GeneralTolerance)
                .filter_map(|d| d.tolerance);
            match page_tols.next() {
                None => RuleContext::default(),
                Some(first) => {
                    let conflict = page_tols.any(|other| {
                        (other.lower - first.lower).abs() > TOLERANCE_EPSILON
                            || (other.upper - first.upper).abs() > TOLERANCE_EPSILON
                    });
                    if conflict {
                        RuleContext {
                            general_tolerance: None,
                            conflicting_general_tolerance: true,
                            is_boxed_critical: false,
                        }
                    } else {
                        RuleContext {
                            general_tolerance: Some(first),
                            conflicting_general_tolerance: false,
                            is_boxed_critical: false,
                        }
                    }
                }
            }
        };
        dims.iter()
            .enumerate()
            .map(|(idx, d)| {
                let mut ctx = base_ctx;
                ctx.is_boxed_critical = boxed_flags
                    .and_then(|flags| flags.get(idx).copied())
                    .unwrap_or(false);
                self.evaluate(d, &ctx)
            })
            .collect()
    }

    /// Unique gauge names configured in the loaded YAML, preserving config order.
    pub fn configured_gauges(&self) -> Vec<String> {
        let mut gauges = Vec::new();
        let mut push_unique = |gauge: &str| {
            if !gauges.iter().any(|existing| existing == gauge) {
                gauges.push(gauge.to_owned());
            }
        };
        for kr in &self.kind_rules {
            push_unique(&kr.gauge);
        }
        if let Some((_, large_gauge)) = &self.general_tolerance.large_nominal {
            push_unique(large_gauge);
        }
        for tr in self
            .tolerance_rules
            .iter()
            .chain(&self.explicit_tolerance_rules)
            .chain(&self.boxed_tolerance_rules)
        {
            push_unique(&tr.gauge);
        }
        gauges
    }
}

fn match_rule_in(rules: &[ToleranceRule], half_width: f64) -> &ToleranceRule {
    rules
        .iter()
        .find(|r| {
            r.max_plus_minus.is_none_or(|limit| {
                if r.exclusive {
                    half_width < limit - TOLERANCE_EPSILON
                } else {
                    half_width <= limit + TOLERANCE_EPSILON
                }
            })
        })
        // Validated schemas always end with an unbounded `max_plus_minus: null` bucket.
        .unwrap_or(&rules[rules.len() - 1])
}

fn push_unique(reasons: &mut Vec<DecisionReason>, reason: DecisionReason) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

fn clean_gauge(raw: String) -> Result<String, RuleError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RuleError::EmptyGauge);
    }
    Ok(trimmed.to_owned())
}

fn positive_finite(value: f64, field: &'static str) -> Result<f64, RuleError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(RuleError::InvalidThreshold(field));
    }
    Ok(value)
}

fn clean_note(raw: Option<String>) -> Option<String> {
    raw.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn raw_tolerance_from_config(tr: &ToleranceRuleConfig) -> RawToleranceRule {
    RawToleranceRule {
        max_plus_minus: tr.max_plus_minus,
        exclusive: tr.exclusive,
        gauge: tr.gauge.clone(),
        requires_review: tr.requires_review,
        note: tr.note.clone(),
    }
}

fn tolerance_configs_from_rules(rules: &[ToleranceRule]) -> Vec<ToleranceRuleConfig> {
    rules
        .iter()
        .map(|tr| ToleranceRuleConfig {
            max_plus_minus: tr.max_plus_minus,
            exclusive: tr.exclusive,
            gauge: tr.gauge.clone(),
            requires_review: tr.requires_review,
            note: tr.note.clone(),
        })
        .collect()
}

fn yaml_kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Length => "Length",
        Kind::Diameter => "Diameter",
        Kind::Radius => "Radius",
        Kind::Chamfer => "Chamfer",
        Kind::Angle => "Angle",
        Kind::Thread => "Thread",
        Kind::GdtFrame => "GdtFrame",
        Kind::GeneralTolerance => "GeneralTolerance",
        Kind::Unknown => "Unknown",
    }
}

fn format_yaml_f64(value: f64) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    let text = format!("{normalized}");
    if text.contains('.') || text.contains('e') || text.contains('E') {
        text
    } else {
        format!("{text}.0")
    }
}

fn format_yaml_scalar(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let is_reserved = matches!(
        lower.as_str(),
        "null"
            | "~"
            | "true"
            | "false"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | ".inf"
            | "+.inf"
            | "-.inf"
            | ".nan"
    );
    let has_control = value.chars().any(char::is_control);
    if has_control {
        let mut out = String::from("\"");
        for ch in value.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        return out;
    }
    let starts_special = value.starts_with([
        '-', '?', ':', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', '{', '}', '[', ']', ' ',
        '\t', '#',
    ]);
    let ends_ws = value.ends_with([' ', '\t']);
    let needs_quotes = value.is_empty()
        || is_reserved
        || starts_special
        || ends_ws
        || value.contains('#')
        || value.contains(": ")
        || value.ends_with(':')
        || value.parse::<f64>().is_ok();
    if needs_quotes {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        value.to_owned()
    }
}

fn write_tolerance_section(
    out: &mut String,
    comment: &str,
    key: &str,
    rules: &[ToleranceRuleConfig],
) {
    out.push_str(comment);
    out.push('\n');
    out.push_str(key);
    out.push_str(":\n");
    for tr in rules {
        match tr.max_plus_minus {
            Some(limit) => {
                out.push_str(&format!("  - max_plus_minus: {}\n", format_yaml_f64(limit)))
            }
            None => out.push_str("  - max_plus_minus: null\n"),
        }
        if tr.exclusive {
            out.push_str("    exclusive: true\n");
        }
        out.push_str(&format!("    gauge: {}\n", format_yaml_scalar(&tr.gauge)));
        if tr.requires_review {
            out.push_str("    requires_review: true\n");
        }
        if let Some(note) = &tr.note {
            out.push_str(&format!("    note: {}\n", format_yaml_scalar(note)));
        }
    }
}

fn validate_config(raw: RawRuleConfig) -> Result<RuleEngine, RuleError> {
    if raw.version != 1 {
        return Err(RuleError::UnsupportedVersion(raw.version));
    }

    let mut seen_kinds = HashSet::new();
    let mut kind_rules = Vec::with_capacity(raw.kind_rules.len());
    for kr in raw.kind_rules {
        if matches!(kr.kind, Kind::Unknown | Kind::GeneralTolerance) {
            return Err(RuleError::UnsupportedRuleKind(kr.kind));
        }
        if !seen_kinds.insert(kr.kind) {
            return Err(RuleError::DuplicateKind(kr.kind));
        }
        kind_rules.push(KindRule {
            kind: kr.kind,
            gauge: clean_gauge(kr.gauge)?,
            requires_review: kr.requires_review,
            note: clean_note(kr.note),
        });
    }

    let large_nominal = match (
        raw.general_tolerance.large_nominal_mm,
        raw.general_tolerance.large_nominal_gauge,
    ) {
        (None, None) => None,
        (Some(mm), Some(g)) => Some((
            positive_finite(mm, "general_tolerance.large_nominal_mm")?,
            clean_gauge(g)?,
        )),
        (Some(_), None) => return Err(RuleError::EmptyGauge),
        (None, Some(g)) => {
            let _ = clean_gauge(g)?;
            return Err(RuleError::InvalidThreshold(
                "general_tolerance.large_nominal_mm",
            ));
        }
    };

    let general_tolerance = GeneralToleranceConfig {
        default_plus_minus: positive_finite(
            raw.general_tolerance.default_plus_minus,
            "general_tolerance.default_plus_minus",
        )?,
        large_nominal,
    };

    let tolerance_rules = validate_tolerance_rules(raw.tolerance_rules)?;
    let explicit_tolerance_rules = match raw.explicit_tolerance_rules {
        Some(rules) => validate_tolerance_rules(rules)?,
        None => tolerance_rules.clone(),
    };
    let boxed_tolerance_rules = match raw.boxed_tolerance_rules {
        Some(rules) => validate_tolerance_rules(rules)?,
        None => explicit_tolerance_rules.clone(),
    };

    Ok(RuleEngine {
        kind_rules,
        general_tolerance,
        tolerance_rules,
        explicit_tolerance_rules,
        boxed_tolerance_rules,
    })
}

fn validate_tolerance_rules(raw: Vec<RawToleranceRule>) -> Result<Vec<ToleranceRule>, RuleError> {
    if raw.is_empty() {
        return Err(RuleError::EmptyToleranceRules);
    }
    let last_idx = raw.len() - 1;
    let mut prev_limit: Option<f64> = None;
    let mut tolerance_rules = Vec::with_capacity(raw.len());
    for (idx, tr) in raw.into_iter().enumerate() {
        let note = clean_note(tr.note);
        let gauge = clean_gauge(tr.gauge)?;
        match (idx == last_idx, tr.max_plus_minus) {
            (false, Some(limit)) => {
                let limit = positive_finite(limit, "tolerance_rules.max_plus_minus")?;
                if let Some(prev) = prev_limit
                    && limit <= prev
                {
                    return Err(RuleError::InvalidToleranceOrder);
                }
                prev_limit = Some(limit);
                tolerance_rules.push(ToleranceRule {
                    max_plus_minus: Some(limit),
                    exclusive: tr.exclusive,
                    gauge,
                    requires_review: tr.requires_review,
                    note,
                });
            }
            (true, None) => {
                tolerance_rules.push(ToleranceRule {
                    max_plus_minus: None,
                    exclusive: false,
                    gauge,
                    requires_review: tr.requires_review,
                    note,
                });
            }
            _ => return Err(RuleError::InvalidToleranceOrder),
        }
    }

    Ok(tolerance_rules)
}
