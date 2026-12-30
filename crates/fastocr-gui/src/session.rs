//! Headless inspection session state shared between the GUI and CI tests.
use std::{
    collections::BTreeSet,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use fastocr_ocr::{
    IncrementalRegionAnalyzer, OcrEngine, OcrProgress, Point as OcrPoint, Region, analyze_regions,
    is_boxed_critical_dimension, is_bracketed_critical_text, keep_dimension,
    merge_adjacent_stacked_tolerances, parse_drawing_region,
};
use fastocr_parse::{
    ExclusionZone, Kind, ParsedDimension, ReviewReason, Tolerance, detect_notes_zones,
};
use fastocr_preprocess::{pages, pages_with_password};
use fastocr_render::{
    AnnotationItem, DocumentAnnotation, FontFace, InspectionStatus, PageAnnotation, Point,
    RenderOptions, render_page_overlay, write_csv_file,
};
use fastocr_rules::{
    DecisionReason, FeedbackSample, LearningStore, MatchedBy, RuleContext, RuleEngine,
    quality::{auto_gauge_allowed, manual_gauge_allowed},
};
use image::{ImageFormat, RgbImage, imageops};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    All,
    NeedsReview,
    Auto,
    Confirmed,
}

#[derive(Debug, Clone)]
pub struct LoadedPage {
    pub page: usize,
    pub raw_image: Arc<RgbImage>,
}

/// Incremental UI updates emitted while recognizing a single drawing page.
#[derive(Debug, Clone)]
pub enum PageStreamUpdate {
    Detected {
        polygons: Vec<Vec<Point>>,
        chunk_size: usize,
    },
    LiveBatch {
        new_items: Vec<AnnotationItem>,
        processed: usize,
        total: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionCounts {
    pub total: usize,
    pub auto: usize,
    pub needs_review: usize,
    pub confirmed: usize,
    pub manual_overrides: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReevalSummary {
    pub updated_items: usize,
    pub preserved_items: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSummary {
    pub output_dir: PathBuf,
    pub pages: usize,
    pub total_items: usize,
    pub confirmed_items: usize,
}

const MAX_UNDO_HISTORY: usize = 64;

#[derive(Debug, Clone)]
struct UndoEntry {
    label: String,
    pages: Vec<PageAnnotation>,
    current_page_idx: usize,
    selected_item_id: Option<usize>,
    selected_item_ids: BTreeSet<usize>,
    is_marked: bool,
    dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualAddOutcome {
    pub item_id: usize,
    pub recognized_text: Option<String>,
    pub assigned_gauge: Option<String>,
    pub ocr_error: Option<String>,
}

pub struct ReviewSession {
    pub document: DocumentAnnotation,
    pub raw_pages: Vec<LoadedPage>,
    pub has_clean_base_images: bool,
    pub is_marked: bool,
    pub rules_path: PathBuf,
    pub available_gauges: Vec<String>,
    pub current_page_idx: usize,
    pub selected_item_id: Option<usize>,
    pub selected_item_ids: BTreeSet<usize>,
    pub filter: StatusFilter,
    pub dirty: bool,
    undo_stack: Vec<UndoEntry>,
    revision: u64,
}

impl ReviewSession {
    /// Decode a multipage TIFF, run OCR + parsing + YAML rules, and open an editable session.
    pub fn from_tiff(
        tiff_path: &Path,
        rules_path: PathBuf,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
    ) -> Result<Self> {
        Self::from_tiff_with_progress(tiff_path, rules_path, rules, engine, |_| {})
    }

    /// Decode a multipage TIFF/PDF/image while reporting 1-based page numbers before recognizing each page.
    pub fn from_tiff_with_progress<F>(
        tiff_path: &Path,
        rules_path: PathBuf,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        on_progress: F,
    ) -> Result<Self>
    where
        F: FnMut(usize),
    {
        Self::from_tiff_with_progress_and_password(
            tiff_path,
            rules_path,
            rules,
            engine,
            None,
            on_progress,
        )
    }

    /// Recognize dimensions and evaluate YAML rules for one already-decoded drawing page,
    /// filtering out non-dimension text by default.
    pub fn recognize_page(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
    ) -> Result<PageAnnotation> {
        let (annotation, _) = Self::recognize_page_with_filter(page, dpi, rules, engine, true)?;
        Ok(annotation)
    }

    /// Recognize dimensions and evaluate YAML rules, returning the page annotations and the count of filtered non-dimension regions.
    pub fn recognize_page_with_filter(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        filter_non_dimensions: bool,
    ) -> Result<(PageAnnotation, usize)> {
        Self::recognize_page_with_options(page, dpi, rules, engine, filter_non_dimensions, None)
    }

    /// Like `recognize_page_with_filter`, with an optional user general tolerance (± mm).
    pub fn recognize_page_with_options(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        filter_non_dimensions: bool,
        general_tolerance_override: Option<f64>,
    ) -> Result<(PageAnnotation, usize)> {
        Self::recognize_page_streaming(
            page,
            dpi,
            rules,
            engine,
            filter_non_dimensions,
            general_tolerance_override,
            |_| {},
        )
    }

    /// Recognize a page incrementally, emitting detection polygons and live evaluated items per chunk,
    /// followed by the authoritative full-page evaluated `PageAnnotation`.
    pub fn recognize_page_streaming<F>(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        filter_non_dimensions: bool,
        general_tolerance_override: Option<f64>,
        on_update: F,
    ) -> Result<(PageAnnotation, usize)>
    where
        F: FnMut(PageStreamUpdate),
    {
        Self::recognize_page_streaming_with_learning(
            page,
            dpi,
            rules,
            engine,
            filter_non_dimensions,
            general_tolerance_override,
            None,
            on_update,
        )
    }

    /// Like `recognize_page_streaming`, additionally applying an optional `LearningStore`
    /// after YAML rule evaluation.
    #[allow(clippy::too_many_arguments)]
    pub fn recognize_page_streaming_with_learning<F>(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        filter_non_dimensions: bool,
        general_tolerance_override: Option<f64>,
        learning: Option<&LearningStore>,
        on_update: F,
    ) -> Result<(PageAnnotation, usize)>
    where
        F: FnMut(PageStreamUpdate),
    {
        Self::recognize_page_streaming_with_learning_and_exclusions(
            page,
            dpi,
            rules,
            engine,
            filter_non_dimensions,
            general_tolerance_override,
            learning,
            &[],
            on_update,
        )
    }

    /// Like `recognize_page_streaming_with_learning`, unconditionally skipping regions whose
    /// polygon center lies inside any zone in `user_exclusions`.
    #[allow(clippy::too_many_arguments)]
    pub fn recognize_page_streaming_with_learning_and_exclusions<F>(
        page: &LoadedPage,
        dpi: Option<(f64, f64)>,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        filter_non_dimensions: bool,
        general_tolerance_override: Option<f64>,
        learning: Option<&LearningStore>,
        user_exclusions: &[ExclusionZone],
        mut on_update: F,
    ) -> Result<(PageAnnotation, usize)>
    where
        F: FnMut(PageStreamUpdate),
    {
        let (pw, ph) = page.raw_image.dimensions();
        let has_override = general_tolerance_override.is_some_and(|v| v.is_finite() && v > 0.0);
        let mut live_ctx = match general_tolerance_override.filter(|v| v.is_finite() && *v > 0.0) {
            Some(hw) => RuleContext {
                general_tolerance: Some(Tolerance {
                    lower: -hw,
                    upper: hw,
                }),
                conflicting_general_tolerance: false,
                is_boxed_critical: false,
            },
            None => RuleContext::default(),
        };
        let mut next_id = 1usize;
        let mut stream_regions: Vec<Region> = Vec::new();
        let mut region_analyzer = IncrementalRegionAnalyzer::default();
        let mut stream_boxed: Vec<bool> = Vec::new();

        let regions = engine
            .recognize_streaming(&page.raw_image, &mut |progress| match progress {
                OcrProgress::Detected {
                    polygons,
                    chunk_size,
                } => {
                    let render_polys = polygons
                        .into_iter()
                        .map(|poly| {
                            poly.into_iter()
                                .map(|pt| Point { x: pt.x, y: pt.y })
                                .collect()
                        })
                        .collect();
                    on_update(PageStreamUpdate::Detected {
                        polygons: render_polys,
                        chunk_size,
                    });
                }
                OcrProgress::Batch {
                    regions,
                    processed,
                    total,
                } => {
                    stream_regions.extend(regions.iter().cloned());
                    let analysis = region_analyzer.analyze_new(&page.raw_image, &stream_regions);
                    let all_boxes = analysis.boxes;
                    let live_notes_zones = if filter_non_dimensions {
                        detect_notes_zones(&all_boxes, pw as f32, ph as f32)
                    } else {
                        Vec::new()
                    };
                    let chunk_parsed = &analysis.parsed;
                    let chunk_boxed: Vec<bool> = regions
                        .iter()
                        .map(|region| {
                            is_boxed_critical_dimension(
                                &page.raw_image,
                                &region.polygon,
                                region.text.as_deref(),
                            )
                        })
                        .collect();
                    stream_boxed.extend_from_slice(&chunk_boxed);

                    if !has_override {
                        for parsed in chunk_parsed {
                            if parsed.kind == Kind::GeneralTolerance
                                && let Some(tol) = parsed.tolerance
                            {
                                if live_ctx.conflicting_general_tolerance {
                                    continue;
                                }
                                if let Some(first) = live_ctx.general_tolerance {
                                    if (tol.lower - first.lower).abs() > 1e-9
                                        || (tol.upper - first.upper).abs() > 1e-9
                                    {
                                        live_ctx.general_tolerance = None;
                                        live_ctx.conflicting_general_tolerance = true;
                                    }
                                } else {
                                    live_ctx.general_tolerance = Some(tol);
                                }
                            }
                        }
                    }

                    let mut new_items = Vec::new();
                    for (idx, (region, parsed)) in
                        regions.iter().zip(chunk_parsed.iter()).enumerate()
                    {
                        if analysis.symbol_only[idx]
                            || region_center_in_zones(region, user_exclusions)
                            || !should_keep_region(
                                &page.raw_image,
                                region,
                                parsed,
                                filter_non_dimensions,
                                &live_notes_zones,
                            )
                        {
                            continue;
                        }
                        let mut item_ctx = live_ctx;
                        item_ctx.is_boxed_critical = chunk_boxed[idx];
                        let mut decision = rules.evaluate(parsed, &item_ctx);
                        if let Some(store) = learning {
                            store.apply_to_decision(parsed, &item_ctx, &mut decision);
                        }
                        let polygon = region
                            .polygon
                            .iter()
                            .map(|pt| Point { x: pt.x, y: pt.y })
                            .collect();
                        let id = next_id;
                        next_id += 1;
                        new_items.push(
                            AnnotationItem::from_evaluated(
                                id,
                                page.page,
                                polygon,
                                region.text.clone(),
                                region.detection_confidence,
                                region.recognition_confidence,
                                parsed,
                                &decision,
                            )
                            .with_ocr_source(region.ocr_source.clone()),
                        );
                    }
                    on_update(PageStreamUpdate::LiveBatch {
                        new_items,
                        processed,
                        total,
                    });
                }
            })
            .with_context(|| format!("도면 {}페이지 OCR 실패", page.page))?;

        let regions = merge_adjacent_stacked_tolerances(regions);
        let analysis = analyze_regions(&page.raw_image, &regions);
        let all_boxes = analysis.boxes;
        let parsed_dims = analysis.parsed;
        // Regions that survive streaming unchanged reuse the boxed flag computed once per chunk;
        // merged or post-processed regions reuse matching entries and only scan new/changed boxes.
        let boxed_flags: Vec<bool> = if regions.len() == stream_boxed.len()
            && regions == stream_regions
        {
            stream_boxed
        } else {
            let poly_key = |poly: &[OcrPoint]| -> Vec<(u32, u32)> {
                poly.iter()
                    .map(|p| (p.x.to_bits(), p.y.to_bits()))
                    .collect()
            };
            let mut cached_boxed = std::collections::HashMap::with_capacity(stream_regions.len());
            for (sr, &boxed) in stream_regions.iter().zip(stream_boxed.iter()) {
                cached_boxed.insert((sr.text.as_deref(), poly_key(&sr.polygon)), boxed);
            }
            regions
                .iter()
                .map(|r| {
                    if let Some(&b) = cached_boxed.get(&(r.text.as_deref(), poly_key(&r.polygon))) {
                        b
                    } else {
                        is_boxed_critical_dimension(&page.raw_image, &r.polygon, r.text.as_deref())
                    }
                })
                .collect()
        };
        let mut decisions = rules.evaluate_page_with_options(
            &parsed_dims,
            general_tolerance_override,
            Some(&boxed_flags),
        );
        if let Some(store) = learning {
            let final_ctx = derive_page_rule_context(&parsed_dims, general_tolerance_override);
            for ((parsed, &boxed), decision) in parsed_dims
                .iter()
                .zip(boxed_flags.iter())
                .zip(decisions.iter_mut())
            {
                let mut item_ctx = final_ctx;
                item_ctx.is_boxed_critical = boxed;
                store.apply_to_decision(parsed, &item_ctx, decision);
            }
        }
        let notes_zones = if filter_non_dimensions {
            detect_notes_zones(&all_boxes, pw as f32, ph as f32)
        } else {
            Vec::new()
        };

        let mut items = Vec::with_capacity(regions.len());
        let mut filtered_out = 0usize;
        for (idx, ((region, parsed), decision)) in regions
            .iter()
            .zip(parsed_dims.iter())
            .zip(decisions.iter())
            .enumerate()
        {
            if analysis.symbol_only[idx]
                || region_center_in_zones(region, user_exclusions)
                || !should_keep_region(
                    &page.raw_image,
                    region,
                    parsed,
                    filter_non_dimensions,
                    &notes_zones,
                )
            {
                filtered_out += 1;
                continue;
            }
            let polygon = region
                .polygon
                .iter()
                .map(|pt| Point { x: pt.x, y: pt.y })
                .collect();
            let id = items.len() + 1;
            items.push(
                AnnotationItem::from_evaluated(
                    id,
                    page.page,
                    polygon,
                    region.text.clone(),
                    region.detection_confidence,
                    region.recognition_confidence,
                    parsed,
                    decision,
                )
                .with_ocr_source(region.ocr_source.clone()),
            );
        }

        Ok((
            PageAnnotation {
                page: page.page,
                width_px: pw,
                height_px: ph,
                dpi,
                image_file: None,
                items,
            },
            filtered_out,
        ))
    }

    /// Decode a multipage TIFF/PDF/image without running OCR so the user can inspect pages first.
    pub fn open_unmarked_with_password(
        tiff_path: &Path,
        rules_path: PathBuf,
        rules: &RuleEngine,
        pdf_password: Option<&str>,
    ) -> Result<Self> {
        let file = File::open(tiff_path)
            .with_context(|| format!("도면 파일을 열 수 없습니다: {}", tiff_path.display()))?;

        let mut raw_pages = Vec::new();
        let mut page_annotations = Vec::new();

        for page_result in pages_with_password(file, pdf_password)? {
            let page = page_result?;
            page_annotations.push(PageAnnotation {
                page: page.number,
                width_px: page.image.width(),
                height_px: page.image.height(),
                dpi: page.dpi,
                image_file: None,
                items: Vec::new(),
            });
            raw_pages.push(LoadedPage {
                page: page.number,
                raw_image: Arc::new(page.image),
            });
        }

        let document = DocumentAnnotation::new(
            tiff_path.to_string_lossy().into_owned(),
            rules_path.to_string_lossy().into_owned(),
            page_annotations,
        );

        Ok(Self {
            document,
            raw_pages,
            has_clean_base_images: true,
            is_marked: false,
            rules_path,
            available_gauges: rules.configured_gauges(),
            current_page_idx: 0,
            selected_item_id: None,
            selected_item_ids: BTreeSet::new(),
            filter: StatusFilter::All,
            dirty: false,
            undo_stack: Vec::new(),
            revision: 0,
        })
    }

    /// Monotonic counter incremented whenever page items or statuses change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Append incrementally recognized dimension items into one page during streaming OCR.
    pub fn append_live_items(&mut self, page_idx: usize, new_items: Vec<AnnotationItem>) {
        if !new_items.is_empty()
            && let Some(slot) = self.document.pages.get_mut(page_idx)
        {
            slot.items.extend(new_items);
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Replace one page's annotations as streaming OCR completes for that page.
    pub fn apply_marked_page(&mut self, page_idx: usize, page_annotation: PageAnnotation) {
        if let Some(slot) = self.document.pages.get_mut(page_idx) {
            *slot = page_annotation;
            if page_idx == self.current_page_idx && self.selected_item_id.is_none() {
                self.selected_item_id = first_selectable_id(&self.document, page_idx);
                self.selected_item_ids = self.selected_item_id.into_iter().collect();
            }
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Decode a multipage TIFF/PDF/image with an optional PDF password while reporting 1-based page numbers.
    pub fn from_tiff_with_progress_and_password<F>(
        tiff_path: &Path,
        rules_path: PathBuf,
        rules: &RuleEngine,
        engine: &dyn OcrEngine,
        pdf_password: Option<&str>,
        mut on_progress: F,
    ) -> Result<Self>
    where
        F: FnMut(usize),
    {
        let file = File::open(tiff_path)
            .with_context(|| format!("도면 파일을 열 수 없습니다: {}", tiff_path.display()))?;

        let mut raw_pages = Vec::new();
        let mut page_annotations = Vec::new();

        for page_result in pages_with_password(file, pdf_password)? {
            let page = page_result?;
            on_progress(page.number);
            let loaded = LoadedPage {
                page: page.number,
                raw_image: Arc::new(page.image),
            };
            let annotation = Self::recognize_page(&loaded, page.dpi, rules, engine)?;
            page_annotations.push(annotation);
            raw_pages.push(loaded);
        }

        let document = DocumentAnnotation::new(
            tiff_path.to_string_lossy().into_owned(),
            rules_path.to_string_lossy().into_owned(),
            page_annotations,
        );
        let initial_selected = first_selectable_id(&document, 0);

        Ok(Self {
            document,
            raw_pages,
            has_clean_base_images: true,
            is_marked: true,
            rules_path,
            available_gauges: rules.configured_gauges(),
            current_page_idx: 0,
            selected_item_id: initial_selected,
            selected_item_ids: initial_selected.into_iter().collect(),
            filter: StatusFilter::All,
            dirty: false,
            undo_stack: Vec::new(),
            revision: 0,
        })
    }

    /// Load an existing `results.json` session, preferring clean pages from `source_file` TIFF when available.
    pub fn from_results_json(
        json_path: &Path,
        rules_path: PathBuf,
        rules: &RuleEngine,
    ) -> Result<Self> {
        let mut document = DocumentAnnotation::from_json_file(json_path)
            .with_context(|| format!("JSON 결과를 읽을 수 없습니다: {}", json_path.display()))?;
        let base_dir = json_path.parent().unwrap_or_else(|| Path::new("."));

        let (raw_pages, has_clean_base_images) =
            load_pages_for_document(&document, base_dir, document.pages.len())?;
        // Old results may have no box flag, or may carry an automatic learning override.
        let mut corrected = false;
        for (i, page) in document.pages.iter_mut().enumerate() {
            let raw = raw_pages.get(i).filter(|_| has_clean_base_images);
            for item in &mut page.items {
                let boxed = boxed_item(item, raw);
                let parsed = reparse_item(item);
                let legacy = item.matched_by == MatchedBy::LearnedFeedback;
                let protected = boxed
                    || parsed.tolerance.is_some()
                    || item.tolerance.is_some()
                    || matches!(parsed.kind, Kind::Thread | Kind::GdtFrame);
                if legacy || protected {
                    let ctx = RuleContext {
                        is_boxed_critical: boxed,
                        general_tolerance: item
                            .applied_tolerance_plus_minus
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .map(|v| Tolerance {
                                lower: -v,
                                upper: v,
                            }),
                        ..Default::default()
                    };
                    let decision = rules.evaluate(&parsed, &ctx);
                    let unsafe_choice = item.gauge.as_deref().is_none_or(|g| {
                        let explicit = parsed.tolerance.is_some() || item.tolerance.is_some();
                        if !legacy && item.manual_override {
                            !manual_gauge_allowed(parsed.kind, boxed, explicit, g)
                        } else {
                            !auto_gauge_allowed(
                                parsed.kind,
                                boxed,
                                explicit,
                                item.applied_tolerance_plus_minus,
                                g,
                            )
                        }
                    });
                    let needs_review = legacy
                        || unsafe_choice
                        || item.auto_gauge != decision.gauge
                        || (boxed && !item.review_reasons.contains(&DecisionReason::BoxedCritical))
                        || (item.status == InspectionStatus::Auto
                            && !decision.review_reasons.is_empty());
                    if needs_review {
                        corrected = true;
                        (item.kind, item.nominal, item.tolerance) =
                            (parsed.kind, parsed.nominal, parsed.tolerance);
                        item.auto_gauge = decision.gauge.clone();
                        item.gauge = decision.gauge;
                        item.matched_by = decision.matched_by;
                        item.applied_tolerance_plus_minus = decision.applied_tolerance_plus_minus;
                        item.manual_override = false;
                        item.status = InspectionStatus::NeedsReview;
                        item.review_reasons = decision.review_reasons;
                        if !item
                            .review_reasons
                            .contains(&DecisionReason::RuleRequiresReview)
                        {
                            item.review_reasons.push(DecisionReason::RuleRequiresReview);
                        }
                    }
                }
            }
        }
        let initial_selected = first_selectable_id(&document, 0);

        Ok(Self {
            document,
            raw_pages,
            has_clean_base_images,
            is_marked: true,
            rules_path,
            available_gauges: rules.configured_gauges(),
            current_page_idx: 0,
            selected_item_id: initial_selected,
            selected_item_ids: initial_selected.into_iter().collect(),
            filter: StatusFilter::All,
            dirty: corrected,
            undo_stack: Vec::new(),
            revision: 0,
        })
    }

    /// Re-apply YAML rules across all pages while preserving Confirmed and manual-override items.
    pub fn reload_rules(&mut self, rules_path: PathBuf, rules: &RuleEngine) -> ReevalSummary {
        self.reload_rules_with_general_tolerance(rules_path, rules, None)
    }

    /// Like `reload_rules`, applying an optional user general tolerance (± mm).
    pub fn reload_rules_with_general_tolerance(
        &mut self,
        rules_path: PathBuf,
        rules: &RuleEngine,
        general_tolerance_override: Option<f64>,
    ) -> ReevalSummary {
        self.reload_rules_with_learning(rules_path, rules, general_tolerance_override, None)
    }

    /// Re-apply YAML rules plus optional `LearningStore` review hints while preserving Confirmed and
    /// manual-override items.
    pub fn reload_rules_with_learning(
        &mut self,
        rules_path: PathBuf,
        rules: &RuleEngine,
        general_tolerance_override: Option<f64>,
        learning: Option<&LearningStore>,
    ) -> ReevalSummary {
        self.rules_path = rules_path.clone();
        self.document.rules_file = rules_path.to_string_lossy().into_owned();
        self.available_gauges = rules.configured_gauges();

        let mut summary = ReevalSummary::default();

        for (page_idx, page) in self.document.pages.iter_mut().enumerate() {
            let parsed_dims: Vec<ParsedDimension<'_>> =
                page.items.iter().map(reparse_item).collect();
            let raw_page = if self.has_clean_base_images {
                self.raw_pages.get(page_idx)
            } else {
                None
            };
            let boxed_flags: Vec<bool> = page
                .items
                .iter()
                .map(|item| boxed_item(item, raw_page))
                .collect();
            let mut decisions = rules.evaluate_page_with_options(
                &parsed_dims,
                general_tolerance_override,
                Some(&boxed_flags),
            );
            if let Some(store) = learning {
                let page_ctx = derive_page_rule_context(&parsed_dims, general_tolerance_override);
                for ((parsed, &boxed), decision) in parsed_dims
                    .iter()
                    .zip(boxed_flags.iter())
                    .zip(decisions.iter_mut())
                {
                    let mut item_ctx = page_ctx;
                    item_ctx.is_boxed_critical = boxed;
                    store.apply_to_decision(parsed, &item_ctx, decision);
                }
            }

            for (item, decision) in page.items.iter_mut().zip(decisions.iter()) {
                let boxed = decision
                    .review_reasons
                    .contains(&DecisionReason::BoxedCritical);
                let preserve = (item.status == InspectionStatus::Confirmed || item.manual_override)
                    && item.matched_by != MatchedBy::LearnedFeedback
                    && item.gauge.as_deref().is_some_and(|g| {
                        if item.manual_override {
                            manual_gauge_allowed(item.kind, boxed, item.tolerance.is_some(), g)
                        } else {
                            auto_gauge_allowed(
                                item.kind,
                                boxed,
                                item.tolerance.is_some(),
                                item.applied_tolerance_plus_minus,
                                g,
                            )
                        }
                    })
                    && (!boxed
                        || (item.review_reasons.contains(&DecisionReason::BoxedCritical)
                            && item.auto_gauge == decision.gauge));
                let auto_changed = item.auto_gauge != decision.gauge
                    || item.matched_by != decision.matched_by
                    || item.applied_tolerance_plus_minus != decision.applied_tolerance_plus_minus;

                item.auto_gauge = decision.gauge.clone();
                item.matched_by = decision.matched_by;
                item.applied_tolerance_plus_minus = decision.applied_tolerance_plus_minus;

                if preserve {
                    self.dirty |= item.review_reasons != decision.review_reasons;
                    item.review_reasons.clone_from(&decision.review_reasons);
                    summary.preserved_items += 1;
                    if auto_changed {
                        self.dirty = true;
                    }
                } else {
                    let next_status = InspectionStatus::from(decision.status);
                    if auto_changed
                        || item.gauge != decision.gauge
                        || item.status != next_status
                        || item.review_reasons != decision.review_reasons
                    {
                        self.dirty = true;
                    }
                    item.manual_override = false;
                    item.gauge = decision.gauge.clone();
                    item.status = next_status;
                    item.review_reasons = decision.review_reasons.clone();
                    summary.updated_items += 1;
                }
            }
        }

        self.revision = self.revision.wrapping_add(1);
        summary
    }

    /// Check whether `item` on `page_idx` sits inside a boxed critical-dimension frame.
    pub fn item_is_boxed_critical(&self, page_idx: usize, item: &AnnotationItem) -> bool {
        boxed_item(
            item,
            self.raw_pages
                .get(page_idx)
                .filter(|_| self.has_clean_base_images),
        )
    }

    /// An operator must explicitly submit an individually confirmed, clean correction.
    pub fn feedback_sample(
        &self,
        page_idx: usize,
        id: usize,
        timestamp_ms: u64,
    ) -> Option<FeedbackSample> {
        let item = self
            .document
            .pages
            .get(page_idx)?
            .items
            .iter()
            .find(|i| i.id == id)?;
        if !self.has_clean_base_images
            || item.ocr_source.is_some()
            || !item.manual_override
            || item.status != InspectionStatus::Confirmed
            || item.tolerance.is_some()
            || !item.review_reasons.is_empty()
            || self.item_is_boxed_critical(page_idx, item)
            || item.matched_by == MatchedBy::LearnedFeedback
            || !matches!(
                item.kind,
                Kind::Length | Kind::Diameter | Kind::Angle | Kind::Radius | Kind::Chamfer
            )
        {
            return None;
        }
        let parsed = parse_drawing_region(
            item.raw_text.as_deref(),
            item.detection_confidence,
            item.recognition_confidence,
        );
        if parsed.status != fastocr_parse::Status::Parsed
            || parsed.kind != item.kind
            || parsed.tolerance.is_some()
            || item.auto_gauge == item.gauge
        {
            return None;
        }
        let polygon: Vec<_> = item
            .polygon
            .iter()
            .map(|p| (p.x.round() as u32, p.y.round() as u32))
            .collect();
        Some(FeedbackSample {
            source_id: LearningStore::source_id(
                self.raw_pages.get(page_idx)?.raw_image.as_raw(),
                &polygon,
            ),
            timestamp_ms,
            normalized_text: LearningStore::normalize_text(item.raw_text.as_deref()),
            kind: item.kind,
            nominal: parsed.nominal,
            has_explicit_tolerance: false,
            is_boxed_critical: false,
            applied_tolerance_plus_minus: item.applied_tolerance_plus_minus,
            base_gauge: Some(item.auto_gauge.clone()?),
            chosen_gauge: item.gauge.clone()?,
        })
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn clear_undo_history(&mut self) {
        self.undo_stack.clear();
    }

    fn push_undo_snapshot(&mut self, label: impl Into<String>) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(UndoEntry {
            label: label.into(),
            pages: self.document.pages.clone(),
            current_page_idx: self.current_page_idx,
            selected_item_id: self.selected_item_id,
            selected_item_ids: self.selected_item_ids.clone(),
            is_marked: self.is_marked,
            dirty: self.dirty,
        });
    }

    /// Roll back the most recent editing/deletion/addition action in this session.
    pub fn undo(&mut self) -> Option<String> {
        let entry = self.undo_stack.pop()?;
        self.document.pages = entry.pages;
        self.current_page_idx = entry
            .current_page_idx
            .min(self.document.pages.len().saturating_sub(1));
        self.selected_item_id = entry.selected_item_id;
        self.selected_item_ids = entry.selected_item_ids;
        self.is_marked = entry.is_marked;
        self.dirty = entry.dirty;
        self.revision = self.revision.wrapping_add(1);
        Some(entry.label)
    }

    pub fn set_items_gauge(
        &mut self,
        page_idx: usize,
        ids: &[usize],
        new_gauge: Option<String>,
    ) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let normalized = new_gauge
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty());
        let id_set: BTreeSet<usize> = ids.iter().copied().collect();
        if let Some(g) = normalized.as_deref()
            && self.document.pages.get(page_idx).is_some_and(|page| {
                page.items.iter().any(|item| {
                    id_set.contains(&item.id)
                        && !manual_gauge_allowed(
                            item.kind,
                            self.item_is_boxed_critical(page_idx, item),
                            item.tolerance.is_some(),
                            g,
                        )
                })
            })
        {
            return 0;
        }
        let will_change = self
            .document
            .pages
            .get(page_idx)
            .map(|page| {
                page.items
                    .iter()
                    .filter(|item| id_set.contains(&item.id) && item.gauge != normalized)
                    .count()
            })
            .unwrap_or(0);
        if will_change == 0 {
            return 0;
        }
        self.push_undo_snapshot(format!("계측기 변경 ({will_change}건)"));
        let Some(page) = self.document.pages.get_mut(page_idx) else {
            return 0;
        };
        let mut changed = 0usize;
        for item in &mut page.items {
            if id_set.contains(&item.id) && item.gauge != normalized {
                item.gauge = normalized.clone();
                item.manual_override = item.gauge != item.auto_gauge;
                item.status = InspectionStatus::NeedsReview;
                changed += 1;
            }
        }
        if changed > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    pub fn set_item_gauge(
        &mut self,
        page_idx: usize,
        item_id: usize,
        new_gauge: Option<String>,
    ) -> bool {
        self.set_items_gauge(page_idx, &[item_id], new_gauge) > 0
    }

    pub fn set_items_status(
        &mut self,
        page_idx: usize,
        ids: &[usize],
        status: InspectionStatus,
    ) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let id_set: BTreeSet<usize> = ids.iter().copied().collect();
        if status != InspectionStatus::NeedsReview
            && let Some(page) = self.document.pages.get(page_idx)
        {
            for item in page.items.iter().filter(|item| id_set.contains(&item.id)) {
                let boxed = self.item_is_boxed_critical(page_idx, item);
                if item.gauge.as_deref().is_none_or(|g| {
                    if status == InspectionStatus::Confirmed && id_set.len() == 1 {
                        !manual_gauge_allowed(item.kind, boxed, item.tolerance.is_some(), g)
                    } else {
                        !auto_gauge_allowed(
                            item.kind,
                            boxed,
                            item.tolerance.is_some(),
                            item.applied_tolerance_plus_minus,
                            g,
                        )
                    }
                }) || (status == InspectionStatus::Auto
                    && (item.manual_override || !item.review_reasons.is_empty() || boxed))
                    || (id_set.len() > 1
                        && (boxed
                            || item.status == InspectionStatus::NeedsReview
                            || item.manual_override
                            || !item.review_reasons.is_empty()))
                {
                    return 0;
                }
            }
        }
        let will_change = self
            .document
            .pages
            .get(page_idx)
            .map(|page| {
                page.items
                    .iter()
                    .filter(|item| id_set.contains(&item.id) && item.status != status)
                    .count()
            })
            .unwrap_or(0);
        if will_change == 0 {
            return 0;
        }
        self.push_undo_snapshot(format!("상태 변경 ({will_change}건)"));
        let Some(page) = self.document.pages.get_mut(page_idx) else {
            return 0;
        };
        let mut changed = 0usize;
        for item in &mut page.items {
            if id_set.contains(&item.id) && item.status != status {
                item.status = status;
                changed += 1;
            }
        }
        if changed > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    pub fn set_item_status(
        &mut self,
        page_idx: usize,
        item_id: usize,
        status: InspectionStatus,
    ) -> bool {
        self.set_items_status(page_idx, &[item_id], status) > 0
    }

    pub fn set_item_note(&mut self, page_idx: usize, item_id: usize, note: Option<String>) -> bool {
        let normalized = note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        let will_change = self
            .document
            .pages
            .get(page_idx)
            .and_then(|page| page.items.iter().find(|it| it.id == item_id))
            .is_some_and(|item| item.inspector_note != normalized);
        if !will_change {
            return false;
        }
        self.push_undo_snapshot("메모 수정");
        let Some(item) = self.find_item_mut(page_idx, item_id) else {
            return false;
        };
        item.inspector_note = normalized;
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn reset_item_to_auto(&mut self, page_idx: usize, item_id: usize) -> bool {
        let will_change = self
            .document
            .pages
            .get(page_idx)
            .and_then(|page| page.items.iter().find(|it| it.id == item_id))
            .is_some_and(|item| {
                let auto_status = if item.review_reasons.is_empty() {
                    InspectionStatus::Auto
                } else {
                    InspectionStatus::NeedsReview
                };
                item.gauge != item.auto_gauge || item.manual_override || item.status != auto_status
            });
        if !will_change {
            return false;
        }
        self.push_undo_snapshot("자동 판정 복원");
        let Some(item) = self.find_item_mut(page_idx, item_id) else {
            return false;
        };
        let auto_status = if item.review_reasons.is_empty() {
            InspectionStatus::Auto
        } else {
            InspectionStatus::NeedsReview
        };
        item.gauge = item.auto_gauge.clone();
        item.manual_override = false;
        item.status = auto_status;
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn unconfirm_items(&mut self, page_idx: usize, ids: &[usize]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let id_set: BTreeSet<usize> = ids.iter().copied().collect();
        let will_change = self
            .document
            .pages
            .get(page_idx)
            .map(|page| {
                page.items
                    .iter()
                    .filter(|item| {
                        id_set.contains(&item.id) && item.status == InspectionStatus::Confirmed
                    })
                    .count()
            })
            .unwrap_or(0);
        if will_change == 0 {
            return 0;
        }
        self.push_undo_snapshot(format!("확정 되돌리기 ({will_change}건)"));
        let Some(page) = self.document.pages.get_mut(page_idx) else {
            return 0;
        };
        let mut changed = 0usize;
        for item in &mut page.items {
            if id_set.contains(&item.id) && item.status == InspectionStatus::Confirmed {
                item.status = if item.review_reasons.is_empty()
                    && item.gauge.is_some()
                    && !item.manual_override
                {
                    InspectionStatus::Auto
                } else {
                    InspectionStatus::NeedsReview
                };
                changed += 1;
            }
        }
        if changed > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// Revert a `Confirmed` item back to editable state (`Auto` if no review reasons and gauge set,
    /// otherwise `NeedsReview`), keeping any chosen gauge and manual override flag.
    pub fn unconfirm_item(&mut self, page_idx: usize, item_id: usize) -> bool {
        self.unconfirm_items(page_idx, &[item_id]) > 0
    }

    /// Promote `Auto` items on the current page to `Confirmed`. `NeedsReview` is never auto-confirmed.
    pub fn confirm_current_page_auto(&mut self) -> usize {
        let has_auto = self
            .document
            .pages
            .get(self.current_page_idx)
            .is_some_and(|page| {
                page.items
                    .iter()
                    .any(|it| it.status == InspectionStatus::Auto)
            });
        if !has_auto {
            return 0;
        }
        self.push_undo_snapshot("현재 쪽 일괄 확정");
        let Some(page) = self.document.pages.get_mut(self.current_page_idx) else {
            return 0;
        };
        let count = confirm_auto_in_page(page);
        if count > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
        }
        count
    }

    /// Promote `Auto` items on all pages to `Confirmed`. `NeedsReview` is never auto-confirmed.
    pub fn confirm_all_auto(&mut self) -> usize {
        let has_auto = self.document.pages.iter().any(|page| {
            page.items
                .iter()
                .any(|it| it.status == InspectionStatus::Auto)
        });
        if !has_auto {
            return 0;
        }
        self.push_undo_snapshot("전체 일괄 확정");
        let mut count = 0;
        for page in &mut self.document.pages {
            count += confirm_auto_in_page(page);
        }
        if count > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
        }
        count
    }

    pub fn current_page(&self) -> Option<&PageAnnotation> {
        self.document.pages.get(self.current_page_idx)
    }

    pub fn current_raw_page(&self) -> Option<&LoadedPage> {
        self.raw_pages.get(self.current_page_idx)
    }

    pub fn select_page(&mut self, page_idx: usize) {
        if page_idx < self.document.pages.len() {
            self.current_page_idx = page_idx;
            self.selected_item_id = first_selectable_id(&self.document, page_idx);
            self.selected_item_ids = self.selected_item_id.into_iter().collect();
        }
    }

    pub fn is_item_selected(&self, item_id: usize) -> bool {
        self.selected_item_ids.contains(&item_id) || self.selected_item_id == Some(item_id)
    }

    pub fn selected_ids_sorted(&self) -> Vec<usize> {
        let Some(page) = self.current_page() else {
            return Vec::new();
        };
        let mut combined = self.selected_item_ids.clone();
        if let Some(id) = self.selected_item_id {
            combined.insert(id);
        }
        combined
            .into_iter()
            .filter(|id| page.items.iter().any(|it| it.id == *id))
            .collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected_ids_sorted().len()
    }

    pub fn select_single_item(&mut self, item_id: Option<usize>) {
        self.selected_item_ids.clear();
        self.selected_item_id = item_id;
        if let Some(id) = item_id {
            self.selected_item_ids.insert(id);
        }
    }

    pub fn toggle_item_selection(&mut self, item_id: usize) {
        if let Some(primary) = self.selected_item_id {
            self.selected_item_ids.insert(primary);
        }
        if !self.selected_item_ids.remove(&item_id) {
            self.selected_item_ids.insert(item_id);
            self.selected_item_id = Some(item_id);
        } else {
            self.selected_item_id = self.selected_item_ids.iter().next_back().copied();
        }
    }

    pub fn set_selected_items(&mut self, ids: impl IntoIterator<Item = usize>, additive: bool) {
        if additive {
            if let Some(primary) = self.selected_item_id {
                self.selected_item_ids.insert(primary);
            }
        } else {
            self.selected_item_ids.clear();
        }
        let mut last = None;
        for id in ids {
            self.selected_item_ids.insert(id);
            last = Some(id);
        }
        self.selected_item_id = if additive {
            last.or(self.selected_item_id)
                .filter(|id| self.selected_item_ids.contains(id))
                .or_else(|| self.selected_item_ids.iter().next_back().copied())
        } else {
            last
        };
    }

    pub fn clear_selection(&mut self) {
        self.selected_item_ids.clear();
        self.selected_item_id = None;
    }

    pub fn delete_items(&mut self, page_idx: usize, ids: &[usize]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let del_set: BTreeSet<usize> = ids.iter().copied().collect();
        let would_remove = self
            .document
            .pages
            .get(page_idx)
            .map(|page| {
                page.items
                    .iter()
                    .filter(|it| del_set.contains(&it.id))
                    .count()
            })
            .unwrap_or(0);
        if would_remove == 0 {
            return 0;
        }
        self.push_undo_snapshot(format!("마킹 삭제 ({would_remove}건)"));
        let Some(page) = self.document.pages.get_mut(page_idx) else {
            return 0;
        };
        let before = page.items.len();
        page.items.retain(|it| !del_set.contains(&it.id));
        let removed = before.saturating_sub(page.items.len());
        if removed > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
            if page_idx == self.current_page_idx {
                self.selected_item_ids.retain(|id| !del_set.contains(id));
                if self.selected_item_id.is_some_and(|id| {
                    del_set.contains(&id) || !self.selected_item_ids.contains(&id)
                }) {
                    self.selected_item_id = self.selected_item_ids.iter().next_back().copied();
                }
            }
        }
        removed
    }

    /// Manually add an annotation item from an image-space bounding box `(x0, y0, x1, y1)`.
    /// When `engine` and `rules` are supplied, runs single-crop OCR on the region and applies
    /// YAML gauge rules (respecting `general_tolerance_override`); otherwise creates an editable
    /// manual item in `NeedsReview`.
    pub fn add_manual_item_from_bbox(
        &mut self,
        page_idx: usize,
        bbox: (f32, f32, f32, f32),
        rules: Option<&RuleEngine>,
        engine: Option<&dyn OcrEngine>,
        general_tolerance_override: Option<f64>,
    ) -> Option<ManualAddOutcome> {
        self.add_manual_item_from_bbox_with_learning(
            page_idx,
            bbox,
            rules,
            engine,
            general_tolerance_override,
            None,
        )
    }

    /// Like `add_manual_item_from_bbox`, also applying learned feedback overrides when `learning`
    /// is provided.
    pub fn add_manual_item_from_bbox_with_learning(
        &mut self,
        page_idx: usize,
        bbox: (f32, f32, f32, f32),
        rules: Option<&RuleEngine>,
        engine: Option<&dyn OcrEngine>,
        general_tolerance_override: Option<f64>,
        learning: Option<&LearningStore>,
    ) -> Option<ManualAddOutcome> {
        if !bbox.0.is_finite() || !bbox.1.is_finite() || !bbox.2.is_finite() || !bbox.3.is_finite()
        {
            return None;
        }
        let page_num = self.document.pages.get(page_idx)?.page;
        let raw_img = Arc::clone(&self.raw_pages.get(page_idx)?.raw_image);
        let (raw_w, raw_h) = raw_img.dimensions();
        if raw_w < 4 || raw_h < 4 {
            return None;
        }

        let x0 = bbox.0.min(bbox.2).clamp(0.0, raw_w as f32);
        let x1 = bbox.0.max(bbox.2).clamp(0.0, raw_w as f32);
        let y0 = bbox.1.min(bbox.3).clamp(0.0, raw_h as f32);
        let y1 = bbox.1.max(bbox.3).clamp(0.0, raw_h as f32);
        if (x1 - x0) < 4.0 || (y1 - y0) < 4.0 {
            return None;
        }

        let polygon = vec![
            Point { x: x0, y: y0 },
            Point { x: x1, y: y0 },
            Point { x: x1, y: y1 },
            Point { x: x0, y: y1 },
        ];
        let next_id = self.document.pages[page_idx]
            .items
            .iter()
            .map(|it| it.id)
            .max()
            .unwrap_or(0)
            + 1;

        let mut ocr_result: Option<(String, f32)> = None;
        let mut ocr_error: Option<String> = None;
        if let Some(ocr) = engine {
            let cx0 = (x0.floor() as i64 - 2).clamp(0, i64::from(raw_w.saturating_sub(1))) as u32;
            let cy0 = (y0.floor() as i64 - 2).clamp(0, i64::from(raw_h.saturating_sub(1))) as u32;
            let cx1 = (x1.ceil() as i64 + 2).clamp(i64::from(cx0 + 1), i64::from(raw_w)) as u32;
            let cy1 = (y1.ceil() as i64 + 2).clamp(i64::from(cy0 + 1), i64::from(raw_h)) as u32;
            let cw = cx1.saturating_sub(cx0);
            let ch = cy1.saturating_sub(cy0);
            if cw > 0 && ch > 0 {
                let crop = imageops::crop_imm(raw_img.as_ref(), cx0, cy0, cw, ch).to_image();
                match ocr.recognize_crop(&crop) {
                    Ok(res) => ocr_result = res,
                    Err(err) => ocr_error = Some(err.to_string()),
                }
            }
        }

        let item = if let (Some((text, conf)), Some(rule_engine)) = (ocr_result.as_ref(), rules) {
            let selected = [Region {
                ocr_source: None,
                text: Some(text.clone()),
                polygon: polygon
                    .iter()
                    .map(|pt| OcrPoint { x: pt.x, y: pt.y })
                    .collect(),
                detection_confidence: Some(1.0),
                recognition_confidence: Some(*conf),
            }];
            let analysis = analyze_regions(&raw_img, &selected);
            let parsed = &analysis.parsed[0];
            let is_boxed_critical =
                is_boxed_critical_dimension(&raw_img, &selected[0].polygon, Some(text.as_str()));
            let ctx = match general_tolerance_override.filter(|v| v.is_finite() && *v > 0.0) {
                Some(hw) => RuleContext {
                    general_tolerance: Some(Tolerance {
                        lower: -hw,
                        upper: hw,
                    }),
                    conflicting_general_tolerance: false,
                    is_boxed_critical,
                },
                None => {
                    let mut ctx = RuleContext {
                        is_boxed_critical,
                        ..RuleContext::default()
                    };
                    for existing in &self.document.pages[page_idx].items {
                        if existing.kind == Kind::GeneralTolerance
                            && let Some(tol) = existing.tolerance
                        {
                            if let Some(first) = ctx.general_tolerance {
                                if (tol.lower - first.lower).abs() > 1e-9
                                    || (tol.upper - first.upper).abs() > 1e-9
                                {
                                    ctx.general_tolerance = None;
                                    ctx.conflicting_general_tolerance = true;
                                    break;
                                }
                            } else {
                                ctx.general_tolerance = Some(tol);
                            }
                        }
                    }
                    ctx
                }
            };
            let mut decision = rule_engine.evaluate(parsed, &ctx);
            if let Some(store) = learning {
                store.apply_to_decision(parsed, &ctx, &mut decision);
            }
            AnnotationItem::from_evaluated(
                next_id,
                page_num,
                polygon,
                Some(text.clone()),
                Some(1.0),
                Some(*conf),
                parsed,
                &decision,
            )
        } else {
            AnnotationItem {
                id: next_id,
                page: page_num,
                polygon,
                ocr_source: None,
                raw_text: ocr_result.as_ref().map(|(t, _)| t.clone()),
                kind: Kind::Unknown,
                nominal: None,
                tolerance: None,
                thread_pitch: None,
                chamfer_angle_deg: None,
                detection_confidence: None,
                recognition_confidence: ocr_result.as_ref().map(|(_, c)| *c),
                auto_gauge: None,
                gauge: None,
                matched_by: MatchedBy::Unmatched,
                applied_tolerance_plus_minus: None,
                status: InspectionStatus::NeedsReview,
                review_reasons: vec![DecisionReason::UnmatchedDimension],
                manual_override: true,
                inspector_note: None,
            }
        };

        let recognized_text = item.raw_text.clone();
        let assigned_gauge = item.gauge.clone();
        self.push_undo_snapshot("수동 마킹 추가");
        self.document.pages[page_idx].items.push(item);
        self.is_marked = true;
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        if page_idx == self.current_page_idx {
            self.select_single_item(Some(next_id));
        }

        Some(ManualAddOutcome {
            item_id: next_id,
            recognized_text,
            assigned_gauge,
            ocr_error,
        })
    }

    pub fn selected_item(&self) -> Option<&AnnotationItem> {
        let id = self.selected_item_id?;
        self.current_page()?.items.iter().find(|item| item.id == id)
    }

    pub fn visible_items(&self, page_idx: usize) -> Vec<&AnnotationItem> {
        self.visible_items_filtered(page_idx, "")
    }

    pub fn visible_items_filtered(&self, page_idx: usize, query: &str) -> Vec<&AnnotationItem> {
        let Some(page) = self.document.pages.get(page_idx) else {
            return Vec::new();
        };
        let needle = query.trim().to_ascii_lowercase();
        page.items
            .iter()
            .filter(|item| {
                let status_ok = match self.filter {
                    StatusFilter::All => true,
                    StatusFilter::NeedsReview => item.status == InspectionStatus::NeedsReview,
                    StatusFilter::Auto => item.status == InspectionStatus::Auto,
                    StatusFilter::Confirmed => item.status == InspectionStatus::Confirmed,
                };
                if !status_ok {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                let id_tag = format!("#{}", item.id);
                id_tag.contains(&needle)
                    || item
                        .raw_text
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                    || item
                        .gauge
                        .as_deref()
                        .is_some_and(|g| g.to_ascii_lowercase().contains(&needle))
                    || item
                        .auto_gauge
                        .as_deref()
                        .is_some_and(|g| g.to_ascii_lowercase().contains(&needle))
                    || item
                        .inspector_note
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Find the next `(page_idx, item_id)` with `NeedsReview` across pages, wrapping around.
    pub fn next_needs_review(&self) -> Option<(usize, usize)> {
        let page_count = self.document.pages.len();
        if page_count == 0 {
            return None;
        }
        let start_page = self.current_page_idx.min(page_count - 1);

        for offset in 0..=page_count {
            let pidx = (start_page + offset) % page_count;
            let items = &self.document.pages[pidx].items;

            if offset == 0 {
                if let Some(sel_id) = self.selected_item_id
                    && let Some(pos) = items.iter().position(|it| it.id == sel_id)
                {
                    if let Some(found) = items[pos + 1..]
                        .iter()
                        .find(|it| it.status == InspectionStatus::NeedsReview)
                    {
                        return Some((pidx, found.id));
                    }
                    continue;
                }
            } else if offset == page_count
                && let Some(sel_id) = self.selected_item_id
                && let Some(pos) = items.iter().position(|it| it.id == sel_id)
            {
                if let Some(found) = items[..=pos]
                    .iter()
                    .find(|it| it.status == InspectionStatus::NeedsReview)
                {
                    return Some((pidx, found.id));
                }
                continue;
            }

            if let Some(found) = items
                .iter()
                .find(|it| it.status == InspectionStatus::NeedsReview)
            {
                return Some((pidx, found.id));
            }
        }
        None
    }

    pub fn page_counts(&self, page_idx: usize) -> SessionCounts {
        let mut counts = SessionCounts::default();
        let Some(page) = self.document.pages.get(page_idx) else {
            return counts;
        };
        for item in &page.items {
            counts.total += 1;
            match item.status {
                InspectionStatus::Auto => counts.auto += 1,
                InspectionStatus::NeedsReview => counts.needs_review += 1,
                InspectionStatus::Confirmed => counts.confirmed += 1,
            }
            if item.manual_override {
                counts.manual_overrides += 1;
            }
        }
        counts
    }

    pub fn summary_counts(&self) -> SessionCounts {
        let mut counts = SessionCounts::default();
        for page in &self.document.pages {
            for item in &page.items {
                counts.total += 1;
                match item.status {
                    InspectionStatus::Auto => counts.auto += 1,
                    InspectionStatus::NeedsReview => counts.needs_review += 1,
                    InspectionStatus::Confirmed => counts.confirmed += 1,
                }
                if item.manual_override {
                    counts.manual_overrides += 1;
                }
            }
        }
        counts
    }

    /// Hit-test image-space coordinates `(img_x, img_y)` against bounding boxes with 6px margin.
    pub fn hit_test_item(&self, page_idx: usize, img_x: f32, img_y: f32) -> Option<usize> {
        if !img_x.is_finite() || !img_y.is_finite() {
            return None;
        }
        let page = self.document.pages.get(page_idx)?;
        let margin = 6.0_f32;
        let mut best: Option<(f32, usize)> = None;

        for item in &page.items {
            let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
                continue;
            };
            if img_x >= min_x - margin
                && img_x <= max_x + margin
                && img_y >= min_y - margin
                && img_y <= max_y + margin
            {
                let area = (max_x - min_x).max(1.0) * (max_y - min_y).max(1.0);
                if best.is_none_or(|(best_area, _)| area < best_area) {
                    best = Some((area, item.id));
                }
            }
        }

        best.map(|(_, id)| id)
    }

    /// Remove all existing items on `page_idx` whose polygon center lies inside any zone.
    pub fn remove_items_in_zones(&mut self, page_idx: usize, zones: &[ExclusionZone]) -> usize {
        if zones.is_empty() {
            return 0;
        }
        let ids: Vec<usize> = self
            .document
            .pages
            .get(page_idx)
            .map(|page| {
                page.items
                    .iter()
                    .filter(|item| {
                        let Some((x0, y0, x1, y1)) = finite_bbox(&item.polygon) else {
                            return false;
                        };
                        let cx = (x0 + x1) * 0.5;
                        let cy = (y0 + y1) * 0.5;
                        zones.iter().any(|z| z.contains_center(cx, cy))
                    })
                    .map(|item| item.id)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return 0;
        }
        self.push_undo_snapshot(format!("미인식 영역 내 마킹 제거 ({}건)", ids.len()));
        let id_set: BTreeSet<usize> = ids.iter().copied().collect();
        let Some(page) = self.document.pages.get_mut(page_idx) else {
            return 0;
        };
        let before = page.items.len();
        page.items.retain(|it| !id_set.contains(&it.id));
        let removed = before.saturating_sub(page.items.len());
        if removed > 0 {
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
            if page_idx == self.current_page_idx {
                self.selected_item_ids.retain(|id| !id_set.contains(id));
                if self.selected_item_id.is_some_and(|id| id_set.contains(&id)) {
                    self.selected_item_id = self.selected_item_ids.first().copied();
                }
            }
        }
        removed
    }

    /// Export updated overlay PNGs, UTF-8 BOM CSV, and JSON sidecar into `out_dir`.
    pub fn export_to_dir(
        &mut self,
        out_dir: &Path,
        font: &FontFace,
        force: bool,
    ) -> Result<ExportSummary> {
        self.export_to_dir_with_options(out_dir, font, force, &RenderOptions::default())
    }

    /// Export updated overlay PNGs with explicit `RenderOptions`, UTF-8 BOM CSV, and JSON sidecar into `out_dir`.
    pub fn export_to_dir_with_options(
        &mut self,
        out_dir: &Path,
        font: &FontFace,
        force: bool,
        render_options: &RenderOptions,
    ) -> Result<ExportSummary> {
        ensure_writable_dir(out_dir, force)?;
        if self.document.pages.len() != self.raw_pages.len() {
            bail!(
                "페이지 수({})와 이미지 수({})가 일치하지 않습니다.",
                self.document.pages.len(),
                self.raw_pages.len()
            );
        }

        let mut guard = CleanupGuard::new();
        guard.ensure_dir(out_dir)?;

        let mut total_items = 0usize;
        let mut confirmed_items = 0usize;
        let mut exported_doc = self.document.clone();

        for (page_ann, raw) in exported_doc.pages.iter_mut().zip(self.raw_pages.iter()) {
            for item in &page_ann.items {
                total_items += 1;
                if item.status == InspectionStatus::Confirmed {
                    confirmed_items += 1;
                }
            }
            let image_name = format!("page-{:04}.png", page_ann.page);
            let image_path = out_dir.join(&image_name);
            let overlay =
                render_page_overlay(&raw.raw_image, &page_ann.items, font, render_options);
            overlay
                .save_with_format(&image_path, ImageFormat::Png)
                .with_context(|| format!("PNG 저장 실패: {}", image_path.display()))?;
            guard.record_file(image_path);
            page_ann.image_file = Some(image_name);
        }

        let csv_path = out_dir.join("results.csv");
        write_csv_file(&csv_path, &exported_doc)
            .with_context(|| format!("CSV 저장 실패: {}", csv_path.display()))?;
        guard.record_file(csv_path);

        let json_path = out_dir.join("results.json");
        exported_doc
            .write_json_file(&json_path)
            .with_context(|| format!("JSON 저장 실패: {}", json_path.display()))?;
        guard.record_file(json_path);

        guard.commit();
        self.document = exported_doc;
        self.dirty = false;

        Ok(ExportSummary {
            output_dir: out_dir.to_path_buf(),
            pages: self.document.pages.len(),
            total_items,
            confirmed_items,
        })
    }

    fn find_item_mut(&mut self, page_idx: usize, item_id: usize) -> Option<&mut AnnotationItem> {
        self.document
            .pages
            .get_mut(page_idx)?
            .items
            .iter_mut()
            .find(|item| item.id == item_id)
    }
}

pub fn finite_bbox(polygon: &[Point]) -> Option<(f32, f32, f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for pt in polygon {
        if pt.x.is_finite() && pt.y.is_finite() {
            any = true;
            min_x = min_x.min(pt.x);
            min_y = min_y.min(pt.y);
            max_x = max_x.max(pt.x);
            max_y = max_y.max(pt.y);
        }
    }
    any.then_some((min_x, min_y, max_x, max_y))
}

pub fn format_reason_korean(reason: &DecisionReason) -> &'static str {
    match reason {
        DecisionReason::Parse(ReviewReason::MissingText) => "OCR 원문 누락",
        DecisionReason::Parse(ReviewReason::InvalidConfidence) => "신뢰도 누락 또는 범위 오류",
        DecisionReason::Parse(ReviewReason::LowDetectionConfidence) => {
            "검출 신뢰도 기준 미달 (< 0.80)"
        }
        DecisionReason::Parse(ReviewReason::LowRecognitionConfidence) => {
            "인식 신뢰도 기준 미달 (< 0.80)"
        }
        DecisionReason::Parse(ReviewReason::AmbiguousLeadingZero) => {
            "선행 0 표기 모호 (Ø 오인식 주의)"
        }
        DecisionReason::Parse(ReviewReason::UnsupportedFormat) => "미지원 수식어 또는 불완전 치수",
        DecisionReason::Parse(ReviewReason::InvalidTolerance) => "공차 표기 오류 또는 범위 역전",
        DecisionReason::Parse(ReviewReason::RequiresContext) => "도면 전체 문맥 확인 필요",
        DecisionReason::BoxedCritical | DecisionReason::Parse(ReviewReason::BoxedCritical) => {
            "박스 중요치수 · 개별 확인 필수"
        }
        DecisionReason::UnsafeGauge => "보호 기준에 맞지 않아 계측기 배정 차단",
        DecisionReason::LearningSuggestion => "학습 후보와 기준서 불일치 · 기준서 유지",
        DecisionReason::RuleRequiresReview => "규칙상 검사자 수동 확인 필요",
        DecisionReason::UnmatchedDimension => "적용 가능한 계측기 규칙 없음",
        DecisionReason::ConflictingGeneralTolerance => "페이지 내 일반공차 주석 충돌",
    }
}

fn derive_page_rule_context(
    dims: &[ParsedDimension<'_>],
    override_plus_minus: Option<f64>,
) -> RuleContext {
    if let Some(hw) = override_plus_minus.filter(|v| v.is_finite() && *v > 0.0) {
        return RuleContext {
            general_tolerance: Some(Tolerance {
                lower: -hw,
                upper: hw,
            }),
            conflicting_general_tolerance: false,
            is_boxed_critical: false,
        };
    }
    let mut page_tols = dims
        .iter()
        .filter(|d| d.kind == Kind::GeneralTolerance)
        .filter_map(|d| d.tolerance);
    match page_tols.next() {
        None => RuleContext::default(),
        Some(first) => {
            let conflict = page_tols.any(|other| {
                (other.lower - first.lower).abs() > 1e-9 || (other.upper - first.upper).abs() > 1e-9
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
}

fn first_selectable_id(doc: &DocumentAnnotation, page_idx: usize) -> Option<usize> {
    doc.pages
        .get(page_idx)
        .and_then(|page| page.items.first())
        .map(|item| item.id)
}

fn reparse_item(item: &AnnotationItem) -> ParsedDimension<'_> {
    let mut parsed = parse_drawing_region(
        item.raw_text.as_deref(),
        item.detection_confidence,
        item.recognition_confidence,
    );
    // The neighboring symbol used by promote_adjacent_gdt_frames may have been filtered out.
    if item.kind == Kind::GdtFrame && parsed.kind != Kind::GdtFrame {
        parsed.kind = Kind::GdtFrame;
        parsed.nominal = None;
        parsed.status = fastocr_parse::Status::NeedsReview;
        parsed.review_reasons.push(ReviewReason::RequiresContext);
    }
    parsed
}

fn boxed_item(item: &AnnotationItem, raw: Option<&LoadedPage>) -> bool {
    if item.review_reasons.contains(&DecisionReason::BoxedCritical)
        || is_bracketed_critical_text(item.raw_text.as_deref())
    {
        return true;
    }
    raw.is_some_and(|rp| {
        let polygon: Vec<_> = item
            .polygon
            .iter()
            .map(|p| OcrPoint { x: p.x, y: p.y })
            .collect();
        is_boxed_critical_dimension(&rp.raw_image, &polygon, item.raw_text.as_deref())
    })
}

fn confirm_auto_in_page(page: &mut PageAnnotation) -> usize {
    let mut count = 0;
    for item in &mut page.items {
        if item.status == InspectionStatus::Auto
            && !item.manual_override
            && item.review_reasons.is_empty()
            && !boxed_item(item, None)
            && item.gauge.as_deref().is_some_and(|g| {
                auto_gauge_allowed(
                    item.kind,
                    false,
                    item.tolerance.is_some(),
                    item.applied_tolerance_plus_minus,
                    g,
                )
            })
            && !matches!(item.kind, Kind::Thread | Kind::GdtFrame)
        {
            item.status = InspectionStatus::Confirmed;
            count += 1;
        }
    }
    count
}

fn load_pages_for_document(
    document: &DocumentAnnotation,
    base_dir: &Path,
    expected_pages: usize,
) -> Result<(Vec<LoadedPage>, bool)> {
    let candidate_tiff = {
        let direct = PathBuf::from(&document.source_file);
        if direct.is_file() {
            Some(direct)
        } else {
            let joined = base_dir.join(&document.source_file);
            joined.is_file().then_some(joined)
        }
    };

    if let Some(tiff_path) = candidate_tiff
        && let Ok(file) = File::open(&tiff_path)
        && let Ok(page_iter) = pages(file)
    {
        let mut loaded = Vec::with_capacity(expected_pages);
        let mut ok = true;
        for page_res in page_iter {
            match page_res {
                Ok(page) => loaded.push(LoadedPage {
                    page: page.number,
                    raw_image: Arc::new(page.image),
                }),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && loaded.len() == expected_pages {
            return Ok((loaded, true));
        }
    }

    let mut loaded = Vec::with_capacity(expected_pages);
    for page in &document.pages {
        let fallback_name = format!("page-{:04}.png", page.page);
        let rel = page.image_file.as_deref().unwrap_or(&fallback_name);
        let img_path = base_dir.join(rel);
        let dyn_img = image::open(&img_path).with_context(|| {
            format!(
                "원본 도면({}) 및 페이지 이미지({})를 모두 열 수 없습니다",
                document.source_file,
                img_path.display()
            )
        })?;
        loaded.push(LoadedPage {
            page: page.page,
            raw_image: Arc::new(dyn_img.into_rgb8()),
        });
    }

    Ok((loaded, false))
}

fn ensure_writable_dir(dir: &Path, force: bool) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    if !dir.is_dir() {
        bail!("출력 경로가 디렉터리가 아닙니다: {}", dir.display());
    }
    if !force && fs::read_dir(dir)?.next().is_some() {
        bail!(
            "출력 디렉터리가 비어 있지 않습니다: {} ('덮어쓰기 허용'을 체크하세요)",
            dir.display()
        );
    }
    Ok(())
}

struct CleanupGuard {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    committed: bool,
}

impl CleanupGuard {
    fn new() -> Self {
        Self {
            files: Vec::new(),
            dirs: Vec::new(),
            committed: false,
        }
    }

    fn ensure_dir(&mut self, dir: &Path) -> Result<()> {
        if !dir.exists() {
            fs::create_dir_all(dir)
                .with_context(|| format!("출력 디렉터리 생성 실패: {}", dir.display()))?;
            self.dirs.push(dir.to_path_buf());
        }
        Ok(())
    }

    fn record_file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for file in self.files.iter().rev() {
            let _ = fs::remove_file(file);
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn region_center_in_zones(region: &Region, zones: &[ExclusionZone]) -> bool {
    if zones.is_empty() || region.polygon.is_empty() {
        return false;
    }
    let n = region.polygon.len() as f32;
    let cx = region.polygon.iter().map(|p| p.x).sum::<f32>() / n;
    let cy = region.polygon.iter().map(|p| p.y).sum::<f32>() / n;
    zones.iter().any(|z| z.contains_center(cx, cy))
}

fn should_keep_region(
    raw_image: &RgbImage,
    region: &Region,
    parsed: &ParsedDimension<'_>,
    filter_non_dimensions: bool,
    notes_zones: &[ExclusionZone],
) -> bool {
    if !filter_non_dimensions {
        return true;
    }
    !region_center_in_zones(region, notes_zones) && keep_dimension(raw_image, region, parsed)
}
