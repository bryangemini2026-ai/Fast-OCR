//! Offline self-learning feedback store for user gauge corrections.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::Path,
};

use fastocr_parse::Kind;
use fastocr_parse::ParsedDimension;
use serde::{Deserialize, Serialize};

use crate::{Decision, KindRuleConfig, ReviewStatus, RuleConfig, RuleContext, RuleError};

const MAX_LEARNING_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LEARNING_SAMPLES: usize = 2000;
const LEARNING_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearningConfig {
    pub enabled: bool,
    pub min_samples: usize,
    pub min_confidence: f64,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_samples: 2,
            min_confidence: 0.70,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackSample {
    pub timestamp_ms: u64,
    pub normalized_text: Option<String>,
    pub kind: Kind,
    pub nominal: Option<f64>,
    pub has_explicit_tolerance: bool,
    pub applied_tolerance_plus_minus: Option<f64>,
    pub is_boxed_critical: bool,
    pub base_gauge: Option<String>,
    pub chosen_gauge: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearnedTier {
    ExactText,
    FineFeature,
    CoarseFeature,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearnedPrediction {
    pub gauge: String,
    pub tier: LearnedTier,
    pub support: usize,
    pub confidence: f64,
    pub pattern_key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearnedPatternSummary {
    pub pattern_key: String,
    pub tier: LearnedTier,
    pub condition_label: String,
    pub base_gauge: Option<String>,
    pub learned_gauge: String,
    pub support: usize,
    pub total_votes: usize,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleImprovementSuggestion {
    pub kind: Kind,
    pub current_gauge: Option<String>,
    pub suggested_gauge: String,
    pub support: usize,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearningStore {
    pub version: u32,
    pub config: LearningConfig,
    pub samples: Vec<FeedbackSample>,
}

impl Default for LearningStore {
    fn default() -> Self {
        Self {
            version: LEARNING_SCHEMA_VERSION,
            config: LearningConfig::default(),
            samples: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ExactKey {
    norm_text: String,
    has_explicit_tolerance: bool,
    tol_bucket: &'static str,
    is_boxed_critical: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FineKey {
    kind: &'static str,
    has_explicit_tolerance: bool,
    tol_bucket: &'static str,
    nominal_bucket: &'static str,
    is_boxed_critical: bool,
    base_gauge: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CoarseKey {
    kind: &'static str,
    has_explicit_tolerance: bool,
    tol_bucket: &'static str,
    is_boxed_critical: bool,
    base_gauge: String,
}

impl LearningStore {
    /// Normalize dimension OCR text into a canonical key (collapsed spaces, ASCII uppercase).
    pub fn normalize_text(raw: Option<&str>) -> Option<String> {
        let raw = raw?;
        let mut out = String::with_capacity(raw.len());
        let mut prev_space = true;
        for ch in raw.chars() {
            if ch.is_control() {
                continue;
            }
            if ch.is_whitespace() {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(ch.to_ascii_uppercase());
                prev_space = false;
            }
        }
        let trimmed = out.trim().to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    /// Load learning history from disk (`<= 4 MiB`); falls back to an empty default store on error.
    pub fn load_file(path: impl AsRef<Path>) -> Self {
        let Ok(file) = File::open(path) else {
            return Self::default();
        };
        let mut bytes = Vec::new();
        if file
            .take(MAX_LEARNING_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_LEARNING_BYTES
        {
            return Self::default();
        }
        let Ok(mut store) = serde_json::from_slice::<Self>(&bytes) else {
            return Self::default();
        };
        if store.version != LEARNING_SCHEMA_VERSION {
            return Self::default();
        }
        store.sanitize();
        store
    }

    /// Save accumulated learning samples and settings as UTF-8 JSON.
    pub fn save_file(&self, path: impl AsRef<Path>) -> Result<(), RuleError> {
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|err| RuleError::Parse(err.to_string()))?;
        fs::write(path_ref, json.as_bytes())?;
        Ok(())
    }

    /// Append one user feedback correction, keeping at most `MAX_LEARNING_SAMPLES`.
    pub fn record_sample(&mut self, mut sample: FeedbackSample) {
        let chosen = sample.chosen_gauge.trim().to_owned();
        if chosen.is_empty() {
            return;
        }
        sample.chosen_gauge = chosen;
        sample.normalized_text = Self::normalize_text(sample.normalized_text.as_deref());
        sample.base_gauge = sample
            .base_gauge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        sample.nominal = sample.nominal.filter(|v| v.is_finite());
        sample.applied_tolerance_plus_minus = sample
            .applied_tolerance_plus_minus
            .filter(|v| v.is_finite() && *v > 0.0);

        self.samples.push(sample);
        if self.samples.len() > MAX_LEARNING_SAMPLES {
            let excess = self.samples.len() - MAX_LEARNING_SAMPLES;
            self.samples.drain(0..excess);
        }
    }

    /// Remove up to `count` most-recent feedback samples (used when rolling back actions).
    pub fn pop_recent(&mut self, count: usize) -> usize {
        let take = count.min(self.samples.len());
        let new_len = self.samples.len() - take;
        self.samples.truncate(new_len);
        take
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Remove all samples matching `pattern_key`; returns the removed count.
    pub fn remove_pattern(&mut self, pattern_key: &str) -> usize {
        let before = self.samples.len();
        self.samples.retain(|sample| {
            exact_key_for_sample(sample)
                .map(|k| encode_exact_key(&k))
                .as_deref()
                != Some(pattern_key)
                && fine_key_for_sample(sample)
                    .map(|k| encode_fine_key(&k))
                    .as_deref()
                    != Some(pattern_key)
                && coarse_key_for_sample(sample)
                    .map(|k| encode_coarse_key(&k))
                    .as_deref()
                    != Some(pattern_key)
        });
        before.saturating_sub(self.samples.len())
    }

    /// Predict a learned gauge override for one evaluated dimension, or `None` when no active
    /// pattern strongly disagrees with `base_gauge`.
    pub fn predict(
        &self,
        parsed: &ParsedDimension<'_>,
        ctx: &RuleContext,
        base_gauge: Option<&str>,
        applied_tolerance_plus_minus: Option<f64>,
    ) -> Option<LearnedPrediction> {
        if !self.config.enabled || self.samples.is_empty() {
            return None;
        }
        let min_conf = clamp_confidence(self.config.min_confidence);
        let min_samples = self.config.min_samples.max(1);
        let has_explicit_tol = parsed.tolerance.is_some();
        let tol_hw = effective_tolerance_half_width(parsed, ctx, applied_tolerance_plus_minus);
        let tb = tol_bucket(tol_hw);
        let nb = nominal_bucket(parsed.nominal);
        let base_str = base_gauge.map(str::trim).filter(|s| !s.is_empty());

        // Tier 1: Exact normalized callout + tolerance/box context (learns immediately from 1 fix).
        if let Some(norm_text) = Self::normalize_text(parsed.raw_text) {
            let target_key = ExactKey {
                norm_text,
                has_explicit_tolerance: has_explicit_tol,
                tol_bucket: tb,
                is_boxed_critical: ctx.is_boxed_critical,
            };
            let matches: Vec<&FeedbackSample> = self
                .samples
                .iter()
                .filter(|s| exact_key_for_sample(s).as_ref() == Some(&target_key))
                .collect();
            if let Some(pred) = evaluate_group_prediction(
                &matches,
                1,
                min_conf,
                base_str,
                LearnedTier::ExactText,
                encode_exact_key(&target_key),
            ) {
                return Some(pred);
            }
        }

        if parsed.kind == Kind::Unknown || parsed.kind == Kind::GeneralTolerance {
            return None;
        }

        let base_key = base_str.unwrap_or("").to_owned();
        let kind_str = kind_tag(parsed.kind);

        // Tier 2: Fine feature bucket (kind + explicit tol + tol bucket + nominal bucket + boxed + base).
        let fine_key = FineKey {
            kind: kind_str,
            has_explicit_tolerance: has_explicit_tol,
            tol_bucket: tb,
            nominal_bucket: nb,
            is_boxed_critical: ctx.is_boxed_critical,
            base_gauge: base_key.clone(),
        };
        let fine_matches: Vec<&FeedbackSample> = self
            .samples
            .iter()
            .filter(|s| fine_key_for_sample(s).as_ref() == Some(&fine_key))
            .collect();
        if let Some(pred) = evaluate_group_prediction(
            &fine_matches,
            min_samples,
            min_conf,
            base_str,
            LearnedTier::FineFeature,
            encode_fine_key(&fine_key),
        ) {
            return Some(pred);
        }

        // Tier 3: Coarse feature bucket (kind + explicit tol + tol bucket + boxed + base).
        let coarse_key = CoarseKey {
            kind: kind_str,
            has_explicit_tolerance: has_explicit_tol,
            tol_bucket: tb,
            is_boxed_critical: ctx.is_boxed_critical,
            base_gauge: base_key,
        };
        let coarse_matches: Vec<&FeedbackSample> = self
            .samples
            .iter()
            .filter(|s| coarse_key_for_sample(s).as_ref() == Some(&coarse_key))
            .collect();
        evaluate_group_prediction(
            &coarse_matches,
            min_samples,
            min_conf,
            base_str,
            LearnedTier::CoarseFeature,
            encode_coarse_key(&coarse_key),
        )
    }

    /// Apply learned recommendation to a base YAML `Decision`, never relaxing `NeedsReview`.
    pub fn apply_to_decision(
        &self,
        parsed: &ParsedDimension<'_>,
        ctx: &RuleContext,
        decision: &mut Decision,
    ) -> Option<LearnedPrediction> {
        let pred = self.predict(
            parsed,
            ctx,
            decision.gauge.as_deref(),
            decision.applied_tolerance_plus_minus,
        )?;
        decision.gauge = Some(pred.gauge.clone());
        decision.matched_by = crate::MatchedBy::LearnedFeedback;
        if parsed.status == fastocr_parse::Status::NeedsReview
            || !decision.review_reasons.is_empty()
        {
            decision.status = ReviewStatus::NeedsReview;
        }
        Some(pred)
    }

    /// List all currently active learned patterns for UI inspection and management.
    pub fn summarize_patterns(&self) -> Vec<LearnedPatternSummary> {
        if self.samples.is_empty() {
            return Vec::new();
        }
        let min_conf = clamp_confidence(self.config.min_confidence);
        let min_samples = self.config.min_samples.max(1);
        let mut out = Vec::new();

        let mut exact_groups: BTreeMap<ExactKey, Vec<&FeedbackSample>> = BTreeMap::new();
        let mut fine_groups: BTreeMap<FineKey, Vec<&FeedbackSample>> = BTreeMap::new();
        let mut coarse_groups: BTreeMap<CoarseKey, Vec<&FeedbackSample>> = BTreeMap::new();

        for s in &self.samples {
            if let Some(k) = exact_key_for_sample(s) {
                exact_groups.entry(k).or_default().push(s);
            }
            if let Some(k) = fine_key_for_sample(s) {
                fine_groups.entry(k).or_default().push(s);
            }
            if let Some(k) = coarse_key_for_sample(s) {
                coarse_groups.entry(k).or_default().push(s);
            }
        }

        for (key, group) in exact_groups {
            let latest_base = group.last().and_then(|s| s.base_gauge.clone());
            if let Some((gauge, support, conf)) =
                compute_group_winner(&group, 1, min_conf, latest_base.as_deref())
            {
                let ctx = format_context_tags(
                    key.has_explicit_tolerance,
                    key.tol_bucket,
                    None,
                    key.is_boxed_critical,
                );
                let condition_label = if ctx.is_empty() {
                    format!("원문 \"{}\"", key.norm_text)
                } else {
                    format!("원문 \"{}\" ({ctx})", key.norm_text)
                };
                out.push(LearnedPatternSummary {
                    pattern_key: encode_exact_key(&key),
                    tier: LearnedTier::ExactText,
                    condition_label,
                    base_gauge: latest_base,
                    learned_gauge: gauge,
                    support,
                    total_votes: group.len(),
                    confidence: conf,
                });
            }
        }

        for (key, group) in fine_groups {
            let base_opt = (!key.base_gauge.is_empty()).then(|| key.base_gauge.clone());
            if let Some((gauge, support, conf)) =
                compute_group_winner(&group, min_samples, min_conf, base_opt.as_deref())
            {
                let ctx = format_context_tags(
                    key.has_explicit_tolerance,
                    key.tol_bucket,
                    Some(key.nominal_bucket),
                    key.is_boxed_critical,
                );
                let condition_label = format!("{} ({ctx})", kind_korean_label(key.kind));
                out.push(LearnedPatternSummary {
                    pattern_key: encode_fine_key(&key),
                    tier: LearnedTier::FineFeature,
                    condition_label,
                    base_gauge: base_opt,
                    learned_gauge: gauge,
                    support,
                    total_votes: group.len(),
                    confidence: conf,
                });
            }
        }

        for (key, group) in coarse_groups {
            let base_opt = (!key.base_gauge.is_empty()).then(|| key.base_gauge.clone());
            if let Some((gauge, support, conf)) =
                compute_group_winner(&group, min_samples, min_conf, base_opt.as_deref())
            {
                let ctx = format_context_tags(
                    key.has_explicit_tolerance,
                    key.tol_bucket,
                    None,
                    key.is_boxed_critical,
                );
                let condition_label = format!("{} ({ctx})", kind_korean_label(key.kind));
                out.push(LearnedPatternSummary {
                    pattern_key: encode_coarse_key(&key),
                    tier: LearnedTier::CoarseFeature,
                    condition_label,
                    base_gauge: base_opt,
                    learned_gauge: gauge,
                    support,
                    total_votes: group.len(),
                    confidence: conf,
                });
            }
        }

        out.sort_by(|a, b| {
            tier_rank(a.tier)
                .cmp(&tier_rank(b.tier))
                .then_with(|| b.support.cmp(&a.support))
                .then_with(|| a.condition_label.cmp(&b.condition_label))
        });
        out
    }

    /// Suggest durable `kind_rules` updates in `config` when user feedback strongly favors a
    /// different default gauge (`support >= 3` and `confidence >= 0.75`).
    pub fn suggest_yaml_improvements(&self, config: &RuleConfig) -> Vec<RuleImprovementSuggestion> {
        let candidate_kinds = [
            Kind::Radius,
            Kind::Chamfer,
            Kind::Angle,
            Kind::GdtFrame,
            Kind::Thread,
        ];
        let mut suggestions = Vec::new();

        for kind in candidate_kinds {
            let group: Vec<&FeedbackSample> =
                self.samples.iter().filter(|s| s.kind == kind).collect();
            if group.len() < 3 {
                continue;
            }
            let current_gauge = config
                .kind_rules
                .iter()
                .find(|kr: &&KindRuleConfig| kr.kind == kind)
                .map(|kr| kr.gauge.clone());
            if let Some((suggested_gauge, support, confidence)) =
                compute_group_winner(&group, 3, 0.75, current_gauge.as_deref())
            {
                suggestions.push(RuleImprovementSuggestion {
                    kind,
                    current_gauge,
                    suggested_gauge,
                    support,
                    confidence,
                });
            }
        }
        suggestions
    }

    fn sanitize(&mut self) {
        self.config.min_samples = self.config.min_samples.clamp(1, 20);
        self.config.min_confidence = clamp_confidence(self.config.min_confidence);
        self.samples.retain(|s| !s.chosen_gauge.trim().is_empty());
        for s in &mut self.samples {
            s.chosen_gauge = s.chosen_gauge.trim().to_owned();
            s.normalized_text = Self::normalize_text(s.normalized_text.as_deref());
            s.base_gauge = s
                .base_gauge
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .map(str::to_owned);
        }
        if self.samples.len() > MAX_LEARNING_SAMPLES {
            let excess = self.samples.len() - MAX_LEARNING_SAMPLES;
            self.samples.drain(0..excess);
        }
    }
}

fn clamp_confidence(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.5, 1.0)
    } else {
        0.70
    }
}

fn tier_rank(tier: LearnedTier) -> u8 {
    match tier {
        LearnedTier::ExactText => 0,
        LearnedTier::FineFeature => 1,
        LearnedTier::CoarseFeature => 2,
    }
}

fn effective_tolerance_half_width(
    parsed: &ParsedDimension<'_>,
    ctx: &RuleContext,
    decision_tol_hw: Option<f64>,
) -> Option<f64> {
    if let Some(hw) = decision_tol_hw.filter(|v| v.is_finite() && *v > 0.0) {
        return Some(hw);
    }
    if let Some(tol) = parsed.tolerance.or(ctx.general_tolerance) {
        let hw = (tol.upper - tol.lower) * 0.5;
        if hw.is_finite() && hw > 0.0 {
            return Some(hw);
        }
    }
    None
}

fn tol_bucket(half_width: Option<f64>) -> &'static str {
    let Some(hw) = half_width.filter(|v| v.is_finite() && *v > 0.0) else {
        return "none";
    };
    const EPS: f64 = 1e-9;
    if hw <= 0.01 + EPS {
        "<=0.01"
    } else if hw <= 0.03 + EPS {
        "<=0.03"
    } else if hw <= 0.05 + EPS {
        "<=0.05"
    } else if hw <= 0.1 + EPS {
        "<=0.1"
    } else if hw <= 0.3 + EPS {
        "<=0.3"
    } else if hw <= 0.5 + EPS {
        "<=0.5"
    } else if hw < 2.0 - EPS {
        "<2.0"
    } else {
        ">=2.0"
    }
}

fn nominal_bucket(nominal: Option<f64>) -> &'static str {
    let Some(n) = nominal.filter(|v| v.is_finite() && *v >= 0.0) else {
        return "none";
    };
    if n < 10.0 {
        "<10"
    } else if n < 50.0 {
        "10..50"
    } else if n < 150.0 {
        "50..150"
    } else if n < 300.0 {
        "150..300"
    } else {
        ">=300"
    }
}

fn kind_tag(kind: Kind) -> &'static str {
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

fn kind_korean_label(kind_str: &str) -> &'static str {
    match kind_str {
        "Length" => "길이(Length)",
        "Diameter" => "지름(Diameter)",
        "Radius" => "반지름(R)",
        "Chamfer" => "모따기(C)",
        "Angle" => "각도(°)",
        "Thread" => "나사(M)",
        "GdtFrame" => "기하공차(GD&T)",
        _ => "기타",
    }
}

fn exact_key_for_sample(sample: &FeedbackSample) -> Option<ExactKey> {
    let norm_text = LearningStore::normalize_text(sample.normalized_text.as_deref())?;
    Some(ExactKey {
        norm_text,
        has_explicit_tolerance: sample.has_explicit_tolerance,
        tol_bucket: tol_bucket(sample.applied_tolerance_plus_minus),
        is_boxed_critical: sample.is_boxed_critical,
    })
}

fn fine_key_for_sample(sample: &FeedbackSample) -> Option<FineKey> {
    if matches!(sample.kind, Kind::Unknown | Kind::GeneralTolerance) {
        return None;
    }
    Some(FineKey {
        kind: kind_tag(sample.kind),
        has_explicit_tolerance: sample.has_explicit_tolerance,
        tol_bucket: tol_bucket(sample.applied_tolerance_plus_minus),
        nominal_bucket: nominal_bucket(sample.nominal),
        is_boxed_critical: sample.is_boxed_critical,
        base_gauge: sample
            .base_gauge
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned(),
    })
}

fn coarse_key_for_sample(sample: &FeedbackSample) -> Option<CoarseKey> {
    if matches!(sample.kind, Kind::Unknown | Kind::GeneralTolerance) {
        return None;
    }
    Some(CoarseKey {
        kind: kind_tag(sample.kind),
        has_explicit_tolerance: sample.has_explicit_tolerance,
        tol_bucket: tol_bucket(sample.applied_tolerance_plus_minus),
        is_boxed_critical: sample.is_boxed_critical,
        base_gauge: sample
            .base_gauge
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned(),
    })
}

fn encode_exact_key(k: &ExactKey) -> String {
    format!(
        "exact|{}|{}|{}|{}",
        k.norm_text, k.has_explicit_tolerance, k.tol_bucket, k.is_boxed_critical
    )
}

fn encode_fine_key(k: &FineKey) -> String {
    format!(
        "fine|{}|{}|{}|{}|{}|{}",
        k.kind,
        k.has_explicit_tolerance,
        k.tol_bucket,
        k.nominal_bucket,
        k.is_boxed_critical,
        k.base_gauge
    )
}

fn encode_coarse_key(k: &CoarseKey) -> String {
    format!(
        "coarse|{}|{}|{}|{}|{}",
        k.kind, k.has_explicit_tolerance, k.tol_bucket, k.is_boxed_critical, k.base_gauge
    )
}

fn format_context_tags(
    has_explicit_tolerance: bool,
    tol_bkt: &str,
    nom_bkt: Option<&str>,
    is_boxed_critical: bool,
) -> String {
    let mut parts = Vec::new();
    if has_explicit_tolerance {
        parts.push(format!("개별공차 {tol_bkt}"));
    } else if tol_bkt != "none" {
        parts.push(format!("일반공차 {tol_bkt}"));
    }
    if let Some(nb) = nom_bkt
        && nb != "none"
    {
        parts.push(format!("치수 {nb}mm"));
    }
    if is_boxed_critical {
        parts.push("사각박스".to_owned());
    }
    parts.join(" · ")
}

fn compute_group_winner(
    matches: &[&FeedbackSample],
    min_support: usize,
    min_confidence: f64,
    base_gauge: Option<&str>,
) -> Option<(String, usize, f64)> {
    if matches.len() < min_support {
        return None;
    }
    let total_samples = matches.len();
    let mut weighted_votes: BTreeMap<&str, f64> = BTreeMap::new();
    let mut raw_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut total_weight = 0.0_f64;

    for (idx, sample) in matches.iter().enumerate() {
        let age = total_samples.saturating_sub(1).saturating_sub(idx);
        let weight = 0.90_f64.powi(age.min(200) as i32).max(0.15);
        let gauge = sample.chosen_gauge.as_str();
        *weighted_votes.entry(gauge).or_insert(0.0) += weight;
        *raw_counts.entry(gauge).or_insert(0) += 1;
        total_weight += weight;
    }

    if total_weight <= 0.0 {
        return None;
    }

    let (best_gauge, best_weight) = weighted_votes
        .into_iter()
        .max_by(|(ga, wa), (gb, wb)| wa.total_cmp(wb).then_with(|| ga.cmp(gb)))?;
    let support = raw_counts.get(best_gauge).copied().unwrap_or(0);
    let confidence = best_weight / total_weight;

    if support < min_support || confidence + 1e-9 < min_confidence {
        return None;
    }
    if base_gauge.is_some_and(|b| b == best_gauge) {
        return None;
    }

    Some((best_gauge.to_owned(), support, confidence))
}

fn evaluate_group_prediction(
    matches: &[&FeedbackSample],
    min_support: usize,
    min_confidence: f64,
    base_gauge: Option<&str>,
    tier: LearnedTier,
    pattern_key: String,
) -> Option<LearnedPrediction> {
    let (gauge, support, confidence) =
        compute_group_winner(matches, min_support, min_confidence, base_gauge)?;
    Some(LearnedPrediction {
        gauge,
        tier,
        support,
        confidence,
        pattern_key,
    })
}
