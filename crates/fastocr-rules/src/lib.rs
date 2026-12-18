//! Conservative YAML gauge selection rules for parsed drawing dimensions.
use std::{collections::HashSet, fs::File, io::Read, path::Path};

use fastocr_parse::{Kind, ParsedDimension, ReviewReason, Status, Tolerance};
use serde::{Deserialize, Serialize};
use serde_saphyr::{DuplicateKeyPolicy, Options};
use thiserror::Error;

const MAX_YAML_BYTES: u64 = 1024 * 1024;
const TOLERANCE_EPSILON: f64 = 1e-9;

#[derive(Debug, Error)]
pub enum RuleError {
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
    Unmatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewStatus {
    Auto,
    NeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum DecisionReason {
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
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_YAML_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_YAML_BYTES {
            return Err(RuleError::TooLarge(MAX_YAML_BYTES));
        }
        let text = String::from_utf8(bytes).map_err(|err| RuleError::Parse(err.to_string()))?;
        Self::from_yaml_str(&text)
    }

    /// Evaluate a single parsed dimension using explicit context.
    pub fn evaluate(&self, dim: &ParsedDimension<'_>, ctx: &RuleContext) -> Decision {
        let mut review_reasons: Vec<DecisionReason> = dim
            .review_reasons
            .iter()
            .copied()
            .map(DecisionReason::Parse)
            .collect();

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

        let (gauge, matched_by, applied_tolerance_plus_minus) =
            if let Some(kind_rule) = self.kind_rules.iter().find(|r| r.kind == dim.kind) {
                if kind_rule.requires_review {
                    push_unique(&mut review_reasons, DecisionReason::RuleRequiresReview);
                }
                (Some(kind_rule.gauge.clone()), MatchedBy::KindRule, None)
            } else if let Some(tol) = dim.tolerance {
                let half_width = (tol.upper - tol.lower) * 0.5;
                let rule = match_rule_in(&self.explicit_tolerance_rules, half_width);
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

fn validate_config(raw: RawRuleConfig) -> Result<RuleEngine, RuleError> {
    if raw.version != 1 {
        return Err(RuleError::UnsupportedVersion(raw.version));
    }

    let mut seen_kinds = HashSet::new();
    let mut kind_rules = Vec::with_capacity(raw.kind_rules.len());
    for kr in raw.kind_rules {
        let _ = kr.note;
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
        let _ = tr.note;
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
                });
            }
            (true, None) => {
                tolerance_rules.push(ToleranceRule {
                    max_plus_minus: None,
                    exclusive: false,
                    gauge,
                    requires_review: tr.requires_review,
                });
            }
            _ => return Err(RuleError::InvalidToleranceOrder),
        }
    }

    Ok(tolerance_rules)
}
