//! CAD inspection workbench: all menus and review controls on the left, full-height live drawing canvas on the right.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::Instant,
};

use eframe::{
    CreationContext,
    egui::{
        self, Align, Align2, Area, Button, Color32, CornerRadius, DragValue, FontData,
        FontDefinitions, FontFamily, FontId, Frame, Grid, Id, Key, Layout, Margin, Modifiers,
        Order, Pos2, ProgressBar, Rect, RichText, ScrollArea, Sense, Slider, Stroke, StrokeKind,
        TextEdit, TextureHandle, TextureOptions, Ui, Vec2, ViewportCommand,
    },
};
use fastocr_ocr::{OarEngine, OcrEngine, REQUIRED_ASSET_FILES};
use fastocr_parse::{Kind, Tolerance};
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, FontFace, InspectionStatus, PageAnnotation,
    font::read_font_bytes, read_system_malgun_bytes,
};
use fastocr_rules::RuleEngine;
use rfd::FileDialog;

use crate::{
    args::GuiArgs,
    canvas::{
        LoupeCropMeta, MAX_DISPLAY_TEXTURE_SIDE, PlacedBadge, ScanHudState, build_loupe_crop,
        compute_badge_dropdown_pos, compute_badge_layout, format_overlay_label,
        hit_test_screen_markings, make_display_texture_image, make_thumbnail, markings_in_marquee,
        paint_add_marking_box, paint_cyber_scan_overlay, paint_item_badge, paint_item_leader,
        paint_item_polygon, paint_marquee_box, paint_spotlight_dim, screen_rect_to_image_bbox,
    },
    logger,
    session::{PageStreamUpdate, ReviewSession, StatusFilter, finite_bbox, format_reason_korean},
    theme::{Palette, ThemeMode, apply_theme},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_WHEEL_ZOOM_STEP_PCT: f32 = 1.0;
const WHEEL_ZOOM_PRESETS: [f32; 5] = [1.0, 2.0, 5.0, 10.0, 20.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Review,
    Pages,
    Settings,
}

enum LoadEvent {
    PasswordNeeded { path: PathBuf, wrong_password: bool },
    Finished(Box<Result<ReviewSession, String>>),
}

struct LoadJob {
    rx: Receiver<LoadEvent>,
    target_name: String,
}

enum MarkingEvent {
    LoadingModel,
    ScanningPage {
        page_idx: usize,
        total_pages: usize,
    },
    PageDetected {
        page_idx: usize,
        polygons: Vec<Vec<fastocr_render::Point>>,
        chunk_size: usize,
    },
    PageBatch {
        page_idx: usize,
        new_items: Vec<AnnotationItem>,
        processed: usize,
        total: usize,
    },
    PageMarked {
        page_idx: usize,
        page_annotation: PageAnnotation,
    },
    Finished(Arc<OarEngine>),
    Failed(String),
}

struct MarkingJob {
    rx: Receiver<MarkingEvent>,
    total_pages: usize,
    completed_pages: usize,
    scanning_page: Option<usize>,
    page_processed: usize,
    page_total: usize,
    page_kept: usize,
    stage_text: String,
}

struct PdfPasswordPrompt {
    path: PathBuf,
    wrong_password: bool,
}

#[derive(Clone)]
struct DeleteConfirmPrompt {
    page_idx: usize,
    item_ids: Vec<usize>,
    preview_lines: Vec<String>,
}

struct ListRow {
    id: usize,
    raw: String,
    gauge: Option<String>,
    status: InspectionStatus,
    manual: bool,
    min_conf: Option<f32>,
}

pub struct FastOcrApp {
    rules_path: PathBuf,
    assets_dir: PathBuf,
    log_dir: PathBuf,
    font_path: Option<PathBuf>,
    render_font: Option<FontFace>,
    cached_rules_preview: Result<Vec<String>, String>,
    cached_missing_assets: Vec<&'static str>,
    recent_log_lines: Vec<String>,
    show_log_viewer: bool,
    theme_mode: ThemeMode,
    sidebar_tab: SidebarTab,
    session: Option<ReviewSession>,
    cached_engine: Option<(PathBuf, Arc<OarEngine>)>,
    pending_load: Option<LoadJob>,
    pending_marking: Option<MarkingJob>,
    scan_hud: Option<(usize, ScanHudState)>,
    item_arrivals: HashMap<(usize, usize), f64>,
    main_texture: Option<(usize, TextureHandle)>,
    scaled_texture_logged_page: Option<(usize, u32)>,
    thumb_textures: Vec<Option<TextureHandle>>,
    loupe_cache: Option<((usize, usize), TextureHandle, LoupeCropMeta)>,
    canvas_avail_size: Vec2,
    zoom: f32,
    pan: Vec2,
    fit_next_frame: bool,
    show_overlay: bool,
    spotlight_selected: bool,
    show_text_with_gauge: bool,
    show_loupe_preview: bool,
    enable_marking_animation: bool,
    filter_non_dimensions: bool,
    hovered_list_item_id: Option<usize>,
    scroll_list_to_selected: bool,
    allow_overwrite: bool,
    search_query: String,
    custom_gauge_draft: String,
    note_draft: String,
    draft_key: Option<(usize, usize)>,
    status_message: String,
    last_error: Option<String>,
    hover_canvas_coords: Option<(i32, i32)>,
    show_help_modal: bool,
    confirm_close_modal: bool,
    pdf_password_modal: Option<PdfPasswordPrompt>,
    pdf_password_draft: String,
    allow_close_unsaved: bool,
    pending_export_and_close: bool,
    general_tolerance_draft: String,
    general_tolerance_override: Option<f64>,
    default_general_tol: f64,
    wheel_point_accum_y: f32,
    wheel_zoom_step_pct: f32,
    marquee_drag: Option<(Pos2, Pos2, bool)>,
    add_marking_drag: Option<(Pos2, Pos2)>,
    confirm_delete_modal: Option<DeleteConfirmPrompt>,
    gauge_shortcuts: BTreeMap<String, char>,
    recording_shortcut_gauge: Option<String>,
    canvas_badge_menu: Option<(usize, usize)>,
}

impl FastOcrApp {
    pub fn new(cc: &CreationContext<'_>, args: GuiArgs) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let log_dir = match args.log_dir.clone() {
            Some(custom) => logger::init(custom),
            None => logger::active_log_dir().unwrap_or_else(|| {
                let cwd = std::env::current_dir().ok();
                logger::init(logger::resolve_default_log_dir(
                    exe_dir.as_deref(),
                    cwd.as_deref(),
                ))
            }),
        };

        let mut status_notes = Vec::new();
        let (render_font, font_error) = load_runtime_fonts(&cc.egui_ctx, args.font_path.as_deref());
        if let Some(err) = font_error {
            logger::log_warn(&format!("한글 폰트 초기화 경고: {err}"));
            status_notes.push(err);
        }

        let theme_mode = ThemeMode::Light;
        apply_theme(&cc.egui_ctx, theme_mode);

        let initial_shortcuts = load_gauge_shortcuts(&shortcuts_config_path(&args.rules_path));

        let mut app = Self {
            rules_path: args.rules_path,
            assets_dir: args.assets_dir,
            log_dir,
            font_path: args.font_path,
            render_font,
            cached_rules_preview: Err("초기화 중".to_owned()),
            cached_missing_assets: Vec::new(),
            recent_log_lines: Vec::new(),
            show_log_viewer: false,
            theme_mode,
            sidebar_tab: SidebarTab::Review,
            session: None,
            cached_engine: None,
            pending_load: None,
            pending_marking: None,
            scan_hud: None,
            item_arrivals: HashMap::new(),
            main_texture: None,
            scaled_texture_logged_page: None,
            thumb_textures: Vec::new(),
            loupe_cache: None,
            canvas_avail_size: Vec2::new(900.0, 700.0),
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_next_frame: true,
            show_overlay: true,
            spotlight_selected: true,
            show_text_with_gauge: false,
            show_loupe_preview: true,
            enable_marking_animation: true,
            filter_non_dimensions: true,
            hovered_list_item_id: None,
            scroll_list_to_selected: false,
            allow_overwrite: true,
            search_query: String::new(),
            custom_gauge_draft: String::new(),
            note_draft: String::new(),
            draft_key: None,
            status_message: if status_notes.is_empty() {
                "도면(TIFF/PDF/이미지/EXR)을 열면 우측 캔버스에 표시되며 '계측기 마킹 시작'이 활성화됩니다."
                    .to_owned()
            } else {
                status_notes.join(" | ")
            },
            last_error: None,
            hover_canvas_coords: None,
            show_help_modal: false,
            confirm_close_modal: false,
            pdf_password_modal: None,
            pdf_password_draft: String::new(),
            allow_close_unsaved: false,
            pending_export_and_close: false,
            general_tolerance_draft: String::new(),
            general_tolerance_override: None,
            default_general_tol: 0.5,
            wheel_point_accum_y: 0.0,
            wheel_zoom_step_pct: DEFAULT_WHEEL_ZOOM_STEP_PCT,
            marquee_drag: None,
            add_marking_drag: None,
            confirm_delete_modal: None,
            gauge_shortcuts: initial_shortcuts,
            recording_shortcut_gauge: None,
            canvas_badge_menu: None,
        };
        app.refresh_settings_cache();

        if let Some(open_path) = args.open_path {
            app.open_any_path(&cc.egui_ctx, open_path);
        }

        app
    }

    fn refresh_settings_cache(&mut self) {
        self.cached_missing_assets = OarEngine::missing_assets(&self.assets_dir);
        let loaded_rules = RuleEngine::from_yaml_file(&self.rules_path);
        if let Ok(r) = &loaded_rules {
            self.default_general_tol = r.default_general_tolerance_plus_minus();
        }
        self.cached_rules_preview = loaded_rules
            .map(|r| r.configured_gauges())
            .map_err(|e| e.to_string());
        self.recent_log_lines = logger::read_recent_lines(40);
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.theme_mode)
    }

    fn is_busy(&self) -> bool {
        self.pending_load.is_some() || self.pending_marking.is_some()
    }

    fn open_any_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.is_busy() {
            self.set_error("현재 도면 로드 또는 계측기 마킹이 진행 중입니다.".to_owned());
            return;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();

        match ext.as_str() {
            "json" => match RuleEngine::from_yaml_file(&self.rules_path)
                .map_err(anyhow::Error::from)
                .and_then(|rules| {
                    ReviewSession::from_results_json(&path, self.rules_path.clone(), &rules)
                }) {
                Ok(session) => {
                    self.install_session(session, format!("JSON 로드 완료: {}", path.display()))
                }
                Err(err) => self.set_error(format!("JSON 열기 실패: {err:#}")),
            },
            "yaml" | "yml" => {
                self.reload_rules_from_path(path);
            }
            _ => {
                self.start_open_drawing_with_password(ctx, path, None);
            }
        }
    }

    fn pick_and_open_drawing(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        if let Some(path) = FileDialog::new()
            .add_filter(
                "모든 도면 파일 (TIFF/PDF/이미지)",
                &[
                    "tif", "tiff", "pdf", "png", "jpg", "jpeg", "bmp", "webp", "gif", "ico", "pnm",
                    "pbm", "pgm", "ppm", "tga", "hdr", "exr", "dds", "wdp", "jxr", "heic", "heif",
                    "avif",
                ],
            )
            .add_filter("TIFF 도면", &["tif", "tiff"])
            .add_filter("PDF 문서", &["pdf"])
            .add_filter(
                "이미지 파일",
                &[
                    "png", "jpg", "jpeg", "bmp", "webp", "gif", "ico", "tga", "exr",
                ],
            )
            .add_filter("모든 파일", &["*"])
            .pick_file()
        {
            self.start_open_drawing_with_password(ctx, path, None);
        }
    }

    fn pick_and_open_json(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        if let Some(path) = FileDialog::new()
            .add_filter("Fast-OCR 결과 JSON", &["json"])
            .pick_file()
        {
            self.open_any_path(ctx, path);
        }
    }

    fn pick_and_load_rules(&mut self) {
        if let Some(path) = FileDialog::new()
            .add_filter("계측기 규칙 YAML", &["yaml", "yml"])
            .pick_file()
        {
            self.reload_rules_from_path(path);
        }
    }

    fn pick_assets_dir(&mut self) {
        if let Some(dir) = FileDialog::new().pick_folder() {
            if self.assets_dir != dir {
                self.cached_engine = None;
                self.assets_dir = dir;
            }
            self.refresh_settings_cache();
            if self.cached_missing_assets.is_empty() {
                self.last_error = None;
                logger::log_info(&format!(
                    "오프라인 OCR 모델 폴더 변경 확인 완료: {}",
                    self.assets_dir.display()
                ));
                self.status_message = format!(
                    "오프라인 OCR 모델 폴더 확인 완료: {}",
                    self.assets_dir.display()
                );
            } else {
                self.set_error(format!(
                    "모델 폴더에 필수 자산 {}개 누락: {}",
                    self.cached_missing_assets.len(),
                    self.cached_missing_assets.join(", ")
                ));
            }
        }
    }

    fn pick_and_export(&mut self) -> bool {
        let Some(dir) = FileDialog::new().pick_folder() else {
            return false;
        };
        self.export_session(dir)
    }

    fn start_open_drawing_with_password(
        &mut self,
        ctx: &egui::Context,
        drawing_path: PathBuf,
        pdf_password: Option<String>,
    ) {
        if self.is_busy() {
            self.set_error("현재 다른 작업이 진행 중입니다.".to_owned());
            return;
        }

        let rules_path = self.rules_path.clone();
        let ctx_clone = ctx.clone();
        let target_for_pw = drawing_path.clone();
        let target_name = file_label(&drawing_path);
        let file_bytes = std::fs::metadata(&drawing_path).map(|m| m.len()).ok();
        logger::log_info(&format!(
            "도면 열기 시작: path={} | bytes={} | password_supplied={}",
            drawing_path.display(),
            file_bytes
                .map(|b| b.to_string())
                .unwrap_or_else(|| "unknown".to_owned()),
            pdf_password.is_some(),
        ));

        let (tx, rx) = mpsc::channel();
        self.pending_load = Some(LoadJob {
            rx,
            target_name: target_name.clone(),
        });
        self.last_error = None;
        self.status_message = format!("도면 파일 불러오는 중: {target_name}");

        let worker = move || {
            let started = Instant::now();
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (|| -> anyhow::Result<ReviewSession> {
                    let rules = RuleEngine::from_yaml_file(&rules_path)?;
                    ReviewSession::open_unmarked_with_password(
                        &drawing_path,
                        rules_path,
                        &rules,
                        pdf_password.as_deref(),
                    )
                })()
            }));
            let elapsed_ms = started.elapsed().as_millis();
            match caught {
                Ok(outcome) => {
                    if let Err(err) = &outcome {
                        let pw_status = err.chain().find_map(|cause| {
                            match cause.downcast_ref::<fastocr_preprocess::DecodeError>() {
                                Some(fastocr_preprocess::DecodeError::WrongPassword) => Some(true),
                                Some(fastocr_preprocess::DecodeError::PasswordRequired) => {
                                    Some(false)
                                }
                                _ => None,
                            }
                        });
                        if let Some(wrong_password) = pw_status {
                            logger::log_info(&format!(
                                "PDF 암호 입력 요청: file={} | wrong_password={} | {}ms",
                                target_for_pw.display(),
                                wrong_password,
                                elapsed_ms,
                            ));
                            let _ = tx.send(LoadEvent::PasswordNeeded {
                                path: target_for_pw,
                                wrong_password,
                            });
                            ctx_clone.request_repaint();
                            return;
                        }
                        logger::log_error(&format!("도면 디코드 실패 ({elapsed_ms}ms): {err:#}"));
                    } else if let Ok(session) = &outcome {
                        let dims_summary: Vec<String> = session
                            .document
                            .pages
                            .iter()
                            .take(6)
                            .map(|p| format!("p{}:{}x{}", p.page, p.width_px, p.height_px))
                            .collect();
                        logger::log_info(&format!(
                            "도면 디코드 완료: pages={} | {} | {}ms",
                            session.document.pages.len(),
                            dims_summary.join(", "),
                            elapsed_ms,
                        ));
                    }
                    let _ = tx.send(LoadEvent::Finished(Box::new(
                        outcome.map_err(|err| format!("{err:#}")),
                    )));
                }
                Err(payload) => {
                    let msg = panic_payload_message(payload);
                    logger::log_fatal(&format!("도면 로딩 스레드 패닉 ({elapsed_ms}ms): {msg}"));
                    let _ = tx.send(LoadEvent::Finished(Box::new(Err(format!(
                        "내부 오류(패닉): {msg}"
                    )))));
                }
            }
            ctx_clone.request_repaint();
        };
        if let Err(err) = spawn_worker("fastocr-load", worker) {
            self.pending_load = None;
            self.set_error(err);
        }
    }

    fn start_marking(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let Some(session) = self.session.as_mut() else {
            self.set_error("먼저 도면 파일을 여세요.".to_owned());
            return;
        };
        if !session.has_clean_base_images {
            self.set_error("원본 도면 이미지가 없어 재마킹할 수 없습니다.".to_owned());
            return;
        }

        // Reset existing items so live streaming reveals fresh page results cleanly.
        session.is_marked = false;
        session.clear_selection();
        for page in &mut session.document.pages {
            page.items.clear();
        }
        let now = ctx.input(|i| i.time);
        self.scan_hud = Some((0, ScanHudState::new(now)));
        self.item_arrivals.clear();
        self.marquee_drag = None;
        self.add_marking_drag = None;
        self.confirm_delete_modal = None;
        self.canvas_badge_menu = None;
        self.show_overlay = true;
        self.sidebar_tab = SidebarTab::Review;
        self.loupe_cache = None;
        self.draft_key = None;
        self.hovered_list_item_id = None;
        self.last_error = None;

        let total_pages = session.raw_pages.len();
        let source_file = session.document.source_file.clone();
        let page_inputs: Vec<_> = session
            .raw_pages
            .iter()
            .enumerate()
            .map(|(idx, raw)| {
                let dpi = session.document.pages.get(idx).and_then(|p| p.dpi);
                (idx, raw.clone(), dpi)
            })
            .collect();

        let rules_path = self.rules_path.clone();
        let assets_dir = self.assets_dir.clone();
        let reusable_engine = self
            .cached_engine
            .as_ref()
            .filter(|(dir, _)| dir == &assets_dir)
            .map(|(_, engine)| Arc::clone(engine));
        let filter_non_dimensions = self.filter_non_dimensions;
        let general_tolerance_override = self.general_tolerance_override;
        logger::log_info(&format!(
            "계측기 마킹 시작: file={} | pages={} | engine_cached={} | filter_non_dimensions={} | rules={} | assets={}",
            source_file,
            total_pages,
            reusable_engine.is_some(),
            filter_non_dimensions,
            rules_path.display(),
            assets_dir.display(),
        ));
        let ctx_clone = ctx.clone();

        let (tx, rx) = mpsc::channel();
        self.pending_marking = Some(MarkingJob {
            rx,
            total_pages,
            completed_pages: 0,
            scanning_page: Some(0),
            page_processed: 0,
            page_total: 0,
            page_kept: 0,
            stage_text: "오프라인 OCR 모델 준비 중...".to_owned(),
        });
        self.status_message = "계측기 마킹을 시작합니다...".to_owned();

        let worker = move || {
            let total_started = Instant::now();
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (|| -> anyhow::Result<Arc<OarEngine>> {
                    let _ = tx.send(MarkingEvent::LoadingModel);
                    ctx_clone.request_repaint();

                    let rules = RuleEngine::from_yaml_file(&rules_path)?;
                    let engine = match reusable_engine {
                        Some(existing) => existing,
                        None => {
                            let load_start = Instant::now();
                            let loaded = Arc::new(OarEngine::load(&assets_dir)?);
                            logger::log_info(&format!(
                                "OarEngine 로드 완료 ({}ms)",
                                load_start.elapsed().as_millis()
                            ));
                            loaded
                        }
                    };

                    for (page_idx, loaded_page, dpi) in page_inputs {
                        let _ = tx.send(MarkingEvent::ScanningPage {
                            page_idx,
                            total_pages,
                        });
                        ctx_clone.request_repaint();

                        let (w, h) = loaded_page.raw_image.dimensions();
                        logger::log_info(&format!(
                            "OCR 인식 시작: page {}/{total_pages} ({w}x{h})",
                            page_idx + 1,
                        ));
                        let page_start = Instant::now();
                        let (page_annotation, filtered_out) =
                            ReviewSession::recognize_page_streaming(
                                &loaded_page,
                                dpi,
                                &rules,
                                engine.as_ref(),
                                filter_non_dimensions,
                                general_tolerance_override,
                                |update| {
                                    let ev = match update {
                                        PageStreamUpdate::Detected {
                                            polygons,
                                            chunk_size,
                                        } => MarkingEvent::PageDetected {
                                            page_idx,
                                            polygons,
                                            chunk_size,
                                        },
                                        PageStreamUpdate::LiveBatch {
                                            new_items,
                                            processed,
                                            total,
                                        } => MarkingEvent::PageBatch {
                                            page_idx,
                                            new_items,
                                            processed,
                                            total,
                                        },
                                    };
                                    let _ = tx.send(ev);
                                    ctx_clone.request_repaint();
                                },
                            )?;
                        let page_ms = page_start.elapsed().as_millis();
                        let kept = page_annotation.items.len();
                        let raw_total = kept + filtered_out;
                        let auto_cnt = page_annotation
                            .items
                            .iter()
                            .filter(|it| it.status == InspectionStatus::Auto)
                            .count();
                        let review_cnt = page_annotation
                            .items
                            .iter()
                            .filter(|it| it.status == InspectionStatus::NeedsReview)
                            .count();
                        logger::log_info(&format!(
                            "OCR 인식 완료: page {}/{total_pages} | raw={raw_total} -> kept={kept} (비치수 제외={filtered_out}) | Auto={auto_cnt}, NeedsReview={review_cnt} | {}ms",
                            page_idx + 1,
                            page_ms,
                        ));
                        let _ = tx.send(MarkingEvent::PageMarked {
                            page_idx,
                            page_annotation,
                        });
                        ctx_clone.request_repaint();
                    }

                    Ok(engine)
                })()
            }));
            let total_ms = total_started.elapsed().as_millis();

            match caught {
                Ok(Ok(engine)) => {
                    logger::log_info(&format!("계측기 마킹 워커 정상 종료 ({total_ms}ms)"));
                    let _ = tx.send(MarkingEvent::Finished(engine));
                }
                Ok(Err(err)) => {
                    logger::log_error(&format!("계측기 마킹 실패 ({total_ms}ms): {err:#}"));
                    let _ = tx.send(MarkingEvent::Failed(format!("{err:#}")));
                }
                Err(payload) => {
                    let msg = panic_payload_message(payload);
                    logger::log_fatal(&format!("계측기 마킹 스레드 패닉 ({total_ms}ms): {msg}"));
                    let _ = tx.send(MarkingEvent::Failed(format!("내부 오류(패닉): {msg}")));
                }
            }
            ctx_clone.request_repaint();
        };
        if let Err(err) = spawn_worker("fastocr-marking", worker) {
            self.pending_marking = None;
            self.set_error(err);
        }
    }

    fn poll_background_jobs(&mut self, ctx: &egui::Context) {
        self.poll_pending_load();
        self.poll_pending_marking(ctx);

        let now = ctx.input(|i| i.time);
        self.item_arrivals.retain(|_, start| now - *start < 0.42);
        if self.pending_marking.is_none()
            && self
                .scan_hud
                .as_ref()
                .is_some_and(|(_, hud)| hud.completed_at.is_some_and(|done| now - done >= 0.55))
        {
            self.scan_hud = None;
        }
        if self.pending_marking.is_some()
            || self.scan_hud.is_some()
            || !self.item_arrivals.is_empty()
        {
            ctx.request_repaint();
        }
    }

    fn poll_pending_load(&mut self) {
        let Some(job) = self.pending_load.as_ref() else {
            return;
        };
        let mut finished = None;
        let mut password_prompt = None;
        match job.rx.try_recv() {
            Ok(LoadEvent::PasswordNeeded {
                path,
                wrong_password,
            }) => {
                password_prompt = Some((path, wrong_password));
            }
            Ok(LoadEvent::Finished(res)) => {
                finished = Some(*res);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                finished = Some(Err(
                    "도면 로딩 스레드가 예기치 않게 종료되었습니다.".to_owned()
                ));
            }
        }

        if let Some((path, wrong_password)) = password_prompt {
            self.pending_load = None;
            self.pdf_password_draft.clear();
            self.pdf_password_modal = Some(PdfPasswordPrompt {
                path,
                wrong_password,
            });
            self.status_message = if wrong_password {
                "PDF 암호가 올바르지 않습니다. 다시 입력하세요.".to_owned()
            } else {
                "암호로 보호된 PDF입니다. 암호를 입력하세요.".to_owned()
            };
            return;
        }

        if let Some(result) = finished {
            self.pending_load = None;
            match result {
                Ok(session) => {
                    let msg = format!(
                        "도면 열기 완료: {} ({}쪽) — 좌측 '계측기 마킹 시작'을 누르세요.",
                        file_label(Path::new(&session.document.source_file)),
                        session.document.pages.len(),
                    );
                    self.install_session(session, msg);
                }
                Err(err) => self.set_error(format!("도면 열기 실패: {err}")),
            }
        }
    }

    fn poll_pending_marking(&mut self, ctx: &egui::Context) {
        let mut clear_job = false;
        let mut cached_engine_update: Option<Arc<OarEngine>> = None;
        let mut error_msg: Option<String> = None;

        let (events, unexpected_disconnect) = match self.pending_marking.as_ref() {
            Some(job) => drain_marking_rx(&job.rx),
            None => (Vec::new(), false),
        };
        if unexpected_disconnect {
            error_msg = Some("계측기 마킹 작업 스레드가 예기치 않게 종료되었습니다.".to_owned());
            clear_job = true;
        }

        let now = ctx.input(|i| i.time);
        for ev in events {
            match ev {
                MarkingEvent::LoadingModel => {
                    if let Some(job) = self.pending_marking.as_mut() {
                        job.stage_text = "오프라인 OCR 모델 로딩 중...".to_owned();
                    }
                    self.status_message = "오프라인 OCR 모델 로딩 중...".to_owned();
                }
                MarkingEvent::ScanningPage {
                    page_idx,
                    total_pages,
                } => {
                    if let Some(job) = self.pending_marking.as_mut() {
                        job.scanning_page = Some(page_idx);
                        job.page_processed = 0;
                        job.page_total = 0;
                        job.page_kept = 0;
                        job.stage_text =
                            format!("{}/{}쪽 치수 영역 스캔 중...", page_idx + 1, total_pages);
                    }
                    self.scan_hud = Some((page_idx, ScanHudState::new(now)));
                    if let Some(session) = self.session.as_mut()
                        && session.current_page_idx != page_idx
                    {
                        session.select_page(page_idx);
                        self.main_texture = None;
                        self.loupe_cache = None;
                        self.fit_next_frame = true;
                        self.draft_key = None;
                    }
                    self.status_message =
                        format!("{}/{}쪽 치수 영역 스캔 중...", page_idx + 1, total_pages);
                }
                MarkingEvent::PageDetected {
                    page_idx,
                    polygons,
                    chunk_size,
                } => {
                    let total = polygons.len();
                    if let Some(job) = self.pending_marking.as_mut() {
                        job.page_total = total;
                        job.stage_text = format!(
                            "{}/{}쪽 후보 {total}건 검출 — 실시간 판독 중...",
                            page_idx + 1,
                            job.total_pages
                        );
                    }
                    if let Some((hud_page, hud)) = self.scan_hud.as_mut()
                        && *hud_page == page_idx
                    {
                        hud.detected_polygons = polygons;
                        hud.chunk_size = chunk_size.max(1);
                        hud.total = total;
                    }
                }
                MarkingEvent::PageBatch {
                    page_idx,
                    new_items,
                    processed,
                    total,
                } => {
                    let added = new_items.len();
                    if self.enable_marking_animation {
                        for (idx, it) in new_items.iter().enumerate() {
                            self.item_arrivals
                                .insert((page_idx, it.id), now + (idx as f64) * 0.035);
                        }
                    }
                    if let Some(session) = self.session.as_mut() {
                        session.append_live_items(page_idx, new_items);
                    }
                    if let Some(job) = self.pending_marking.as_mut() {
                        job.page_processed = processed;
                        job.page_total = total;
                        job.page_kept += added;
                        job.stage_text = format!(
                            "{}/{}쪽 실시간 판독 중 ({processed}/{total} · 치수 {}건)",
                            page_idx + 1,
                            job.total_pages,
                            job.page_kept
                        );
                    }
                    if let Some((hud_page, hud)) = self.scan_hud.as_mut()
                        && *hud_page == page_idx
                    {
                        hud.processed = processed;
                        hud.total = total;
                        hud.kept_dims += added;
                    }
                    self.scroll_list_to_selected = true;
                }
                MarkingEvent::PageMarked {
                    page_idx,
                    page_annotation,
                } => {
                    if let Some(job) = self.pending_marking.as_mut() {
                        job.completed_pages += 1;
                    }
                    let kept = page_annotation.items.len();
                    if let Some(session) = self.session.as_mut() {
                        session.apply_marked_page(page_idx, page_annotation);
                    }
                    if let Some((hud_page, hud)) = self.scan_hud.as_mut()
                        && *hud_page == page_idx
                    {
                        hud.processed = hud.total;
                        hud.kept_dims = kept;
                        hud.completed_at = Some(now);
                    }
                    self.scroll_list_to_selected = true;
                    self.loupe_cache = None;
                }
                MarkingEvent::Finished(engine) => {
                    cached_engine_update = Some(engine);
                    clear_job = true;
                }
                MarkingEvent::Failed(err) => {
                    error_msg = Some(format!("계측기 마킹 실패: {err}"));
                    clear_job = true;
                }
            }
        }

        if let Some(engine) = cached_engine_update {
            self.cached_engine = Some((self.assets_dir.clone(), engine));
            self.last_error = None;
            if let Some(session) = self.session.as_mut() {
                session.is_marked = true;
                if session.document.pages.len() > 1 && session.current_page_idx != 0 {
                    session.select_page(0);
                    self.main_texture = None;
                    self.fit_next_frame = true;
                }
                let counts = session.summary_counts();
                self.status_message = format!(
                    "마킹 완료: {} ({}쪽, 전체 {} / Auto {} / 검토필요 {})",
                    file_label(Path::new(&session.document.source_file)),
                    session.document.pages.len(),
                    counts.total,
                    counts.auto,
                    counts.needs_review
                );
            }
            self.show_overlay = true;
            self.sidebar_tab = SidebarTab::Review;
        }
        if let Some(err) = error_msg {
            self.set_error(err);
        }
        if clear_job {
            self.pending_marking = None;
        }
    }

    fn install_session(&mut self, session: ReviewSession, message: String) {
        let page_len = session.raw_pages.len();
        self.session = Some(session);
        self.sidebar_tab = SidebarTab::Review;
        self.main_texture = None;
        self.scaled_texture_logged_page = None;
        self.thumb_textures = vec![None; page_len];
        self.loupe_cache = None;
        self.scan_hud = None;
        self.item_arrivals.clear();
        self.marquee_drag = None;
        self.add_marking_drag = None;
        self.confirm_delete_modal = None;
        self.canvas_badge_menu = None;
        self.hovered_list_item_id = None;
        self.scroll_list_to_selected = true;
        self.fit_next_frame = true;
        self.draft_key = None;
        self.search_query.clear();
        self.last_error = None;
        self.status_message = message;
    }

    fn apply_general_tolerance_override(&mut self) {
        if self.pending_marking.is_some() {
            self.set_error("마킹 진행 중에는 공통공차를 바꿀 수 없습니다.".to_owned());
            return;
        }
        let text = self.general_tolerance_draft.trim().to_owned();
        let new_override = if text.is_empty() {
            None
        } else {
            match parse_general_tolerance_input(&text) {
                Some(v) => Some(v),
                None => {
                    self.set_error(
                        "공통공차는 0보다 크고 10 이하인 숫자(mm)여야 합니다.".to_owned(),
                    );
                    return;
                }
            }
        };
        if new_override == self.general_tolerance_override {
            return;
        }
        self.general_tolerance_override = new_override;
        logger::log_info(&format!("공통공차 변경: {new_override:?}"));
        if self.session.is_some() {
            self.reload_rules_from_path(self.rules_path.clone());
        } else {
            self.last_error = None;
            self.status_message = match new_override {
                Some(v) => format!("공통공차 ±{v} mm 설정 (다음 마킹부터 적용)"),
                None => "공통공차를 YAML 기본값으로 되돌렸습니다.".to_owned(),
            };
        }
    }

    fn render_general_tolerance_card(&mut self, ui: &mut Ui, pal: Palette) {
        let mut apply = false;
        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("공통공차 (개별 공차 없는 치수)")
                        .strong()
                        .size(12.5),
                );
                ui.horizontal(|ui| {
                    ui.label("±");
                    let hint = format!("{} (YAML 기본)", self.default_general_tol);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.general_tolerance_draft)
                            .desired_width(80.0)
                            .hint_text(hint),
                    );
                    ui.label("mm");
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        apply = true;
                    }
                    if ui.button("적용").clicked() {
                        apply = true;
                    }
                    if ui.button("기본값").clicked() {
                        self.general_tolerance_draft.clear();
                        apply = true;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for preset in [0.3, 0.5, 2.0] {
                        if ui.small_button(format!("±{preset}")).clicked() {
                            self.general_tolerance_draft = preset.to_string();
                            apply = true;
                        }
                    }
                });
                let current = match self.general_tolerance_override {
                    Some(v) => format!("적용 중: ±{v} mm (사용자)"),
                    None => format!("적용 중: ±{} mm (YAML 기본)", self.default_general_tol),
                };
                ui.label(RichText::new(current).size(11.5));
            });
        if apply {
            self.apply_general_tolerance_override();
        }
    }

    fn reload_rules_from_path(&mut self, new_rules_path: PathBuf) {
        match RuleEngine::from_yaml_file(&new_rules_path) {
            Ok(rules) => {
                self.rules_path = new_rules_path.clone();
                self.refresh_settings_cache();
                if let Some(session) = self.session.as_mut() {
                    let res = session.reload_rules_with_general_tolerance(
                        new_rules_path.clone(),
                        &rules,
                        self.general_tolerance_override,
                    );
                    self.draft_key = None;
                    self.last_error = None;
                    logger::log_info(&format!(
                        "규칙 YAML 재적용: {} | updated={} | preserved={}",
                        new_rules_path.display(),
                        res.updated_items,
                        res.preserved_items
                    ));
                    self.status_message = format!(
                        "규칙 적용 완료 ({}): 자동 갱신 {}건, 확정/수동 유지 {}건",
                        file_label(&new_rules_path),
                        res.updated_items,
                        res.preserved_items
                    );
                } else {
                    self.last_error = None;
                    logger::log_info(&format!("규칙 YAML 로드: {}", new_rules_path.display()));
                    self.status_message = format!("규칙 로드 완료: {}", new_rules_path.display());
                }
            }
            Err(err) => {
                self.refresh_settings_cache();
                self.set_error(format!("규칙 YAML 로드 실패: {err:#}"));
            }
        }
    }

    fn ensure_render_font(&mut self) -> Result<&FontFace, String> {
        if self.render_font.is_none() {
            let loaded = match &self.font_path {
                Some(path) => FontFace::from_file(path),
                None => FontFace::load_system_malgun(),
            };
            match loaded {
                Ok(face) => self.render_font = Some(face),
                Err(err) => return Err(format!("렌더링 폰트 로드 실패: {err}")),
            }
        }
        self.render_font
            .as_ref()
            .ok_or_else(|| "폰트가 준비되지 않았습니다.".to_owned())
    }

    fn export_session(&mut self, out_dir: PathBuf) -> bool {
        let allow_overwrite = self.allow_overwrite;
        let font = match self.ensure_render_font() {
            Ok(face) => face.clone(),
            Err(msg) => {
                self.set_error(msg);
                return false;
            }
        };
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        match session.export_to_dir(&out_dir, &font, allow_overwrite) {
            Ok(summary) => {
                self.last_error = None;
                logger::log_info(&format!(
                    "내보내기 완료: dir={} | pages={} | total={} | confirmed={}",
                    summary.output_dir.display(),
                    summary.pages,
                    summary.total_items,
                    summary.confirmed_items
                ));
                self.status_message = format!(
                    "내보내기 완료: {} ({}쪽, 전체 {} / 확정 {})",
                    summary.output_dir.display(),
                    summary.pages,
                    summary.total_items,
                    summary.confirmed_items
                );
                true
            }
            Err(err) => {
                self.set_error(format!("내보내기 실패: {err:#}"));
                false
            }
        }
    }

    fn set_error(&mut self, message: String) {
        logger::log_error(&message);
        self.last_error = Some(message.clone());
        self.status_message = message;
    }

    fn sync_drafts(&mut self) {
        let Some(session) = self.session.as_ref() else {
            self.draft_key = None;
            return;
        };
        let key = session
            .selected_item_id
            .map(|id| (session.current_page_idx, id));
        if key == self.draft_key {
            return;
        }
        self.draft_key = key;
        if let Some(item) = session.selected_item() {
            self.custom_gauge_draft = item.gauge.clone().unwrap_or_default();
            self.note_draft = item.inspector_note.clone().unwrap_or_default();
        } else {
            self.custom_gauge_draft.clear();
            self.note_draft.clear();
        }
    }

    fn focus_selected_item(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let Some(raw) = session.current_raw_page() else {
            return;
        };
        let Some(item) = session.selected_item() else {
            return;
        };
        let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
            return;
        };
        let img_w = raw.raw_image.width().max(1) as f32;
        let img_h = raw.raw_image.height().max(1) as f32;
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;

        if self.zoom < 0.85 {
            let box_w = (max_x - min_x).max(80.0);
            let box_h = (max_y - min_y).max(40.0);
            let target_zoom = ((self.canvas_avail_size.x * 0.32) / box_w)
                .min((self.canvas_avail_size.y * 0.32) / box_h)
                .clamp(0.85, 2.4);
            self.zoom = target_zoom;
        }
        self.pan = Vec2::new(
            (img_w * 0.5 - cx) * self.zoom,
            (img_h * 0.5 - cy) * self.zoom,
        );
    }

    fn switch_page(&mut self, next_idx: usize) {
        if let Some(session) = self.session.as_mut()
            && next_idx < session.document.pages.len()
            && next_idx != session.current_page_idx
        {
            session.select_page(next_idx);
            self.main_texture = None;
            self.scaled_texture_logged_page = None;
            self.loupe_cache = None;
            self.marquee_drag = None;
            self.add_marking_drag = None;
            self.confirm_delete_modal = None;
            self.canvas_badge_menu = None;
            self.fit_next_frame = true;
            self.draft_key = None;
            self.scroll_list_to_selected = true;
        }
    }

    fn request_delete_selected(&mut self) {
        if self.is_busy() {
            return;
        }
        self.canvas_badge_menu = None;
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let page_idx = session.current_page_idx;
        let item_ids = session.selected_ids_sorted();
        if item_ids.is_empty() {
            return;
        }
        let Some(page) = session.document.pages.get(page_idx) else {
            return;
        };
        let mut preview_lines: Vec<String> = item_ids
            .iter()
            .take(6)
            .filter_map(|id| page.items.iter().find(|it| it.id == *id))
            .map(|it| {
                let raw = it.raw_text.as_deref().unwrap_or("(없음)");
                let gauge = it.gauge.as_deref().unwrap_or("미할당");
                format!("#{} · {} · {}", it.id, raw, gauge)
            })
            .collect();
        if item_ids.len() > 6 {
            preview_lines.push(format!("… 외 {}건", item_ids.len() - 6));
        }
        self.confirm_delete_modal = Some(DeleteConfirmPrompt {
            page_idx,
            item_ids,
            preview_lines,
        });
    }

    fn configured_gauge_list(&self) -> Vec<String> {
        let mut out = if let Some(s) = self.session.as_ref() {
            s.available_gauges.clone()
        } else if let Ok(gauges) = &self.cached_rules_preview {
            gauges.clone()
        } else {
            Vec::new()
        };
        for fallback in ["R.G", "C.G", "3차원", "V.C", "줄자", "M.M"] {
            if !out.iter().any(|g| g == fallback) {
                out.push(fallback.to_owned());
            }
        }
        out
    }

    fn format_gauge_with_shortcut(&self, gauge: &str) -> String {
        match self.gauge_shortcuts.get(gauge) {
            Some(ch) => format!("{gauge} ({ch})"),
            None => gauge.to_owned(),
        }
    }

    fn format_gauge_compact(&self, gauge: &str) -> String {
        match self.gauge_shortcuts.get(gauge) {
            Some(ch) => format!("{gauge}({ch})"),
            None => gauge.to_owned(),
        }
    }

    fn selected_common_gauge_label(&self) -> String {
        let Some(session) = self.session.as_ref() else {
            return "계측기 선택".to_owned();
        };
        let ids = session.selected_ids_sorted();
        let Some(page) = session.current_page() else {
            return "계측기 선택".to_owned();
        };
        let mut gauges = ids
            .iter()
            .filter_map(|id| page.items.iter().find(|it| it.id == *id))
            .map(|it| it.gauge.as_deref());
        let Some(first) = gauges.next() else {
            return "계측기 선택".to_owned();
        };
        if gauges.all(|g| g == first) {
            first.unwrap_or("미할당").to_owned()
        } else {
            "계측기 변경".to_owned()
        }
    }

    fn apply_gauge_to_selected(&mut self, new_gauge: Option<String>) {
        self.canvas_badge_menu = None;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let page_idx = session.current_page_idx;
        let ids = session.selected_ids_sorted();
        if ids.is_empty() {
            return;
        }
        let normalized = new_gauge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        for &id in &ids {
            session.set_item_gauge(page_idx, id, normalized.clone());
        }
        self.custom_gauge_draft = normalized.clone().unwrap_or_default();
        self.draft_key = None;
        let label = normalized.as_deref().unwrap_or("미할당");
        logger::log_info(&format!(
            "계측기 변경 적용: page={} | count={} | gauge={label} | ids={ids:?}",
            page_idx + 1,
            ids.len()
        ));
        self.status_message = if ids.len() == 1 {
            format!("항목 #{} 계측기 → {label}", ids[0])
        } else {
            format!("선택 {}건 계측기 → {label}", ids.len())
        };
    }

    fn jump_next_needs_review(&mut self) {
        let next = self.session.as_ref().and_then(|s| s.next_needs_review());
        if let Some((target_page, item_id)) = next
            && let Some(session) = self.session.as_mut()
        {
            let page_changed = session.current_page_idx != target_page;
            if page_changed {
                session.select_page(target_page);
                self.main_texture = None;
                self.loupe_cache = None;
            }
            session.select_single_item(Some(item_id));
            self.sidebar_tab = SidebarTab::Review;
            self.draft_key = None;
            self.scroll_list_to_selected = true;
            self.focus_selected_item();
            self.status_message = format!("검토 필요 항목 #{item_id} ({}쪽) 선택", target_page + 1);
        } else {
            self.status_message = "남은 검토 필요 항목이 없습니다.".to_owned();
        }
    }

    fn step_visible_selection(&mut self, delta: isize) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let visible_ids: Vec<usize> = session
            .visible_items_filtered(session.current_page_idx, &self.search_query)
            .into_iter()
            .map(|it| it.id)
            .collect();
        if visible_ids.is_empty() {
            return;
        }
        let next_idx = match session
            .selected_item_id
            .and_then(|id| visible_ids.iter().position(|vid| *vid == id))
        {
            Some(pos) => {
                let len = visible_ids.len() as isize;
                ((pos as isize + delta).rem_euclid(len)) as usize
            }
            None => 0,
        };
        session.select_single_item(Some(visible_ids[next_idx]));
        self.draft_key = None;
        self.scroll_list_to_selected = true;
        self.focus_selected_item();
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        if self.sidebar_tab != SidebarTab::Settings {
            self.recording_shortcut_gauge = None;
        }
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close_unsaved
            && self.session.as_ref().is_some_and(|s| s.dirty)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_close_modal = true;
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(first_path) = dropped.into_iter().next() {
            self.open_any_path(ctx, first_path);
        }

        if let Some(target_gauge) = self.recording_shortcut_gauge.clone() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.recording_shortcut_gauge = None;
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)) {
                assign_gauge_shortcut(&mut self.gauge_shortcuts, &target_gauge, None);
                let path = shortcuts_config_path(&self.rules_path);
                let known = self.configured_gauge_list();
                if let Err(err) = save_gauge_shortcuts(&path, &self.gauge_shortcuts, &known) {
                    self.set_error(err);
                } else {
                    self.status_message = format!("{target_gauge} 단축키를 해제했습니다.");
                }
                self.recording_shortcut_gauge = None;
                return;
            }
            let no_mods =
                ctx.input(|i| !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command);
            if no_mods {
                let pressed_key =
                    ctx.input(|i| SHORTCUT_KEYS.iter().copied().find(|&k| i.key_pressed(k)));
                if let Some(key) = pressed_key
                    && let Some(ch) = egui_key_to_shortcut_char(key)
                {
                    let displaced =
                        assign_gauge_shortcut(&mut self.gauge_shortcuts, &target_gauge, Some(ch));
                    let path = shortcuts_config_path(&self.rules_path);
                    let known = self.configured_gauge_list();
                    if let Err(err) = save_gauge_shortcuts(&path, &self.gauge_shortcuts, &known) {
                        self.set_error(err);
                    } else {
                        self.status_message = match displaced {
                            Some(prev) => {
                                format!("{target_gauge} 단축키 → {ch} ({prev} 할당 해제됨)")
                            }
                            None => format!("{target_gauge} 단축키 → {ch} 저장 완료"),
                        };
                    }
                    self.recording_shortcut_gauge = None;
                }
            }
            return;
        }

        if self.is_busy()
            || self.show_help_modal
            || self.confirm_close_modal
            || self.confirm_delete_modal.is_some()
            || self.pdf_password_modal.is_some()
        {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.show_help_modal = false;
                self.confirm_close_modal = false;
                self.confirm_delete_modal = None;
                self.pdf_password_modal = None;
                self.pdf_password_draft.clear();
            }
            return;
        }

        let typing = ctx.egui_wants_keyboard_input();
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
            self.pick_and_open_drawing(ctx);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S))
            && self.session.as_ref().is_some_and(|s| s.is_marked)
        {
            self.pick_and_export();
            return;
        }
        if typing {
            return;
        }

        let no_mods = ctx.input(|i| !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command);
        if no_mods
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.selected_count() > 0)
        {
            let matched_gauge = ctx.input(|i| {
                SHORTCUT_KEYS.iter().copied().find_map(|k| {
                    if i.key_pressed(k) {
                        find_gauge_for_key(&self.gauge_shortcuts, k).map(str::to_owned)
                    } else {
                        None
                    }
                })
            });
            if let Some(gauge) = matched_gauge {
                self.apply_gauge_to_selected(Some(gauge));
                return;
            }
        }

        if no_mods && ctx.input(|i| i.key_pressed(Key::O)) {
            self.show_overlay = !self.show_overlay;
        }
        if ctx.input(|i| i.key_pressed(Key::H)) {
            self.spotlight_selected = !self.spotlight_selected;
        }
        if ctx.input(|i| i.key_pressed(Key::T)) {
            self.show_text_with_gauge = !self.show_text_with_gauge;
        }
        if ctx.input(|i| i.key_pressed(Key::F)) {
            self.focus_selected_item();
        }
        if ctx.input(|i| i.key_pressed(Key::Num0)) {
            self.fit_next_frame = true;
        }
        if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
            self.zoom = step_zoom_10pct(self.zoom, 1);
        }
        if ctx.input(|i| i.key_pressed(Key::Minus)) {
            self.zoom = step_zoom_10pct(self.zoom, -1);
        }

        if self.session.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)) {
                self.canvas_badge_menu = None;
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.selected_count() > 0)
                {
                    self.request_delete_selected();
                }
            } else if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.canvas_badge_menu = None;
                if self.add_marking_drag.is_some() {
                    self.add_marking_drag = None;
                    self.status_message = "수동 마킹 추가를 취소했습니다.".to_owned();
                } else if self.marquee_drag.is_some() {
                    self.marquee_drag = None;
                } else if let Some(session) = self.session.as_mut()
                    && session.selected_count() > 0
                {
                    session.clear_selection();
                    self.draft_key = None;
                    self.loupe_cache = None;
                    self.status_message = "마킹 선택을 해제했습니다.".to_owned();
                }
            } else if ctx.input(|i| i.key_pressed(Key::N) || i.key_pressed(Key::Space)) {
                self.jump_next_needs_review();
            } else if ctx.input(|i| i.key_pressed(Key::Enter)) {
                self.canvas_badge_menu = None;
                if let Some(session) = self.session.as_mut() {
                    let ids = session.selected_ids_sorted();
                    let page_idx = session.current_page_idx;
                    if ids.len() > 1 {
                        let mut changed = 0usize;
                        for id in &ids {
                            if session.set_item_status(page_idx, *id, InspectionStatus::Confirmed) {
                                changed += 1;
                            }
                        }
                        self.status_message = format!("선택 {changed}건 확정 완료");
                    } else if let Some(item_id) = ids.first().copied() {
                        session.set_item_status(page_idx, item_id, InspectionStatus::Confirmed);
                        self.status_message = format!("항목 #{item_id} 확정 완료");
                    }
                }
            } else if ctx.input(|i| i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::PageUp)) {
                if let Some(cur) = self.session.as_ref().map(|s| s.current_page_idx)
                    && cur > 0
                {
                    self.switch_page(cur - 1);
                }
            } else if ctx.input(|i| i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::PageDown))
            {
                if let Some((cur, len)) = self
                    .session
                    .as_ref()
                    .map(|s| (s.current_page_idx, s.document.pages.len()))
                    && cur + 1 < len
                {
                    self.switch_page(cur + 1);
                }
            } else if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
                self.step_visible_selection(1);
            } else if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
                self.step_visible_selection(-1);
            }
        }
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.theme_mode = match self.theme_mode {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        };
        apply_theme(ctx, self.theme_mode);
    }

    fn render_left_sidebar(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::same(10))
            .stroke(Stroke::new(1.0, pal.border));

        egui::Panel::left("left_sidebar")
            .resizable(true)
            .default_size(420.0)
            .min_size(360.0)
            .max_size(580.0)
            .frame(frame)
            .show(ui, |ui| {
                // Pin status & advisory footer cleanly inside the left sidebar.
                self.render_left_footer(ui, pal);

                self.render_sidebar_header(ui, pal);
                ui.add_space(6.0);
                self.render_marking_action_card(ui, pal);
                ui.add_space(6.0);
                self.render_general_tolerance_card(ui, pal);
                if self.session.is_some() {
                    ui.add_space(6.0);
                    self.render_canvas_controls_strip(ui, pal);
                }
                ui.add_space(6.0);
                self.render_sidebar_nav_tabs(ui, pal);
                ui.add_space(6.0);

                match self.sidebar_tab {
                    SidebarTab::Review => self.render_sidebar_review_tab(ui, pal),
                    SidebarTab::Pages => self.render_sidebar_pages_tab(ui, pal),
                    SidebarTab::Settings => self.render_sidebar_settings_tab(ui, pal),
                }
            });
    }

    fn render_left_footer(&self, ui: &mut Ui, pal: Palette) {
        let footer_frame = Frame::NONE
            .fill(pal.card_bg)
            .inner_margin(Margin::symmetric(8, 6))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(6));

        egui::Panel::bottom("left_sidebar_footer")
            .frame(footer_frame)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if self.is_busy() {
                        ui.spinner();
                    }
                    if let Some(err) = self.last_error.as_deref() {
                        ui.label(RichText::new(err).color(pal.danger).size(11.5));
                    } else {
                        ui.label(
                            RichText::new(&self.status_message)
                                .size(11.5)
                                .color(pal.text),
                        );
                    }
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(ADVISORY_NOTICE)
                        .strong()
                        .size(11.0)
                        .color(pal.review),
                );
            });
    }

    fn render_sidebar_header(&mut self, ui: &mut Ui, pal: Palette) {
        let busy = self.is_busy();

        ui.horizontal(|ui| {
            Frame::NONE
                .fill(pal.accent)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Fast-OCR")
                            .strong()
                            .size(14.5)
                            .color(pal.accent_text),
                    );
                });
            ui.label(
                RichText::new(format!("v{VERSION}"))
                    .size(11.5)
                    .color(pal.muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("단축키").clicked() {
                    self.show_help_modal = true;
                }
                let theme_label = match self.theme_mode {
                    ThemeMode::Light => "다크",
                    ThemeMode::Dark => "라이트",
                };
                if ui.small_button(theme_label).clicked() {
                    self.toggle_theme(ui.ctx());
                }
            });
        });

        ui.add_space(6.0);

        let mut open_doc = false;
        let mut open_json = false;
        ui.columns(2, |cols| {
            let doc_btn = Button::new(
                RichText::new("도면 열기 (Ctrl+O)")
                    .strong()
                    .color(pal.accent_text),
            )
            .fill(pal.accent)
            .min_size(Vec2::new(cols[0].available_width(), 30.0));
            if cols[0]
                .add_enabled(!busy, doc_btn)
                .on_hover_text("TIFF · PDF · PNG/JPG/WebP/EXR 도면 열기")
                .clicked()
            {
                open_doc = true;
            }

            let json_btn = Button::new("결과 열기 (.json)")
                .min_size(Vec2::new(cols[1].available_width(), 30.0));
            if cols[1]
                .add_enabled(!busy, json_btn)
                .on_hover_text("저장된 results.json 검토 세션 열기")
                .clicked()
            {
                open_json = true;
            }
        });

        if open_doc {
            self.pick_and_open_drawing(ui.ctx());
        } else if open_json {
            self.pick_and_open_json(ui.ctx());
        }
    }

    fn render_marking_action_card(&mut self, ui: &mut Ui, pal: Palette) {
        let mut start_mark_clicked = false;
        let mut export_clicked = false;

        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                if let Some(load) = self.pending_load.as_ref() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!("도면 불러오는 중: {}", load.target_name))
                                .strong()
                                .size(12.5),
                        );
                    });
                    return;
                }

                if let Some(job) = self.pending_marking.as_ref() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(&job.stage_text).strong().size(12.5));
                    });
                    ui.add_space(4.0);
                    let denom = job.total_pages.max(1) as f32;
                    let page_frac = if job.page_total > 0 {
                        0.15 + 0.85 * (job.page_processed as f32 / job.page_total as f32)
                    } else {
                        0.08
                    };
                    let ratio = ((job.completed_pages as f32 + page_frac) / denom).clamp(0.05, 1.0);
                    let bar_text = if job.page_total > 0 {
                        format!(
                            "{}/{}쪽 · 실시간 {}/{}",
                            job.completed_pages + 1,
                            job.total_pages,
                            job.page_processed,
                            job.page_total
                        )
                    } else {
                        format!("{}/{} 페이지 완료", job.completed_pages, job.total_pages)
                    };
                    ui.add(
                        ProgressBar::new(ratio)
                            .desired_height(15.0)
                            .fill(pal.accent)
                            .corner_radius(CornerRadius::same(4))
                            .text(bar_text),
                    );
                    return;
                }

                let Some((file_title, page_len, is_marked, can_remark, dirty)) =
                    self.session.as_ref().map(|s| {
                        (
                            file_label(Path::new(&s.document.source_file)),
                            s.document.pages.len(),
                            s.is_marked,
                            s.has_clean_base_images,
                            s.dirty,
                        )
                    })
                else {
                    let disabled_btn = Button::new(
                        RichText::new("▶ 계측기 마킹 시작 (먼저 도면을 여세요)")
                            .size(12.5)
                            .color(pal.muted),
                    )
                    .fill(pal.surface_subtle)
                    .min_size(Vec2::new(ui.available_width(), 32.0));
                    ui.add_enabled(false, disabled_btn);
                    return;
                };

                ui.horizontal(|ui| {
                    let dirty_dot = if dirty { " ●" } else { "" };
                    ui.label(
                        RichText::new(format!("{file_title}{dirty_dot}"))
                            .strong()
                            .size(12.5)
                            .color(pal.accent),
                    );
                    ui.label(
                        RichText::new(format!("{page_len}쪽"))
                            .size(11.5)
                            .color(pal.muted),
                    );
                    if !is_marked {
                        Frame::NONE
                            .fill(pal.review_bg)
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("마킹 대기")
                                        .strong()
                                        .size(11.0)
                                        .color(pal.review),
                                );
                            });
                    }
                });

                ui.add_space(6.0);

                if !is_marked {
                    let start_btn = Button::new(
                        RichText::new("▶ 계측기 마킹 시작")
                            .strong()
                            .size(13.5)
                            .color(pal.accent_text),
                    )
                    .fill(pal.accent)
                    .min_size(Vec2::new(ui.available_width(), 34.0));
                    if ui
                        .add_enabled(can_remark, start_btn)
                        .on_hover_text("오프라인 OCR로 치수를 검출하고 계측기 마킹을 실행합니다")
                        .clicked()
                    {
                        start_mark_clicked = true;
                    }
                } else {
                    ui.columns(2, |cols| {
                        let remark_btn = Button::new("↻ 다시 마킹")
                            .min_size(Vec2::new(cols[0].available_width(), 28.0));
                        if cols[0]
                            .add_enabled(can_remark, remark_btn)
                            .on_hover_text("현재 YAML 규칙과 모델로 도면을 다시 마킹")
                            .clicked()
                        {
                            start_mark_clicked = true;
                        }

                        let export_btn = Button::new(
                            RichText::new("내보내기 (Ctrl+S)")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(pal.confirmed)
                        .min_size(Vec2::new(cols[1].available_width(), 28.0));
                        if cols[1]
                            .add(export_btn)
                            .on_hover_text("오버레이 PNG · CSV · JSON 저장")
                            .clicked()
                        {
                            export_clicked = true;
                        }
                    });
                }
            });

        if start_mark_clicked {
            self.start_marking(ui.ctx());
        } else if export_clicked {
            self.pick_and_export();
        }
    }

    fn render_canvas_controls_strip(&mut self, ui: &mut Ui, pal: Palette) {
        let mut switch_delta: Option<isize> = None;

        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (page_idx, total_pages, has_clean) =
                    self.session.as_ref().map_or((0, 1, true), |s| {
                        (
                            s.current_page_idx,
                            s.document.pages.len().max(1),
                            s.has_clean_base_images,
                        )
                    });

                ui.horizontal(|ui| {
                    if ui.add_enabled(page_idx > 0, Button::new("◀")).clicked() {
                        switch_delta = Some(-1);
                    }
                    ui.label(
                        RichText::new(format!("{}/{}쪽", page_idx + 1, total_pages))
                            .strong()
                            .size(12.0),
                    );
                    if ui
                        .add_enabled(page_idx + 1 < total_pages, Button::new("▶"))
                        .clicked()
                    {
                        switch_delta = Some(1);
                    }

                    ui.separator();

                    if ui.small_button("-").clicked() {
                        self.zoom = step_zoom_10pct(self.zoom, -1);
                    }
                    ui.label(
                        RichText::new(format!("{:.0}%", self.zoom * 100.0))
                            .monospace()
                            .size(11.5),
                    );
                    if ui.small_button("+").clicked() {
                        self.zoom = step_zoom_10pct(self.zoom, 1);
                    }
                    if ui
                        .small_button("맞춤")
                        .on_hover_text("화면 맞춤 (0)")
                        .clicked()
                    {
                        self.fit_next_frame = true;
                    }
                    if ui
                        .small_button("선택확대")
                        .on_hover_text("선택 치수 중심으로 이동 (F)")
                        .clicked()
                    {
                        self.focus_selected_item();
                    }
                });

                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.show_overlay, "마킹(O)");
                    ui.checkbox(&mut self.spotlight_selected, "집중(H)");
                    ui.checkbox(&mut self.show_text_with_gauge, "원문(T)");
                    ui.checkbox(&mut self.enable_marking_animation, "애니메이션");
                });

                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("휠 감도:").size(11.5).color(pal.muted))
                        .on_hover_text("마우스 휠 한 칸당 확대/축소 비율 (1~25%)");
                    for preset in WHEEL_ZOOM_PRESETS {
                        let active = (self.wheel_zoom_step_pct - preset).abs() < 0.05;
                        let btn = Button::new(
                            RichText::new(format!("{preset:.0}%"))
                                .size(11.0)
                                .color(if active { pal.accent_text } else { pal.text }),
                        )
                        .fill(if active {
                            pal.accent
                        } else {
                            pal.surface_subtle
                        })
                        .min_size(Vec2::new(28.0, 19.0));
                        if ui.add(btn).clicked() {
                            self.wheel_zoom_step_pct = preset;
                        }
                    }
                    ui.add(
                        DragValue::new(&mut self.wheel_zoom_step_pct)
                            .range(1.0..=25.0)
                            .speed(0.5)
                            .fixed_decimals(0)
                            .suffix("%"),
                    );
                    self.wheel_zoom_step_pct = self.wheel_zoom_step_pct.clamp(1.0, 25.0);
                });

                if !has_clean {
                    ui.label(
                        RichText::new("참고: 원본 도면 없이 기존 오버레이 PNG에서 열림")
                            .size(11.0)
                            .color(pal.danger),
                    );
                }
            });

        if let Some(delta) = switch_delta
            && let Some(cur) = self.session.as_ref().map(|s| s.current_page_idx)
        {
            let target = (cur as isize + delta).max(0) as usize;
            self.switch_page(target);
        }
    }

    fn render_sidebar_nav_tabs(&mut self, ui: &mut Ui, pal: Palette) {
        let (review_count, page_count) = self
            .session
            .as_ref()
            .map(|s| (s.summary_counts().needs_review, s.document.pages.len()))
            .unwrap_or((0, 0));

        let review_label = if review_count > 0 {
            format!("검토 ({review_count})")
        } else {
            "검토".to_owned()
        };
        let pages_label = if page_count > 0 {
            format!("페이지 ({page_count})")
        } else {
            "페이지".to_owned()
        };

        Frame::NONE
            .fill(pal.surface_subtle)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                ui.columns(3, |cols| {
                    let tabs = [
                        (SidebarTab::Review, review_label),
                        (SidebarTab::Pages, pages_label),
                        (SidebarTab::Settings, "설정".to_owned()),
                    ];
                    for (idx, (tab, label)) in tabs.into_iter().enumerate() {
                        let active = self.sidebar_tab == tab;
                        let btn = Button::new(
                            RichText::new(label).strong().size(12.5).color(if active {
                                pal.accent_text
                            } else {
                                pal.text
                            }),
                        )
                        .fill(if active {
                            pal.accent
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .min_size(Vec2::new(cols[idx].available_width(), 26.0));
                        if cols[idx].add(btn).clicked() {
                            self.sidebar_tab = tab;
                        }
                    }
                });
            });
    }

    fn render_sidebar_review_tab(&mut self, ui: &mut Ui, pal: Palette) {
        let Some((is_marked, counts, next_review_available)) = self.session.as_ref().map(|s| {
            (
                s.is_marked,
                s.summary_counts(),
                s.next_needs_review().is_some(),
            )
        }) else {
            self.hovered_list_item_id = None;
            Frame::NONE
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("치수 · 계측기 검토 메뉴").strong().size(13.5));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "모든 메뉴와 컨트롤은 좌측에 배치되어 있으며, 우측은 100% 도면 작업 캔버스입니다.\n'도면 열기' 후 상단의 '계측기 마킹 시작'을 누르세요.",
                        )
                        .size(12.0)
                        .color(pal.muted),
                    );
                });
            return;
        };

        if !is_marked && self.pending_marking.is_none() {
            self.hovered_list_item_id = None;
            Frame::NONE
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("도면 확인 준비 완료").strong().size(13.5));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "우측 캔버스에서 도면을 먼저 확인한 뒤, 위의 파란 '▶ 계측기 마킹 시작' 버튼을 눌러 치수 인식과 마킹을 실행하세요.",
                        )
                        .size(12.0)
                        .color(pal.muted),
                    );
                });
            return;
        }

        // 1. Clickable 4-tile KPI filter grid + progress
        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                let current_filter = self
                    .session
                    .as_ref()
                    .map_or(StatusFilter::All, |s| s.filter);
                let mut picked_filter = current_filter;
                ui.columns(4, |cols| {
                    render_kpi_filter_tile(
                        &mut cols[0],
                        "전체",
                        counts.total,
                        pal.text,
                        current_filter == StatusFilter::All,
                        pal,
                        || picked_filter = StatusFilter::All,
                    );
                    render_kpi_filter_tile(
                        &mut cols[1],
                        "검토",
                        counts.needs_review,
                        pal.review,
                        current_filter == StatusFilter::NeedsReview,
                        pal,
                        || picked_filter = StatusFilter::NeedsReview,
                    );
                    render_kpi_filter_tile(
                        &mut cols[2],
                        "Auto",
                        counts.auto,
                        pal.auto,
                        current_filter == StatusFilter::Auto,
                        pal,
                        || picked_filter = StatusFilter::Auto,
                    );
                    render_kpi_filter_tile(
                        &mut cols[3],
                        "확정",
                        counts.confirmed,
                        pal.confirmed,
                        current_filter == StatusFilter::Confirmed,
                        pal,
                        || picked_filter = StatusFilter::Confirmed,
                    );
                });
                if let Some(session) = self.session.as_mut() {
                    session.filter = picked_filter;
                }

                ui.add_space(5.0);
                let ratio = if counts.total > 0 {
                    counts.confirmed as f32 / counts.total as f32
                } else {
                    0.0
                };
                ui.add(
                    ProgressBar::new(ratio)
                        .desired_height(15.0)
                        .fill(pal.confirmed)
                        .corner_radius(CornerRadius::same(5))
                        .text(format!(
                            "확정 {:.0}% ({}/{})",
                            ratio * 100.0,
                            counts.confirmed,
                            counts.total
                        )),
                );
            });

        ui.add_space(6.0);

        // 2. Search + batch actions
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 32.0, 25.0],
                TextEdit::singleline(&mut self.search_query)
                    .hint_text("원문, 계측기, 메모, #ID 검색..."),
            );
            if ui.button("×").on_hover_text("검색 지우기").clicked() {
                self.search_query.clear();
            }
        });

        ui.horizontal_wrapped(|ui| {
            let next_btn = Button::new(RichText::new("다음 검토 (N)").strong().color(
                if next_review_available {
                    Color32::WHITE
                } else {
                    pal.muted
                },
            ))
            .fill(if next_review_available {
                pal.review
            } else {
                pal.card_bg
            });
            if ui
                .add_enabled(next_review_available, next_btn)
                .on_hover_text("다음 NeedsReview 항목으로 이동 (N 또는 Space)")
                .clicked()
            {
                self.jump_next_needs_review();
            }

            if let Some(session) = self.session.as_mut() {
                if ui.button("쪽 Auto 확정").clicked() {
                    let n = session.confirm_current_page_auto();
                    self.status_message = format!("현재 페이지 Auto {n}건 확정");
                }
                if ui.button("전체 Auto 확정").clicked() {
                    let n = session.confirm_all_auto();
                    self.status_message = format!("전체 페이지 Auto {n}건 확정");
                }
            }
        });

        ui.add_space(4.0);

        // 3. Live hover-synced marked item list
        let now = ui.ctx().input(|i| i.time);
        let ctrl_click = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let (page_idx, selected_set, primary_selected_id, list_rows) = {
            let Some(session) = self.session.as_ref() else {
                return;
            };
            let pidx = session.current_page_idx;
            let sel_set: HashSet<usize> = session.selected_ids_sorted().into_iter().collect();
            let sel = session.selected_item_id;
            let rows: Vec<ListRow> = session
                .visible_items_filtered(pidx, &self.search_query)
                .into_iter()
                .filter(|it| live_reveal_progress(&self.item_arrivals, pidx, it.id, now).is_some())
                .map(|it| {
                    let min_conf = match (it.detection_confidence, it.recognition_confidence) {
                        (Some(d), Some(r)) if d.is_finite() && r.is_finite() => Some(d.min(r)),
                        _ => None,
                    };
                    ListRow {
                        id: it.id,
                        raw: it.raw_text.clone().unwrap_or_else(|| "(빈 값)".to_owned()),
                        gauge: it.gauge.clone(),
                        status: it.status,
                        manual: it.manual_override,
                        min_conf,
                    }
                })
                .collect();
            (pidx, sel_set, sel, rows)
        };

        let prev_hover = self.hovered_list_item_id;
        let mut new_hover = None;
        let mut clicked_row_id = None;
        let mut inline_picked_gauge: Option<Option<String>> = None;
        let mut inline_confirm = false;
        let mut inline_unconfirm = false;
        let mut inline_delete = false;
        let mut inline_clear = false;
        let inline_gauges = self.configured_gauge_list();
        let inline_common_gauge = self.selected_common_gauge_label();
        let all_selected_confirmed = self.session.as_ref().is_some_and(|s| {
            let ids = s.selected_ids_sorted();
            !ids.is_empty()
                && s.current_page().is_some_and(|p| {
                    ids.iter().all(|id| {
                        p.items
                            .iter()
                            .find(|it| it.id == *id)
                            .is_some_and(|it| it.status == InspectionStatus::Confirmed)
                    })
                })
        });
        let list_h = (ui.available_height() * 0.36).clamp(115.0, 240.0);

        ScrollArea::vertical()
            .id_salt("dimension_list")
            .max_height(list_h)
            .show(ui, |ui| {
                for row in &list_rows {
                    let is_sel = selected_set.contains(&row.id);
                    let is_hov = prev_hover == Some(row.id);
                    let fg = pal.status_fg(row.status);
                    let bg = if is_sel {
                        pal.accent_bg
                    } else if is_hov {
                        pal.card_hover
                    } else {
                        pal.card_bg
                    };
                    let stroke = if is_sel {
                        Stroke::new(2.0, pal.selected)
                    } else if is_hov {
                        Stroke::new(1.5, pal.accent)
                    } else {
                        Stroke::new(1.0, pal.border)
                    };

                    let mut header_resp_opt = None;
                    let show_inline_menu =
                        is_sel && (primary_selected_id == Some(row.id) || selected_set.len() == 1);
                    Frame::NONE
                        .fill(bg)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let header_resp = ui
                                .horizontal(|ui| {
                                    let (bar_rect, _) = ui
                                        .allocate_exact_size(Vec2::new(4.0, 20.0), Sense::hover());
                                    ui.painter()
                                        .rect_filled(bar_rect, CornerRadius::same(2), fg);

                                    ui.label(
                                        RichText::new(format!("#{}", row.id))
                                            .monospace()
                                            .size(11.5)
                                            .color(pal.muted),
                                    );
                                    ui.label(RichText::new(&row.raw).strong().size(13.0));

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(conf) = row.min_conf {
                                            ui.label(
                                                RichText::new(format!("{:.0}%", conf * 100.0))
                                                    .size(11.0)
                                                    .color(pal.muted),
                                            );
                                        }
                                        let gauge_label = row.gauge.as_deref().unwrap_or("미할당");
                                        let chip_text = if row.manual {
                                            format!("{gauge_label} · 수동")
                                        } else {
                                            gauge_label.to_owned()
                                        };
                                        let chip_fill = pal.gauge_color(row.gauge.as_deref());
                                        Frame::NONE
                                            .fill(chip_fill)
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(Margin::symmetric(6, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(chip_text)
                                                        .strong()
                                                        .size(11.5)
                                                        .color(Color32::WHITE),
                                                );
                                            });
                                    });
                                })
                                .response;
                            header_resp_opt = Some(header_resp);

                            if show_inline_menu {
                                ui.add_space(4.0);
                                let inline_is_confirmed = if selected_set.len() > 1 {
                                    all_selected_confirmed
                                } else {
                                    row.status == InspectionStatus::Confirmed
                                };
                                if inline_is_confirmed {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_sized(
                                                Vec2::new(72.0, 19.0),
                                                Button::new(
                                                    RichText::new("↩ 되돌리기")
                                                        .strong()
                                                        .size(10.5)
                                                        .color(pal.review),
                                                )
                                                .fill(pal.review_bg)
                                                .stroke(Stroke::new(1.0, pal.review)),
                                            )
                                            .on_hover_text("확정 상태를 되돌려 다시 편집합니다")
                                            .clicked()
                                        {
                                            inline_unconfirm = true;
                                        }
                                        if selected_set.len() > 1 {
                                            ui.label(
                                                RichText::new(format!(
                                                    "({}건)",
                                                    selected_set.len()
                                                ))
                                                .size(10.5)
                                                .color(pal.selected),
                                            );
                                            if ui.small_button("해제").clicked() {
                                                inline_clear = true;
                                            }
                                        }
                                    });
                                } else {
                                    let sel_label = if selected_set.len() > 1 {
                                        inline_common_gauge.as_str()
                                    } else {
                                        row.gauge.as_deref().unwrap_or("미할당")
                                    };
                                    if let Some(picked) = self.render_uniform_gauge_buttons(
                                        ui,
                                        &inline_gauges,
                                        sel_label,
                                        18.0,
                                        pal,
                                    ) {
                                        inline_picked_gauge = Some(picked);
                                    }
                                    ui.add_space(2.0);
                                    ui.horizontal(|ui| {
                                        let action_w = 54.0_f32;
                                        if ui
                                            .add_sized(
                                                Vec2::new(action_w, 19.0),
                                                Button::new(
                                                    RichText::new("확정")
                                                        .strong()
                                                        .size(10.5)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(pal.confirmed),
                                            )
                                            .clicked()
                                        {
                                            inline_confirm = true;
                                        }
                                        if ui
                                            .add_sized(
                                                Vec2::new(action_w, 19.0),
                                                Button::new(
                                                    RichText::new("삭제")
                                                        .strong()
                                                        .size(10.5)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(pal.danger),
                                            )
                                            .clicked()
                                        {
                                            inline_delete = true;
                                        }
                                        if selected_set.len() > 1 {
                                            ui.label(
                                                RichText::new(format!(
                                                    "({}건)",
                                                    selected_set.len()
                                                ))
                                                .size(10.5)
                                                .color(pal.selected),
                                            );
                                            if ui.small_button("해제").clicked() {
                                                inline_clear = true;
                                            }
                                        }
                                    });
                                }
                            }
                        });

                    if let Some(header_resp) = header_resp_opt {
                        let interact = header_resp.interact(Sense::click());
                        if interact.hovered() {
                            new_hover = Some(row.id);
                        }
                        if interact.clicked() {
                            clicked_row_id = Some(row.id);
                        }
                        if primary_selected_id == Some(row.id) && self.scroll_list_to_selected {
                            interact.scroll_to_me(Some(Align::Center));
                            self.scroll_list_to_selected = false;
                        }
                    }
                    ui.add_space(3.0);
                }
                if list_rows.is_empty() {
                    ui.label(
                        RichText::new("조건에 맞는 치수 항목이 없습니다.")
                            .size(12.0)
                            .color(pal.muted),
                    );
                }
            });

        self.hovered_list_item_id = new_hover;
        if new_hover != prev_hover {
            ui.ctx().request_repaint();
        }

        if let Some(new_gauge) = inline_picked_gauge {
            self.apply_gauge_to_selected(new_gauge);
        }
        if inline_confirm && let Some(session) = self.session.as_mut() {
            let ids = session.selected_ids_sorted();
            let pidx = session.current_page_idx;
            let mut changed = 0usize;
            for id in &ids {
                if session.set_item_status(pidx, *id, InspectionStatus::Confirmed) {
                    changed += 1;
                }
            }
            self.status_message = if ids.len() > 1 {
                format!("선택 {changed}건 확정 완료")
            } else {
                format!("항목 #{} 확정 완료", ids[0])
            };
        } else if inline_unconfirm && let Some(session) = self.session.as_mut() {
            let ids = session.selected_ids_sorted();
            let pidx = session.current_page_idx;
            let mut reverted = 0usize;
            for id in &ids {
                if session.unconfirm_item(pidx, *id) {
                    reverted += 1;
                }
            }
            self.status_message = if ids.len() > 1 {
                format!("선택 {reverted}건 확정을 되돌렸습니다.")
            } else {
                format!("항목 #{} 확정을 되돌렸습니다.", ids[0])
            };
        }
        if inline_delete {
            self.request_delete_selected();
        } else if inline_clear && let Some(session) = self.session.as_mut() {
            session.clear_selection();
            self.draft_key = None;
            self.loupe_cache = None;
        }

        if let Some(clicked_id) = clicked_row_id
            && let Some(session) = self.session.as_mut()
        {
            if ctrl_click {
                session.toggle_item_selection(clicked_id);
            } else {
                session.select_single_item(Some(clicked_id));
            }
            self.draft_key = None;
            self.focus_selected_item();
        }

        self.sync_drafts();
        ui.add_space(6.0);

        // 4. Selected Item Editor + Embedded Magnifier Loupe
        self.render_selected_item_editor(ui, page_idx, pal);
    }

    fn render_selected_item_editor(&mut self, ui: &mut Ui, page_idx: usize, pal: Palette) {
        let Some((selected_ids, item, available_gauges)) = self.session.as_ref().map(|s| {
            (
                s.selected_ids_sorted(),
                s.selected_item().cloned(),
                s.available_gauges.clone(),
            )
        }) else {
            return;
        };

        if selected_ids.len() > 1 {
            let mut request_confirm = false;
            let mut request_unconfirm = false;
            let mut request_del = false;
            let mut request_clear = false;
            let mut batch_gauge: Option<Option<String>> = None;
            let common_gauge_label = self.selected_common_gauge_label();
            let all_confirmed = self
                .session
                .as_ref()
                .and_then(|s| s.document.pages.get(page_idx))
                .is_some_and(|page| {
                    selected_ids.iter().all(|id| {
                        page.items
                            .iter()
                            .find(|it| it.id == *id)
                            .is_some_and(|it| it.status == InspectionStatus::Confirmed)
                    })
                });
            let preview_labels: Vec<String> = self
                .session
                .as_ref()
                .and_then(|s| s.document.pages.get(page_idx))
                .map(|page| {
                    selected_ids
                        .iter()
                        .take(8)
                        .filter_map(|id| page.items.iter().find(|it| it.id == *id))
                        .map(|it| {
                            format!("#{} {}", it.id, it.raw_text.as_deref().unwrap_or("(없음)"))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Frame::NONE
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.5, pal.selected))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("다중 선택됨 ({}건)", selected_ids.len()))
                                .strong()
                                .size(13.5)
                                .color(pal.selected),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("선택 해제 (Esc)").clicked() {
                                request_clear = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for label in &preview_labels {
                            Frame::NONE
                                .fill(pal.surface_subtle)
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(label).size(11.5));
                                });
                        }
                        if selected_ids.len() > 8 {
                            ui.label(
                                RichText::new(format!("외 {}건", selected_ids.len() - 8))
                                    .size(11.5)
                                    .color(pal.muted),
                            );
                        }
                    });
                    ui.add_space(6.0);
                    if all_confirmed {
                        if ui
                            .add_sized(
                                Vec2::new(112.0, 21.0),
                                Button::new(
                                    RichText::new(format!("↩ 되돌리기 ({}건)", selected_ids.len()))
                                        .strong()
                                        .size(11.0)
                                        .color(pal.review),
                                )
                                .fill(pal.review_bg)
                                .stroke(Stroke::new(1.0, pal.review)),
                            )
                            .on_hover_text("선택된 마킹들의 확정을 되돌려 다시 편집합니다")
                            .clicked()
                        {
                            request_unconfirm = true;
                        }
                    } else {
                        ui.label(
                            RichText::new("계측기 일괄 선택")
                                .size(12.0)
                                .color(pal.muted),
                        );
                        ui.add_space(3.0);
                        if let Some(picked) = self.render_uniform_gauge_buttons(
                            ui,
                            &available_gauges,
                            &common_gauge_label,
                            19.0,
                            pal,
                        ) {
                            batch_gauge = Some(picked);
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_sized(
                                    Vec2::new(88.0, 21.0),
                                    Button::new(
                                        RichText::new(format!("확정 ({}건)", selected_ids.len()))
                                            .strong()
                                            .size(11.0)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(pal.confirmed),
                                )
                                .clicked()
                            {
                                request_confirm = true;
                            }
                            if ui
                                .add_sized(
                                    Vec2::new(88.0, 21.0),
                                    Button::new(
                                        RichText::new(format!("삭제 ({}건)", selected_ids.len()))
                                            .strong()
                                            .size(11.0)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(pal.danger),
                                )
                                .clicked()
                            {
                                request_del = true;
                            }
                        });
                    }
                });
            if let Some(new_gauge) = batch_gauge {
                self.apply_gauge_to_selected(new_gauge);
            }
            if request_confirm && let Some(session) = self.session.as_mut() {
                let mut changed = 0usize;
                for id in &selected_ids {
                    if session.set_item_status(page_idx, *id, InspectionStatus::Confirmed) {
                        changed += 1;
                    }
                }
                self.status_message = format!("선택 {changed}건 확정 완료");
            } else if request_unconfirm && let Some(session) = self.session.as_mut() {
                let mut reverted = 0usize;
                for id in &selected_ids {
                    if session.unconfirm_item(page_idx, *id) {
                        reverted += 1;
                    }
                }
                self.status_message = format!("선택 {reverted}건 확정을 되돌렸습니다.");
            } else if request_del {
                self.request_delete_selected();
            } else if request_clear && let Some(session) = self.session.as_mut() {
                session.clear_selection();
                self.draft_key = None;
                self.loupe_cache = None;
            }
            return;
        }

        let Some(item) = item else {
            Frame::NONE
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "좌측 목록이나 우측 도면에서 마킹 클릭 (Ctrl+드래그 다중 선택)으로 편집·삭제할 수 있습니다.",
                        )
                        .size(12.0)
                        .color(pal.muted),
                    );
                });
            return;
        };

        let item_id = item.id;
        let bbox = finite_bbox(&item.polygon);
        if self.show_loupe_preview
            && let Some(bbox_coords) = bbox
        {
            let key = (page_idx, item_id);
            if self
                .loupe_cache
                .as_ref()
                .is_none_or(|(cached_key, _, _)| *cached_key != key)
                && let Some(raw_img) = self
                    .session
                    .as_ref()
                    .and_then(|s| s.current_raw_page())
                    .map(|p| Arc::clone(&p.raw_image))
            {
                let crop = build_loupe_crop(&raw_img, bbox_coords, 360, 86);
                let handle = ui.ctx().load_texture(
                    format!("fastocr-loupe-{page_idx}-{item_id}"),
                    crop.image,
                    TextureOptions::LINEAR,
                );
                self.loupe_cache = Some((key, handle, crop.meta));
            }
        } else {
            self.loupe_cache = None;
        }

        let is_confirmed = item.status == InspectionStatus::Confirmed;
        let mut focus_requested = false;
        let mut reset_requested = false;
        let mut unconfirm_requested = false;
        let mut delete_requested = false;
        let mut clicked_gauge: Option<Option<String>> = None;
        let mut apply_custom_gauge = false;
        let mut next_status: Option<InspectionStatus> = None;
        let mut note_changed = false;

        ScrollArea::vertical()
            .id_salt("selected_editor_scroll")
            .show(ui, |ui| {
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("항목 #{item_id} · {}쪽", item.page))
                                    .strong()
                                    .size(13.5),
                            );
                            Frame::NONE
                                .fill(pal.status_bg(item.status))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(status_korean(item.status))
                                            .strong()
                                            .size(11.0)
                                            .color(pal.status_fg(item.status)),
                                    );
                                });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if !is_confirmed {
                                    if ui
                                        .add(Button::new(
                                            RichText::new("삭제").size(11.5).color(pal.danger),
                                        ))
                                        .on_hover_text("선택된 마킹 삭제 (Del / Backspace)")
                                        .clicked()
                                    {
                                        delete_requested = true;
                                    }
                                    if ui.small_button("자동 복원").clicked() {
                                        reset_requested = true;
                                    }
                                }
                                if ui
                                    .small_button("도면 중심 (F)")
                                    .on_hover_text("우측 도면에서 이 치수를 중앙 확대")
                                    .clicked()
                                {
                                    focus_requested = true;
                                }
                            });
                        });

                        // Embedded Magnifier Loupe right inside the left sidebar
                        if self.show_loupe_preview
                            && let Some((_, tex, meta)) = self.loupe_cache.as_ref()
                        {
                            ui.add_space(4.0);
                            let box_w = ui.available_width().max(180.0);
                            let box_h = ((box_w * (meta.out_h as f32 / meta.out_w.max(1) as f32))
                                .clamp(56.0, 86.0))
                            .min(86.0);
                            let (crop_rect, _) =
                                ui.allocate_exact_size(Vec2::new(box_w, box_h), Sense::hover());
                            ui.painter().rect_filled(
                                crop_rect,
                                CornerRadius::same(4),
                                pal.canvas_bg,
                            );
                            ui.painter().image(
                                tex.id(),
                                crop_rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                            if let Some((bmin_x, bmin_y, bmax_x, bmax_y)) = bbox {
                                let sx = box_w / meta.crop_w.max(1) as f32;
                                let sy = box_h / meta.crop_h.max(1) as f32;
                                let hi = Rect::from_min_max(
                                    Pos2::new(
                                        crop_rect.min.x + (bmin_x - meta.crop_x as f32) * sx,
                                        crop_rect.min.y + (bmin_y - meta.crop_y as f32) * sy,
                                    ),
                                    Pos2::new(
                                        crop_rect.min.x + (bmax_x - meta.crop_x as f32) * sx,
                                        crop_rect.min.y + (bmax_y - meta.crop_y as f32) * sy,
                                    ),
                                )
                                .intersect(crop_rect);
                                if hi.is_positive() {
                                    ui.painter().rect_stroke(
                                        hi.expand(2.0),
                                        CornerRadius::same(2),
                                        Stroke::new(2.0, pal.selected),
                                        StrokeKind::Outside,
                                    );
                                }
                            }
                            ui.painter().rect_stroke(
                                crop_rect,
                                CornerRadius::same(4),
                                Stroke::new(1.0, pal.border),
                                StrokeKind::Outside,
                            );
                        }

                        ui.add_space(4.0);
                        Grid::new("item_props_grid")
                            .num_columns(4)
                            .spacing([8.0, 3.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("원문").size(11.5).color(pal.muted));
                                ui.label(
                                    RichText::new(item.raw_text.as_deref().unwrap_or("(없음)"))
                                        .strong()
                                        .size(12.5),
                                );
                                ui.label(RichText::new("유형").size(11.5).color(pal.muted));
                                ui.label(RichText::new(kind_korean(item.kind)).size(11.5));
                                ui.end_row();

                                ui.label(RichText::new("공칭값").size(11.5).color(pal.muted));
                                ui.label(
                                    RichText::new(
                                        item.nominal
                                            .map(|n| format!("{n}"))
                                            .unwrap_or_else(|| "-".to_owned()),
                                    )
                                    .size(11.5),
                                );
                                ui.label(RichText::new("공차").size(11.5).color(pal.muted));
                                let tol_str = if let Some(tol) = item.tolerance {
                                    format_tolerance(tol)
                                } else if let Some(hw) = item.applied_tolerance_plus_minus {
                                    format!("±{hw} (일반)")
                                } else {
                                    "-".to_owned()
                                };
                                ui.label(RichText::new(tol_str).size(11.5));
                                ui.end_row();

                                ui.label(RichText::new("신뢰도").size(11.5).color(pal.muted));
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {}",
                                        format_conf(item.detection_confidence),
                                        format_conf(item.recognition_confidence)
                                    ))
                                    .size(11.5),
                                );
                                ui.label(RichText::new("자동추천").size(11.5).color(pal.muted));
                                ui.label(
                                    RichText::new(item.auto_gauge.as_deref().unwrap_or("없음"))
                                        .size(11.5),
                                );
                                ui.end_row();
                            });

                        if !item.review_reasons.is_empty() {
                            ui.add_space(5.0);
                            Frame::NONE
                                .fill(pal.review_bg)
                                .stroke(Stroke::new(1.0, pal.review))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for reason in &item.review_reasons {
                                        ui.label(
                                            RichText::new(format!(
                                                "• {}",
                                                format_reason_korean(reason)
                                            ))
                                            .size(11.5)
                                            .color(pal.review),
                                        );
                                    }
                                });
                        }

                        ui.add_space(5.0);
                        if is_confirmed {
                            if ui
                                .add_sized(
                                    Vec2::new(84.0, 21.0),
                                    Button::new(
                                        RichText::new("↩ 되돌리기")
                                            .strong()
                                            .size(11.0)
                                            .color(pal.review),
                                    )
                                    .fill(pal.review_bg)
                                    .stroke(Stroke::new(1.0, pal.review)),
                                )
                                .on_hover_text("확정 상태를 되돌려 다시 편집합니다")
                                .clicked()
                            {
                                unconfirm_requested = true;
                            }
                        } else {
                            ui.label(RichText::new("계측기 선택").size(12.0).color(pal.muted));
                            ui.add_space(3.0);
                            let current_label = item.gauge.as_deref().unwrap_or("미할당");
                            if let Some(picked) = self.render_uniform_gauge_buttons(
                                ui,
                                &available_gauges,
                                current_label,
                                19.0,
                                pal,
                            ) {
                                clicked_gauge = Some(picked);
                            }
                            ui.add_space(3.0);

                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [ui.available_width() - 56.0, 22.0],
                                    TextEdit::singleline(&mut self.custom_gauge_draft)
                                        .hint_text("직접 계측기명 입력..."),
                                );
                                if ui.button("적용").clicked() {
                                    apply_custom_gauge = true;
                                }
                            });

                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                let confirm_btn = Button::new(
                                    RichText::new("확정 (Enter)")
                                        .strong()
                                        .size(11.0)
                                        .color(pal.confirmed),
                                )
                                .fill(pal.confirmed_bg);
                                if ui.add_sized(Vec2::new(82.0, 20.0), confirm_btn).clicked() {
                                    next_status = Some(InspectionStatus::Confirmed);
                                }

                                let rev_active = item.status == InspectionStatus::NeedsReview;
                                let rev_btn = Button::new(
                                    RichText::new("검토필요").strong().size(11.0).color(
                                        if rev_active {
                                            Color32::WHITE
                                        } else {
                                            pal.review
                                        },
                                    ),
                                )
                                .fill(if rev_active {
                                    pal.review
                                } else {
                                    pal.review_bg
                                });
                                if ui.add_sized(Vec2::new(66.0, 20.0), rev_btn).clicked() {
                                    next_status = Some(InspectionStatus::NeedsReview);
                                }

                                let auto_active = item.status == InspectionStatus::Auto;
                                let auto_btn = Button::new(
                                    RichText::new("Auto").strong().size(11.0).color(
                                        if auto_active {
                                            Color32::WHITE
                                        } else {
                                            pal.auto
                                        },
                                    ),
                                )
                                .fill(if auto_active { pal.auto } else { pal.auto_bg });
                                if ui.add_sized(Vec2::new(52.0, 20.0), auto_btn).clicked() {
                                    next_status = Some(InspectionStatus::Auto);
                                }
                            });
                        }

                        ui.add_space(4.0);
                        let note_resp = ui.add(
                            TextEdit::singleline(&mut self.note_draft)
                                .hint_text("검사자 메모 입력...")
                                .desired_width(f32::INFINITY),
                        );
                        if note_resp.changed() {
                            note_changed = true;
                        }
                    });
            });

        if let Some(session) = self.session.as_mut() {
            if unconfirm_requested {
                session.unconfirm_item(page_idx, item_id);
                self.status_message = format!("항목 #{item_id} 확정을 되돌렸습니다.");
            }
            if reset_requested {
                session.reset_item_to_auto(page_idx, item_id);
                self.draft_key = None;
            }
            if let Some(new_gauge) = clicked_gauge {
                session.set_item_gauge(page_idx, item_id, new_gauge.clone());
                self.custom_gauge_draft = new_gauge.unwrap_or_default();
            }
            if apply_custom_gauge {
                session.set_item_gauge(page_idx, item_id, Some(self.custom_gauge_draft.clone()));
            }
            if let Some(st) = next_status {
                session.set_item_status(page_idx, item_id, st);
            }
            if note_changed {
                session.set_item_note(page_idx, item_id, Some(self.note_draft.clone()));
            }
        }
        if focus_requested {
            self.focus_selected_item();
        }
        if delete_requested {
            self.request_delete_selected();
        }
    }

    /// Render a compact grid of equal-sized, gauge-colored selection buttons (half previous size).
    fn render_uniform_gauge_buttons(
        &self,
        ui: &mut Ui,
        gauges: &[String],
        active_gauge_label: &str,
        button_height: f32,
        pal: Palette,
    ) -> Option<Option<String>> {
        let mut clicked: Option<Option<String>> = None;
        let gap = 3.0_f32;
        let avail = ui.available_width().max(180.0);
        let cols = if avail >= 310.0 { 6usize } else { 4usize };
        let btn_w = ((avail - gap * ((cols - 1) as f32)) / cols as f32)
            .floor()
            .max(48.0);
        let btn_size = Vec2::new(btn_w, button_height);

        let mut entries: Vec<Option<&str>> = gauges.iter().map(|g| Some(g.as_str())).collect();
        entries.push(None);

        for chunk in entries.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.spacing_mut().button_padding = Vec2::new(2.0, 1.0);
                for &entry in chunk {
                    let g_color = pal.gauge_color(entry);
                    let active = match entry {
                        Some(g) => active_gauge_label == g,
                        None => active_gauge_label == "미할당",
                    };
                    let label = match entry {
                        Some(g) => self.format_gauge_compact(g),
                        None => "미할당".to_owned(),
                    };
                    let tip = match entry {
                        Some(g) => self.format_gauge_with_shortcut(g),
                        None => "계측기 미할당".to_owned(),
                    };
                    let text_color = if active { Color32::WHITE } else { g_color };
                    let fill = if active {
                        g_color
                    } else {
                        pal.gauge_soft_bg(entry)
                    };
                    let stroke = if active {
                        Stroke::new(1.5, pal.selected)
                    } else {
                        Stroke::new(1.0, g_color)
                    };
                    let btn =
                        Button::new(RichText::new(label).strong().size(10.0).color(text_color))
                            .fill(fill)
                            .stroke(stroke);
                    if ui.add_sized(btn_size, btn).on_hover_text(tip).clicked() {
                        clicked = Some(entry.map(str::to_owned));
                    }
                }
            });
            ui.add_space(2.0);
        }

        clicked
    }

    fn render_sidebar_pages_tab(&mut self, ui: &mut Ui, pal: Palette) {
        self.hovered_list_item_id = None;
        let Some(page_len) = self.session.as_ref().map(|s| s.document.pages.len()) else {
            Frame::NONE
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("열려 있는 도면이 없습니다. 먼저 도면을 열어주세요.")
                            .size(12.5)
                            .color(pal.muted),
                    );
                });
            return;
        };

        if let Some(session) = self.session.as_ref() {
            if self.thumb_textures.len() != session.raw_pages.len() {
                self.thumb_textures = vec![None; session.raw_pages.len()];
            }
            for (idx, raw_page) in session.raw_pages.iter().enumerate() {
                if self.thumb_textures[idx].is_none() {
                    let color_img = make_thumbnail(&raw_page.raw_image, 260);
                    let handle = ui.ctx().load_texture(
                        format!("fastocr-thumb-{}-{}", raw_page.page, idx),
                        color_img,
                        TextureOptions::LINEAR,
                    );
                    self.thumb_textures[idx] = Some(handle);
                }
            }
        }

        let mut next_page: Option<usize> = None;
        let (active_idx, is_marked) = self
            .session
            .as_ref()
            .map_or((0, false), |s| (s.current_page_idx, s.is_marked));
        let scanning_page = self.pending_marking.as_ref().and_then(|j| j.scanning_page);

        ScrollArea::vertical()
            .id_salt("sidebar_pages_scroll")
            .show(ui, |ui| {
                for idx in 0..page_len {
                    let counts = self
                        .session
                        .as_ref()
                        .map(|s| s.page_counts(idx))
                        .unwrap_or_default();
                    let active = idx == active_idx;
                    let stroke = if active {
                        Stroke::new(2.0, pal.accent)
                    } else {
                        Stroke::new(1.0, pal.border)
                    };
                    let card_bg = if active { pal.accent_bg } else { pal.card_bg };

                    let resp = Frame::NONE
                        .fill(card_bg)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("{}쪽", idx + 1)).strong().size(13.5),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if scanning_page == Some(idx) {
                                        ui.label(
                                            RichText::new("스캔 중...")
                                                .size(11.5)
                                                .strong()
                                                .color(pal.accent),
                                        );
                                    } else if !is_marked && counts.total == 0 {
                                        ui.label(
                                            RichText::new("마킹 대기").size(11.5).color(pal.review),
                                        );
                                    } else if counts.needs_review > 0 {
                                        ui.label(
                                            RichText::new(format!(
                                                "검토 필요 {} / 전체 {}",
                                                counts.needs_review, counts.total
                                            ))
                                            .size(11.5)
                                            .strong()
                                            .color(pal.review),
                                        );
                                    } else if counts.total > 0 && counts.confirmed == counts.total {
                                        ui.label(
                                            RichText::new(format!("확정 완료 ({})", counts.total))
                                                .size(11.5)
                                                .strong()
                                                .color(pal.confirmed),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(format!("전체 {}건", counts.total))
                                                .size(11.5)
                                                .color(pal.muted),
                                        );
                                    }
                                });
                            });
                            if let Some(Some(tex)) = self.thumb_textures.get(idx) {
                                ui.add_space(4.0);
                                let tsize = tex.resolution_vec2();
                                let w = ui.available_width().min(300.0);
                                let h = (w * (tsize.y / tsize.x.max(1.0))).clamp(60.0, 170.0);
                                ui.add(egui::Image::new((tex.id(), Vec2::new(w, h))));
                            }
                        })
                        .response;

                    if resp.interact(Sense::click()).clicked() {
                        next_page = Some(idx);
                    }
                    ui.add_space(6.0);
                }
            });

        if let Some(target) = next_page {
            self.switch_page(target);
        }
    }

    fn render_sidebar_settings_tab(&mut self, ui: &mut Ui, pal: Palette) {
        self.hovered_list_item_id = None;
        let missing_assets = self.cached_missing_assets.clone();
        let rules_preview = self.cached_rules_preview.clone();
        let active_log_file = logger::active_log_file();

        let mut pick_rules = false;
        let mut reapply_rules = false;
        let mut pick_assets = false;
        let mut refresh_cache = false;
        let mut open_log_dir = false;
        let mut refresh_logs = false;
        let mut open_help = false;

        ScrollArea::vertical()
            .id_salt("sidebar_settings_scroll")
            .show(ui, |ui| {
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("계측기 규칙 (YAML)").strong().size(13.5));
                        ui.add_space(3.0);
                        match &rules_preview {
                            Ok(gauges) => {
                                ui.label(
                                    RichText::new(format!(
                                        "{} ({}종: {})",
                                        file_label(&self.rules_path),
                                        gauges.len(),
                                        gauges.join(", ")
                                    ))
                                    .size(12.0)
                                    .color(pal.confirmed),
                                );
                            }
                            Err(_) => {
                                ui.label(
                                    RichText::new("규칙 YAML 파일을 불러올 수 없습니다.")
                                        .size(12.0)
                                        .color(pal.danger),
                                );
                            }
                        }
                        ui.label(
                            RichText::new(self.rules_path.display().to_string())
                                .size(11.0)
                                .color(pal.muted),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("규칙 YAML 변경").clicked() {
                                pick_rules = true;
                            }
                            if ui.button("규칙 다시 적용").clicked() {
                                reapply_rules = true;
                            }
                        });
                    });

                ui.add_space(8.0);

                let shortcut_gauges = self.configured_gauge_list();
                let mut record_target: Option<String> = None;
                let mut clear_target: Option<String> = None;
                let mut reset_shortcuts = false;
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("계측기 단축키 설정").strong().size(13.5));
                        ui.label(
                            RichText::new(
                                "마킹 선택 후 지정 키를 누르면 해당 계측기로 즉시 변경됩니다.",
                            )
                            .size(11.5)
                            .color(pal.muted),
                        );
                        ui.add_space(6.0);
                        Grid::new("gauge_shortcut_grid")
                            .num_columns(3)
                            .spacing([8.0, 5.0])
                            .show(ui, |ui| {
                                for g in &shortcut_gauges {
                                    ui.label(RichText::new(g).strong().size(12.5));
                                    let recording = self.recording_shortcut_gauge.as_deref()
                                        == Some(g.as_str());
                                    let bound = self.gauge_shortcuts.get(g).copied();
                                    let btn_label = if recording {
                                        "키 입력... (Esc 취소)".to_owned()
                                    } else if let Some(ch) = bound {
                                        format!("[ {ch} ]")
                                    } else {
                                        "미지정".to_owned()
                                    };
                                    let btn = Button::new(
                                        RichText::new(btn_label).monospace().size(12.0).color(
                                            if recording { pal.accent_text } else { pal.text },
                                        ),
                                    )
                                    .fill(if recording {
                                        pal.accent
                                    } else {
                                        pal.surface_subtle
                                    })
                                    .min_size(Vec2::new(120.0, 22.0));
                                    if ui.add(btn).clicked() {
                                        record_target = Some(g.clone());
                                    }
                                    if ui
                                        .add_enabled(bound.is_some(), Button::new("해제"))
                                        .clicked()
                                    {
                                        clear_target = Some(g.clone());
                                    }
                                    ui.end_row();
                                }
                            });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("기본값 복원").clicked() {
                                reset_shortcuts = true;
                            }
                            ui.label(
                                RichText::new("설정 저장: gauge_shortcuts.json")
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                        });
                    });
                if let Some(g) = record_target {
                    self.recording_shortcut_gauge = Some(g.clone());
                    self.status_message =
                        format!("{g}에 할당할 영문/숫자 키를 누르세요 (Esc 취소, Del 해제).");
                } else if let Some(g) = clear_target {
                    assign_gauge_shortcut(&mut self.gauge_shortcuts, &g, None);
                    self.recording_shortcut_gauge = None;
                    let path = shortcuts_config_path(&self.rules_path);
                    if let Err(err) =
                        save_gauge_shortcuts(&path, &self.gauge_shortcuts, &shortcut_gauges)
                    {
                        self.set_error(err);
                    } else {
                        self.status_message = format!("{g} 단축키를 해제했습니다.");
                    }
                } else if reset_shortcuts {
                    self.gauge_shortcuts = default_gauge_shortcuts();
                    self.recording_shortcut_gauge = None;
                    let path = shortcuts_config_path(&self.rules_path);
                    if let Err(err) =
                        save_gauge_shortcuts(&path, &self.gauge_shortcuts, &shortcut_gauges)
                    {
                        self.set_error(err);
                    } else {
                        self.status_message = "계측기 단축키를 기본값으로 복원했습니다.".to_owned();
                    }
                }

                ui.add_space(8.0);

                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("오프라인 OCR 모델 폴더").strong().size(13.5));
                        ui.add_space(3.0);
                        if missing_assets.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "준비 완료 ({}/{} 필수 자산)",
                                    REQUIRED_ASSET_FILES.len(),
                                    REQUIRED_ASSET_FILES.len()
                                ))
                                .size(12.0)
                                .color(pal.confirmed),
                            );
                        } else {
                            ui.label(
                                RichText::new(format!(
                                    "누락 {}개: {}",
                                    missing_assets.len(),
                                    missing_assets.join(", ")
                                ))
                                .size(12.0)
                                .color(pal.review),
                            );
                        }
                        ui.label(
                            RichText::new(self.assets_dir.display().to_string())
                                .size(11.0)
                                .color(pal.muted),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("모델 폴더 변경").clicked() {
                                pick_assets = true;
                            }
                            if ui.button("상태 새로고침").clicked() {
                                refresh_cache = true;
                            }
                        });
                    });

                ui.add_space(8.0);

                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("도면 표시 · 마킹 옵션").strong().size(13.5));
                        ui.add_space(4.0);
                        ui.checkbox(
                            &mut self.filter_non_dimensions,
                            "치수 관련 텍스트만 인식 (일반 글자 제외)",
                        );
                        ui.checkbox(
                            &mut self.enable_marking_animation,
                            "실시간 스캔 · 팝인 마킹 애니메이션",
                        );
                        ui.checkbox(&mut self.show_overlay, "도면 위 계측기 마킹·배지 표시 (O)");
                        ui.checkbox(&mut self.spotlight_selected, "선택 영역 집중 강조 (H)");
                        ui.checkbox(&mut self.show_text_with_gauge, "배지에 원문 함께 표시 (T)");
                        ui.checkbox(
                            &mut self.show_loupe_preview,
                            "좌측 편집기에 확대 미리보기 표시",
                        );
                        ui.checkbox(
                            &mut self.allow_overwrite,
                            "내보내기 시 기존 파일 덮어쓰기 허용",
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("마우스 휠 줌 감도 (1~25% / 칸)")
                                .size(12.0)
                                .color(pal.muted),
                        );
                        ui.add(
                            Slider::new(&mut self.wheel_zoom_step_pct, 1.0..=25.0)
                                .step_by(1.0)
                                .suffix("%"),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for preset in WHEEL_ZOOM_PRESETS {
                                let active = (self.wheel_zoom_step_pct - preset).abs() < 0.05;
                                let btn = Button::new(
                                    RichText::new(format!("{preset:.0}%"))
                                        .size(11.5)
                                        .color(if active { pal.accent_text } else { pal.text }),
                                )
                                .fill(if active {
                                    pal.accent
                                } else {
                                    pal.surface_subtle
                                });
                                if ui.add(btn).clicked() {
                                    self.wheel_zoom_step_pct = preset;
                                }
                            }
                        });
                        self.wheel_zoom_step_pct = self.wheel_zoom_step_pct.clamp(1.0, 25.0);
                    });

                ui.add_space(8.0);

                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("진단 로그 (logs/)").strong().size(13.5));
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(format!("폴더: {}", self.log_dir.display()))
                                .size(11.0)
                                .color(pal.muted),
                        );
                        if let Some(file_path) = active_log_file.as_deref() {
                            ui.label(
                                RichText::new(format!("현재 파일: {}", file_label(file_path)))
                                    .size(11.0)
                                    .color(pal.confirmed),
                            );
                        }
                        ui.add_space(5.0);
                        ui.horizontal(|ui| {
                            if ui.button("로그 폴더 열기").clicked() {
                                open_log_dir = true;
                            }
                            let toggle_label = if self.show_log_viewer {
                                "최근 로그 숨기기"
                            } else {
                                "최근 로그 보기"
                            };
                            if ui.button(toggle_label).clicked() {
                                self.show_log_viewer = !self.show_log_viewer;
                                if self.show_log_viewer {
                                    refresh_logs = true;
                                }
                            }
                            if self.show_log_viewer && ui.small_button("새로고침").clicked() {
                                refresh_logs = true;
                            }
                        });
                        if self.show_log_viewer {
                            ui.add_space(5.0);
                            Frame::NONE
                                .fill(pal.canvas_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ScrollArea::vertical()
                                        .id_salt("recent_log_lines_scroll")
                                        .max_height(150.0)
                                        .show(ui, |ui| {
                                            if self.recent_log_lines.is_empty() {
                                                ui.label(
                                                    RichText::new("기록된 로그가 아직 없습니다.")
                                                        .size(11.0)
                                                        .color(pal.muted),
                                                );
                                            } else {
                                                for line in &self.recent_log_lines {
                                                    ui.label(
                                                        RichText::new(line)
                                                            .monospace()
                                                            .size(10.5)
                                                            .color(pal.text),
                                                    );
                                                }
                                            }
                                        });
                                });
                        }
                    });

                ui.add_space(8.0);

                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("한글 폰트 · 폐쇄망 보안").strong().size(13.5));
                        ui.add_space(3.0);
                        if self.render_font.is_some() {
                            ui.label(
                                RichText::new("맑은 고딕(malgun.ttf) 런타임 로드 완료")
                                    .size(12.0)
                                    .color(pal.confirmed),
                            );
                        } else {
                            ui.label(
                                RichText::new("시스템 한글 폰트 확인 필요")
                                    .size(12.0)
                                    .color(pal.review),
                            );
                        }
                        ui.label(
                            RichText::new("외부 네트워크 통신 없음 · 로컬 CPU/ONNX 전용")
                                .size(11.5)
                                .color(pal.muted),
                        );
                        ui.add_space(6.0);
                        if ui.button("단축키 및 제품 정보").clicked() {
                            open_help = true;
                        }
                    });
            });

        if pick_rules {
            self.pick_and_load_rules();
        } else if reapply_rules {
            let current = self.rules_path.clone();
            self.reload_rules_from_path(current);
        } else if pick_assets {
            self.pick_assets_dir();
        } else if refresh_cache {
            self.refresh_settings_cache();
            self.status_message = "규칙·모델·로그 상태를 새로고침했습니다.".to_owned();
        } else if open_log_dir {
            if let Err(err) = open_directory_in_explorer(&self.log_dir) {
                self.set_error(err);
            }
        } else if refresh_logs {
            self.recent_log_lines = logger::read_recent_lines(40);
        } else if open_help {
            self.show_help_modal = true;
        }
    }

    fn render_right_canvas(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        self.hover_canvas_coords = None;

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.canvas_bg))
            .show(ui, |ui| {
                let avail_rect = ui.available_rect_before_wrap();
                self.canvas_avail_size = avail_rect.size();

                let (response, painter) =
                    ui.allocate_painter(avail_rect.size(), Sense::click_and_drag());
                painter.rect_filled(avail_rect, 0.0, pal.canvas_bg);

                if self.session.is_none() {
                    let center = avail_rect.center();
                    let title = if let Some(load) = self.pending_load.as_ref() {
                        format!("도면 불러오는 중: {}", load.target_name)
                    } else {
                        "우측 도면 작업 캔버스".to_owned()
                    };
                    let subtitle = "좌측 '도면 열기' 또는 이 영역으로 TIFF · PDF · PNG · EXR · results.json 파일을 끌어다 놓으세요";
                    let title_g = painter.layout_no_wrap(
                        title,
                        FontId::proportional(20.0),
                        pal.text,
                    );
                    let sub_g = painter.layout(
                        subtitle.to_owned(),
                        FontId::proportional(13.0),
                        pal.muted,
                        (avail_rect.width() - 80.0).max(200.0),
                    );
                    let title_h = title_g.size().y;
                    let box_rect = Rect::from_center_size(
                        center,
                        Vec2::new(
                            (avail_rect.width() - 80.0).clamp(300.0, 560.0),
                            title_h + sub_g.size().y + 52.0,
                        ),
                    );
                    painter.rect_filled(box_rect, CornerRadius::same(12), pal.card_bg);
                    painter.rect_stroke(
                        box_rect,
                        CornerRadius::same(12),
                        Stroke::new(1.5, pal.border),
                        StrokeKind::Outside,
                    );
                    painter.galley(
                        Pos2::new(center.x - title_g.size().x * 0.5, box_rect.min.y + 18.0),
                        title_g,
                        pal.text,
                    );
                    painter.galley(
                        Pos2::new(center.x - sub_g.size().x * 0.5, box_rect.min.y + 26.0 + title_h),
                        sub_g,
                        pal.muted,
                    );
                    return;
                }

                let gpu_max_side = ui
                    .ctx()
                    .input(|i| i.max_texture_side)
                    .clamp(1024, MAX_DISPLAY_TEXTURE_SIDE as usize)
                    as u32;
                let page_idx = self.session.as_ref().map_or(0, |s| s.current_page_idx);
                let img_dims = {
                    let Some(session) = self.session.as_ref() else {
                        return;
                    };
                    let Some(raw_page) = session.raw_pages.get(page_idx) else {
                        return;
                    };
                    if self
                        .main_texture
                        .as_ref()
                        .is_none_or(|(idx, _)| *idx != page_idx)
                    {
                        let (orig_w, orig_h) = raw_page.raw_image.dimensions();
                        if (orig_w > gpu_max_side || orig_h > gpu_max_side)
                            && self.scaled_texture_logged_page != Some((page_idx, gpu_max_side))
                        {
                            logger::log_info(&format!(
                                "표시용 텍스처 축소 업로드: page={} ({orig_w}x{orig_h} -> max_side={gpu_max_side})",
                                raw_page.page
                            ));
                            self.scaled_texture_logged_page = Some((page_idx, gpu_max_side));
                        }
                        let color_img =
                            make_display_texture_image(&raw_page.raw_image, gpu_max_side);
                        let handle = ui.ctx().load_texture(
                            format!("fastocr-page-{}", raw_page.page),
                            color_img,
                            TextureOptions::LINEAR,
                        );
                        self.main_texture = Some((page_idx, handle));
                    }
                    (
                        raw_page.raw_image.width().max(1) as f32,
                        raw_page.raw_image.height().max(1) as f32,
                    )
                };

                if self.fit_next_frame && avail_rect.width() > 20.0 && avail_rect.height() > 20.0 {
                    let scale_x = (avail_rect.width() - 28.0) / img_dims.0;
                    let scale_y = (avail_rect.height() - 28.0) / img_dims.1;
                    self.zoom = scale_x.min(scale_y).clamp(0.1, 4.0);
                    self.pan = Vec2::ZERO;
                    self.fit_next_frame = false;
                }

                let ctrl_down = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
                let shift_down = ui.input(|i| i.modifiers.shift);
                let alt_down = ui.input(|i| i.modifiers.alt);
                let marquee_starting = ctrl_down
                    && !alt_down
                    && !self.is_busy()
                    && response.drag_started_by(egui::PointerButton::Primary);
                let add_marking_starting = alt_down
                    && !ctrl_down
                    && !self.is_busy()
                    && self.session.is_some()
                    && response.drag_started_by(egui::PointerButton::Primary);

                if response.double_clicked() && !ctrl_down && !alt_down {
                    self.fit_next_frame = true;
                    self.canvas_badge_menu = None;
                } else if !marquee_starting
                    && !add_marking_starting
                    && self.marquee_drag.is_none()
                    && self.add_marking_drag.is_none()
                    && response.dragged()
                {
                    self.pan += response.drag_delta();
                    self.canvas_badge_menu = None;
                }

                let wheel_steps = if response.hovered() {
                    let mut accum = self.wheel_point_accum_y;
                    let steps = ui.input(|i| wheel_zoom_steps(&i.events, &mut accum));
                    self.wheel_point_accum_y = accum;
                    steps
                } else {
                    self.wheel_point_accum_y = 0.0;
                    0
                };
                if wheel_steps != 0 {
                    self.canvas_badge_menu = None;
                    let old_zoom = self.zoom;
                    self.zoom = step_zoom_pct(
                        self.zoom,
                        wheel_steps,
                        f64::from(self.wheel_zoom_step_pct.clamp(1.0, 25.0)),
                    );
                    if let Some(pointer) = response.hover_pos() {
                        let center = avail_rect.center() + self.pan;
                        let rel = (pointer - center) / old_zoom;
                        self.pan -= rel * (self.zoom - old_zoom);
                    }
                }

                let draw_size = Vec2::new(img_dims.0 * self.zoom, img_dims.1 * self.zoom);
                let img_rect = Rect::from_center_size(avail_rect.center() + self.pan, draw_size);

                painter.rect_stroke(
                    img_rect.expand(1.0),
                    CornerRadius::ZERO,
                    Stroke::new(1.0, pal.border),
                    StrokeKind::Outside,
                );

                if let Some((_, texture)) = self.main_texture.as_ref() {
                    painter.image(
                        texture.id(),
                        img_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                if let Some(pos) = response.hover_pos() {
                    let ix = ((pos.x - img_rect.min.x) / self.zoom).round() as i32;
                    let iy = ((pos.y - img_rect.min.y) / self.zoom).round() as i32;
                    self.hover_canvas_coords = Some((ix, iy));
                }

                let now = ui.ctx().input(|i| i.time);
                let to_screen = |x: f32, y: f32| {
                    Pos2::new(
                        img_rect.min.x + x * self.zoom,
                        img_rect.min.y + y * self.zoom,
                    )
                };

                struct PreparedOverlay {
                    item: AnnotationItem,
                    dimmed: bool,
                    reveal: f32,
                    screen_box: Rect,
                    layout: PlacedBadge,
                    galley: Arc<egui::Galley>,
                    color: Color32,
                }

                let mut prepared: Vec<PreparedOverlay> = Vec::new();
                let mut hit_entries: Vec<(usize, Rect, Rect)> = Vec::new();

                if let Some(session) = self.session.as_ref()
                    && let Some(page) = session.document.pages.get(page_idx)
                {
                    let initial_selected_set: HashSet<usize> =
                        session.selected_ids_sorted().into_iter().collect();
                    let visible_ids: HashSet<usize> = session
                        .visible_items_filtered(page_idx, &self.search_query)
                        .into_iter()
                        .map(|it| it.id)
                        .collect();

                    let dim_obstacles: Vec<Option<Rect>> = page
                        .items
                        .iter()
                        .map(|it| {
                            live_reveal_progress(&self.item_arrivals, page_idx, it.id, now)?;
                            finite_bbox(&it.polygon).map(|(x0, y0, x1, y1)| {
                                Rect::from_min_max(to_screen(x0, y0), to_screen(x1, y1)).expand(4.0)
                            })
                        })
                        .collect();

                    let font_size = (13.0 * self.zoom.clamp(0.7, 1.3)).clamp(11.0, 17.5);
                    let layout_bounds = img_rect.expand(56.0);
                    let mut placed_badges: Vec<Rect> = Vec::with_capacity(page.items.len());
                    let mut placed_leaders: Vec<(Pos2, Pos2)> =
                        Vec::with_capacity(page.items.len() * 2);
                    let mut deferred_dimmed = Vec::new();

                    // Compute deterministic badge positions for all revealed visible items BEFORE pointer hit-testing.
                    for (idx, item) in page.items.iter().enumerate() {
                        let Some(reveal) =
                            live_reveal_progress(&self.item_arrivals, page_idx, item.id, now)
                        else {
                            continue;
                        };
                        let is_selected = initial_selected_set.contains(&item.id);
                        let is_dimmed = !visible_ids.contains(&item.id);
                        if !self.show_overlay && !is_selected {
                            continue;
                        }
                        if is_dimmed {
                            if is_selected {
                                deferred_dimmed.push((idx, item, reveal));
                            }
                            continue;
                        }
                        let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
                            continue;
                        };
                        let screen_box =
                            Rect::from_min_max(to_screen(min_x, min_y), to_screen(max_x, max_y));
                        let label = format_overlay_label(item, self.show_text_with_gauge);
                        let galley = painter.layout_no_wrap(
                            label,
                            FontId::proportional(font_size),
                            Color32::WHITE,
                        );
                        let badge_size = galley.size() + Vec2::new(10.0, 4.0);
                        let layout = compute_badge_layout(
                            screen_box,
                            badge_size,
                            layout_bounds,
                            idx,
                            &dim_obstacles,
                            &placed_badges,
                            &placed_leaders,
                        );
                        placed_badges.push(layout.badge_rect);
                        for seg in layout.leader_pts.windows(2) {
                            placed_leaders.push((seg[0], seg[1]));
                        }
                        hit_entries.push((item.id, screen_box, layout.badge_rect));
                        prepared.push(PreparedOverlay {
                            item: item.clone(),
                            dimmed: false,
                            reveal,
                            screen_box,
                            layout,
                            galley,
                            color: pal.gauge_color(item.gauge.as_deref()),
                        });
                    }
                    for (idx, item, reveal) in deferred_dimmed {
                        if let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) {
                            let screen_box =
                                Rect::from_min_max(to_screen(min_x, min_y), to_screen(max_x, max_y));
                            let label = format_overlay_label(item, self.show_text_with_gauge);
                            let galley = painter.layout_no_wrap(
                                label,
                                FontId::proportional(font_size),
                                Color32::WHITE,
                            );
                            let badge_size = galley.size() + Vec2::new(10.0, 4.0);
                            let layout = compute_badge_layout(
                                screen_box,
                                badge_size,
                                layout_bounds,
                                idx,
                                &dim_obstacles,
                                &placed_badges,
                                &placed_leaders,
                            );
                            placed_badges.push(layout.badge_rect);
                            for seg in layout.leader_pts.windows(2) {
                                placed_leaders.push((seg[0], seg[1]));
                            }
                            hit_entries.push((item.id, screen_box, layout.badge_rect));
                            prepared.push(PreparedOverlay {
                                item: item.clone(),
                                dimmed: true,
                                reveal,
                                screen_box,
                                layout,
                                galley,
                                color: pal.gauge_color(item.gauge.as_deref()),
                            });
                        }
                    }
                }

                // Handle Alt+Drag manual marking, Ctrl+Drag marquee, and click / right-click badge dropdown.
                if add_marking_starting {
                    self.canvas_badge_menu = None;
                    self.marquee_drag = None;
                    let origin = ui
                        .input(|i| i.pointer.press_origin())
                        .or_else(|| response.interact_pointer_pos())
                        .or_else(|| response.hover_pos())
                        .unwrap_or(avail_rect.center());
                    let cur = response
                        .interact_pointer_pos()
                        .or_else(|| response.hover_pos())
                        .unwrap_or(origin);
                    self.add_marking_drag = Some((origin, cur));
                } else if marquee_starting {
                    self.canvas_badge_menu = None;
                    self.add_marking_drag = None;
                    let origin = ui
                        .input(|i| i.pointer.press_origin())
                        .or_else(|| response.interact_pointer_pos())
                        .or_else(|| response.hover_pos())
                        .unwrap_or(avail_rect.center());
                    let cur = response
                        .interact_pointer_pos()
                        .or_else(|| response.hover_pos())
                        .unwrap_or(origin);
                    self.marquee_drag = Some((origin, cur, shift_down));
                }

                let mut just_added_item_id: Option<usize> = None;
                if let Some((start, prev_cur)) = self.add_marking_drag {
                    let cur = response
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|i| i.pointer.latest_pos()))
                        .unwrap_or(prev_cur);
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.add_marking_drag = None;
                        self.status_message = "수동 마킹 추가를 취소했습니다.".to_owned();
                    } else if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                        self.add_marking_drag = None;
                        let srect = Rect::from_two_pos(start, cur);
                        let raw_w = img_dims.0.round().max(0.0) as u32;
                        let raw_h = img_dims.1.round().max(0.0) as u32;
                        if let Some(img_bbox) =
                            screen_rect_to_image_bbox(srect, img_rect, self.zoom, raw_w, raw_h)
                        {
                            let rules = RuleEngine::from_yaml_file(&self.rules_path).ok();
                            let engine_ref: Option<&dyn OcrEngine> = self
                                .cached_engine
                                .as_ref()
                                .filter(|(dir, _)| dir == &self.assets_dir)
                                .map(|(_, engine)| engine.as_ref() as &dyn OcrEngine);
                            let gen_override = self.general_tolerance_override;
                            if let Some(session) = self.session.as_mut()
                                && let Some(outcome) = session.add_manual_item_from_bbox(
                                    page_idx,
                                    img_bbox,
                                    rules.as_ref(),
                                    engine_ref,
                                    gen_override,
                                )
                            {
                                self.show_overlay = true;
                                if self.pending_marking.is_none() {
                                    self.scan_hud = None;
                                }
                                self.draft_key = None;
                                self.loupe_cache = None;
                                self.scroll_list_to_selected = true;
                                self.sidebar_tab = SidebarTab::Review;
                                self.canvas_badge_menu = Some((page_idx, outcome.item_id));
                                just_added_item_id = Some(outcome.item_id);
                                ui.ctx().request_repaint();
                                if let Some(err) = &outcome.ocr_error {
                                    logger::log_warn(&format!(
                                        "수동 마킹 단건 OCR 경고: page={} id={} | {err}",
                                        page_idx + 1,
                                        outcome.item_id
                                    ));
                                }
                                logger::log_info(&format!(
                                    "Alt+드래그 수동 마킹 추가: page={} id={} bbox=({:.0},{:.0},{:.0},{:.0}) text={:?} gauge={:?}",
                                    page_idx + 1,
                                    outcome.item_id,
                                    img_bbox.0,
                                    img_bbox.1,
                                    img_bbox.2,
                                    img_bbox.3,
                                    outcome.recognized_text,
                                    outcome.assigned_gauge
                                ));
                                self.status_message = match (
                                    outcome.recognized_text.as_deref(),
                                    outcome.assigned_gauge.as_deref(),
                                ) {
                                    (Some(text), Some(gauge)) => format!(
                                        "Alt+드래그 마킹 #{} 추가: '{text}' → {gauge} (자동 판독)",
                                        outcome.item_id
                                    ),
                                    (Some(text), None) => format!(
                                        "Alt+드래그 마킹 #{} 추가: '{text}' → 미할당 (계측기를 선택하세요)",
                                        outcome.item_id
                                    ),
                                    (None, _) if engine_ref.is_some() => format!(
                                        "Alt+드래그 마킹 #{} 추가 (텍스트 미인식 · 계측기를 선택하세요)",
                                        outcome.item_id
                                    ),
                                    (None, _) => format!(
                                        "Alt+드래그 마킹 #{} 추가 (계측기를 선택하거나 단축키를 누르세요)",
                                        outcome.item_id
                                    ),
                                };
                            }
                        } else {
                            self.status_message =
                                "도면 영역 안에서 충분히 드래그해 마킹을 추가하세요.".to_owned();
                        }
                    } else {
                        self.add_marking_drag = Some((start, cur));
                    }
                } else if let Some((start, prev_cur, additive)) = self.marquee_drag {
                    let cur = response
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|i| i.pointer.latest_pos()))
                        .unwrap_or(prev_cur);
                    let released =
                        response.drag_stopped() || !ui.input(|i| i.pointer.primary_down());
                    if released {
                        self.marquee_drag = None;
                        let mrect = Rect::from_two_pos(start, cur);
                        if mrect.width() >= 4.0 || mrect.height() >= 4.0 {
                            let hits = markings_in_marquee(mrect, &hit_entries);
                            let count = hits.len();
                            if let Some(session) = self.session.as_mut() {
                                session.set_selected_items(hits, additive);
                            }
                            self.draft_key = None;
                            self.scroll_list_to_selected = true;
                            self.sidebar_tab = SidebarTab::Review;
                            self.status_message = if count > 0 {
                                format!("영역 드래그로 마킹 {count}건 선택")
                            } else {
                                "선택 영역 안에 마킹이 없습니다.".to_owned()
                            };
                        } else {
                            let hit_id = hit_test_screen_markings(cur, &hit_entries).or_else(|| {
                                let ix = (cur.x - img_rect.min.x) / self.zoom;
                                let iy = (cur.y - img_rect.min.y) / self.zoom;
                                self.session.as_ref()?.hit_test_item(page_idx, ix, iy)
                            });
                            if let Some(hit_id) = hit_id
                                && let Some(session) = self.session.as_mut()
                            {
                                session.toggle_item_selection(hit_id);
                                self.draft_key = None;
                                self.scroll_list_to_selected = true;
                                self.sidebar_tab = SidebarTab::Review;
                            }
                        }
                    } else {
                        self.marquee_drag = Some((start, cur, additive));
                    }
                } else if response.clicked()
                    && !self.is_busy()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let hit_id = hit_test_screen_markings(pos, &hit_entries).or_else(|| {
                        let ix = (pos.x - img_rect.min.x) / self.zoom;
                        let iy = (pos.y - img_rect.min.y) / self.zoom;
                        self.session.as_ref()?.hit_test_item(page_idx, ix, iy)
                    });
                    if let Some(hit_id) = hit_id {
                        if ctrl_down {
                            self.canvas_badge_menu = None;
                            if let Some(session) = self.session.as_mut() {
                                session.toggle_item_selection(hit_id);
                            }
                        } else if self.canvas_badge_menu == Some((page_idx, hit_id)) {
                            self.canvas_badge_menu = None;
                        } else {
                            if let Some(session) = self.session.as_mut()
                                && !session.is_item_selected(hit_id)
                            {
                                session.select_single_item(Some(hit_id));
                            }
                            self.canvas_badge_menu = Some((page_idx, hit_id));
                        }
                        self.draft_key = None;
                        self.scroll_list_to_selected = true;
                        self.sidebar_tab = SidebarTab::Review;
                    } else if !ctrl_down {
                        self.canvas_badge_menu = None;
                        if let Some(session) = self.session.as_mut()
                            && session.selected_count() > 0
                        {
                            session.clear_selection();
                            self.draft_key = None;
                            self.loupe_cache = None;
                        }
                    }
                } else if response.secondary_clicked()
                    && !self.is_busy()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let hit_id = hit_test_screen_markings(pos, &hit_entries).or_else(|| {
                        let ix = (pos.x - img_rect.min.x) / self.zoom;
                        let iy = (pos.y - img_rect.min.y) / self.zoom;
                        self.session.as_ref()?.hit_test_item(page_idx, ix, iy)
                    });
                    if let Some(hit_id) = hit_id {
                        if let Some(session) = self.session.as_mut()
                            && !session.is_item_selected(hit_id)
                        {
                            session.select_single_item(Some(hit_id));
                        }
                        self.canvas_badge_menu = Some((page_idx, hit_id));
                        self.draft_key = None;
                        self.scroll_list_to_selected = true;
                        self.sidebar_tab = SidebarTab::Review;
                    } else {
                        self.canvas_badge_menu = None;
                    }
                }

                let hovered_canvas_item_id =
                    if self.marquee_drag.is_some() || self.add_marking_drag.is_some() {
                        None
                    } else {
                    response.hover_pos().and_then(|pos| {
                        hit_test_screen_markings(pos, &hit_entries).or_else(|| {
                            let ix = (pos.x - img_rect.min.x) / self.zoom;
                            let iy = (pos.y - img_rect.min.y) / self.zoom;
                            self.session.as_ref()?.hit_test_item(page_idx, ix, iy)
                        })
                    })
                };
                let effective_hovered_id = hovered_canvas_item_id.or(self.hovered_list_item_id);
                let mut hovered_tooltip: Option<(String, String, Option<f32>)> = None;

                let marquee_preview_rect = self
                    .marquee_drag
                    .map(|(start, cur, _)| Rect::from_two_pos(start, cur));
                let marquee_preview_hits: Vec<usize> = marquee_preview_rect
                    .map(|r| markings_in_marquee(r, &hit_entries))
                    .unwrap_or_default();
                let marquee_preview_set: HashSet<usize> =
                    marquee_preview_hits.iter().copied().collect();

                if let Some(session) = self.session.as_ref()
                    && let Some(page) = session.document.pages.get(page_idx)
                {
                    let selected_ids_now: HashSet<usize> = session
                        .selected_ids_sorted()
                        .into_iter()
                        .chain(marquee_preview_set.iter().copied())
                        .collect();
                    let visible_ids: HashSet<usize> = session
                        .visible_items_filtered(page_idx, &self.search_query)
                        .into_iter()
                        .map(|it| it.id)
                        .collect();

                    if self.spotlight_selected
                        && self.show_overlay
                        && self.marquee_drag.is_none()
                        && self.add_marking_drag.is_none()
                        && selected_ids_now.len() == 1
                        && let Some(sel_item) = session.selected_item()
                        && live_reveal_progress(&self.item_arrivals, page_idx, sel_item.id, now)
                            .is_some()
                        && let Some((bx0, by0, bx1, by1)) = finite_bbox(&sel_item.polygon)
                    {
                        let focus_screen =
                            Rect::from_min_max(to_screen(bx0, by0), to_screen(bx1, by1));
                        paint_spotlight_dim(&painter, img_rect, focus_screen, pal.dim_overlay);
                    }

                    if let Some(hid) = hovered_canvas_item_id
                        && let Some(hitem) = page.items.iter().find(|it| it.id == hid)
                    {
                        let conf = match (hitem.detection_confidence, hitem.recognition_confidence)
                        {
                            (Some(d), Some(r)) if d.is_finite() && r.is_finite() => Some(d.min(r)),
                            _ => None,
                        };
                        hovered_tooltip = Some((
                            hitem
                                .raw_text
                                .clone()
                                .unwrap_or_else(|| "(빈 값)".to_owned()),
                            hitem.gauge.clone().unwrap_or_else(|| "미할당".to_owned()),
                            conf,
                        ));
                    }

                    // Layer 1: Polygons (dimmed items + normal non-selected/non-hovered items).
                    for pass_dimmed in [true, false] {
                        for item in &page.items {
                            let Some(reveal) =
                                live_reveal_progress(&self.item_arrivals, page_idx, item.id, now)
                            else {
                                continue;
                            };
                            let is_selected = selected_ids_now.contains(&item.id);
                            let is_hovered = effective_hovered_id == Some(item.id);
                            let is_dimmed = !visible_ids.contains(&item.id);
                            if !is_selected && !is_hovered && is_dimmed == pass_dimmed && self.show_overlay {
                                paint_item_polygon(
                                    &painter,
                                    item,
                                    false,
                                    false,
                                    is_dimmed,
                                    reveal,
                                    pal,
                                    &to_screen,
                                );
                            }
                        }
                    }

                    // Layer 2: Normal CAD leader lines underneath ALL badges.
                    for entry in prepared.iter().filter(|e| {
                        !selected_ids_now.contains(&e.item.id)
                            && effective_hovered_id != Some(e.item.id)
                    }) {
                        paint_item_leader(
                            &painter,
                            &entry.layout.leader_pts,
                            entry.color,
                            false,
                            false,
                            entry.reveal,
                        );
                    }
                    // Layer 3: Normal pill badges cleanly above all leaders.
                    for entry in prepared.iter().filter(|e| {
                        !selected_ids_now.contains(&e.item.id)
                            && effective_hovered_id != Some(e.item.id)
                    }) {
                        paint_item_badge(
                            &painter,
                            entry.layout.badge_rect,
                            Arc::clone(&entry.galley),
                            entry.color,
                            false,
                            entry.reveal,
                            pal,
                        );
                    }
                    // Layer 4: Hovered, then Selected items (polygon + leader + badge) crisp on top.
                    for pass_selected in [false, true] {
                        for entry in prepared.iter().filter(|e| {
                            let is_sel = selected_ids_now.contains(&e.item.id);
                            let is_hov = effective_hovered_id == Some(e.item.id);
                            if pass_selected {
                                is_sel
                            } else {
                                is_hov && !is_sel
                            }
                        }) {
                            let is_sel = selected_ids_now.contains(&entry.item.id);
                            let is_hov = effective_hovered_id == Some(entry.item.id);
                            let _ = entry.screen_box;
                            let _ = entry.dimmed;
                            paint_item_polygon(
                                &painter,
                                &entry.item,
                                is_sel,
                                is_hov,
                                false,
                                entry.reveal,
                                pal,
                                &to_screen,
                            );
                            paint_item_leader(
                                &painter,
                                &entry.layout.leader_pts,
                                entry.color,
                                is_sel,
                                is_hov,
                                entry.reveal,
                            );
                            paint_item_badge(
                                &painter,
                                entry.layout.badge_rect,
                                Arc::clone(&entry.galley),
                                entry.color,
                                is_sel,
                                entry.reveal,
                                pal,
                            );
                        }
                    }

                    if let Some(mrect) = marquee_preview_rect {
                        paint_marquee_box(&painter, mrect, marquee_preview_hits.len(), pal);
                    }
                    if let Some((start, cur)) = self.add_marking_drag {
                        let srect = Rect::from_two_pos(start, cur);
                        let img_box = screen_rect_to_image_bbox(
                            srect,
                            img_rect,
                            self.zoom,
                            img_dims.0.round().max(0.0) as u32,
                            img_dims.1.round().max(0.0) as u32,
                        );
                        paint_add_marking_box(&painter, srect, img_box, pal);
                    }
                }

                let cyber_hud_active = if self.enable_marking_animation
                    && let Some((hud_page, hud)) = self.scan_hud.as_mut()
                    && *hud_page == page_idx
                {
                    let to_screen = |x: f32, y: f32| {
                        Pos2::new(
                            img_rect.min.x + x * self.zoom,
                            img_rect.min.y + y * self.zoom,
                        )
                    };
                    paint_cyber_scan_overlay(
                        &painter,
                        img_rect,
                        avail_rect,
                        img_dims.1,
                        hud,
                        now,
                        &to_screen,
                    );
                    true
                } else {
                    false
                };

                // Top-left live pill when cyber HUD animation is disabled (or scanning page differs).
                if !cyber_hud_active
                    && let Some(job) = self.pending_marking.as_ref()
                {
                    let g = painter.layout_no_wrap(
                        format!("● {}", job.stage_text),
                        FontId::proportional(12.5),
                        Color32::WHITE,
                    );
                    let pill_rect = Rect::from_min_size(
                        Pos2::new(avail_rect.min.x + 12.0, avail_rect.min.y + 12.0),
                        g.size() + Vec2::new(16.0, 10.0),
                    );
                    painter.rect_filled(
                        pill_rect,
                        CornerRadius::same(14),
                        Color32::from_rgba_unmultiplied(15, 23, 42, 215),
                    );
                    painter.rect_stroke(
                        pill_rect,
                        CornerRadius::same(14),
                        Stroke::new(1.0, pal.accent),
                        StrokeKind::Outside,
                    );
                    painter.galley(pill_rect.min + Vec2::new(8.0, 5.0), g, Color32::WHITE);
                }

                // Non-intrusive bottom-right zoom & pixel coordinate HUD
                let hud_text = match self.hover_canvas_coords {
                    Some((cx, cy)) => format!("{:.0}% · {cx}, {cy} px", self.zoom * 100.0),
                    None => format!("{:.0}%", self.zoom * 100.0),
                };
                let hud_galley = painter.layout_no_wrap(
                    hud_text,
                    FontId::monospace(11.5),
                    Color32::from_rgba_unmultiplied(240, 244, 248, 240),
                );
                let hud_size = hud_galley.size() + Vec2::new(14.0, 6.0);
                let hud_rect = Rect::from_min_size(
                    Pos2::new(
                        (avail_rect.max.x - hud_size.x - 10.0).max(avail_rect.min.x + 4.0),
                        (avail_rect.max.y - hud_size.y - 10.0).max(avail_rect.min.y + 4.0),
                    ),
                    hud_size,
                );
                painter.rect_filled(
                    hud_rect,
                    CornerRadius::same(6),
                    Color32::from_rgba_unmultiplied(15, 23, 42, 185),
                );
                painter.galley(hud_rect.min + Vec2::new(7.0, 3.0), hud_galley, Color32::WHITE);

                if let (Some(pos), Some((raw, gauge, conf))) =
                    (response.hover_pos(), hovered_tooltip)
                {
                    let tip_text = match conf {
                        Some(c) => format!("{raw}  |  {gauge}  ({:.0}%)", c * 100.0),
                        None => format!("{raw}  |  {gauge}"),
                    };
                    let tip_galley = painter.layout_no_wrap(
                        tip_text,
                        FontId::proportional(12.5),
                        Color32::WHITE,
                    );
                    let tip_rect = Rect::from_min_size(
                        Pos2::new(pos.x + 14.0, (pos.y - 28.0).max(avail_rect.min.y + 4.0)),
                        tip_galley.size() + Vec2::new(14.0, 8.0),
                    );
                    painter.rect_filled(
                        tip_rect,
                        CornerRadius::same(5),
                        Color32::from_rgba_unmultiplied(15, 23, 42, 232),
                    );
                    painter.galley(
                        tip_rect.min + Vec2::new(7.0, 4.0),
                        tip_galley,
                        Color32::WHITE,
                    );
                }

                // Direct dropdown menu anchored at the clicked canvas marking badge.
                if let Some((menu_page, anchor_id)) = self.canvas_badge_menu {
                    let selected_count = self.session.as_ref().map_or(0, |s| s.selected_count());
                    let anchor_badge = hit_entries
                        .iter()
                        .find(|(id, _, _)| *id == anchor_id)
                        .map(|(_, _, badge_rect)| *badge_rect);

                    if menu_page != page_idx
                        || self.is_busy()
                        || self.scan_hud.is_some()
                        || selected_count == 0
                        || (anchor_badge.is_none() && just_added_item_id != Some(anchor_id))
                    {
                        self.canvas_badge_menu = None;
                    } else if let Some(badge_rect) = anchor_badge {
                        let gauges = self.configured_gauge_list();
                        let common_gauge = self.selected_common_gauge_label();
                        let header_text = if selected_count > 1 {
                            format!("선택 {selected_count}건")
                        } else {
                            let raw = self
                                .session
                                .as_ref()
                                .and_then(|s| s.document.pages.get(page_idx))
                                .and_then(|p| p.items.iter().find(|it| it.id == anchor_id))
                                .and_then(|it| it.raw_text.as_deref())
                                .unwrap_or("(없음)");
                            format!("#{anchor_id} · {raw}")
                        };
                        let est_rows = (gauges.len() + 3) as f32;
                        let menu_pos = compute_badge_dropdown_pos(
                            badge_rect,
                            Vec2::new(178.0, 44.0 + est_rows * 24.0),
                            avail_rect,
                        );

                        let mut close_menu = false;
                        let mut picked_gauge: Option<Option<String>> = None;
                        let mut do_confirm = false;
                        let mut do_delete = false;
                        let mut do_clear = false;

                        Area::new(Id::unique("canvas_badge_menu"))
                            .order(Order::Foreground)
                            .fixed_pos(menu_pos)
                            .show(ui.ctx(), |ui| {
                                Frame::NONE
                                    .fill(pal.card_bg)
                                    .stroke(Stroke::new(1.5, pal.selected))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.set_width(164.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(header_text)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(pal.selected),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.small_button("×").clicked() {
                                                        close_menu = true;
                                                    }
                                                },
                                            );
                                        });
                                        ui.separator();
                                        for g in &gauges {
                                            let active = common_gauge == *g;
                                            let g_color = pal.gauge_color(Some(g.as_str()));
                                            let label = self.format_gauge_with_shortcut(g);
                                            let btn = Button::new(
                                                RichText::new(label).strong().size(12.0).color(
                                                    if active {
                                                        Color32::WHITE
                                                    } else {
                                                        g_color
                                                    },
                                                ),
                                            )
                                            .fill(if active {
                                                g_color
                                            } else {
                                                pal.gauge_soft_bg(Some(g.as_str()))
                                            })
                                            .stroke(Stroke::new(1.0, g_color))
                                            .min_size(Vec2::new(160.0, 22.0));
                                            if ui.add(btn).clicked() {
                                                picked_gauge = Some(Some(g.clone()));
                                            }
                                        }
                                        let unassigned = common_gauge == "미할당";
                                        let none_color = pal.gauge_color(None);
                                        let none_btn = Button::new(
                                            RichText::new("(미할당)").strong().size(11.5).color(
                                                if unassigned {
                                                    Color32::WHITE
                                                } else {
                                                    none_color
                                                },
                                            ),
                                        )
                                        .fill(if unassigned {
                                            none_color
                                        } else {
                                            pal.gauge_soft_bg(None)
                                        })
                                        .stroke(Stroke::new(1.0, none_color))
                                        .min_size(Vec2::new(160.0, 21.0));
                                        if ui.add(none_btn).clicked() {
                                            picked_gauge = Some(None);
                                        }
                                        ui.separator();
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new("확정")
                                                            .strong()
                                                            .size(11.5)
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(pal.confirmed),
                                                )
                                                .clicked()
                                            {
                                                do_confirm = true;
                                            }
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new("삭제 (Del)")
                                                            .strong()
                                                            .size(11.5)
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(pal.danger),
                                                )
                                                .clicked()
                                            {
                                                do_delete = true;
                                            }
                                            if selected_count > 1 && ui.small_button("해제").clicked()
                                            {
                                                do_clear = true;
                                            }
                                        });
                                    });
                            });

                        if let Some(new_gauge) = picked_gauge {
                            self.apply_gauge_to_selected(new_gauge);
                            self.canvas_badge_menu = None;
                        } else if do_confirm {
                            if let Some(session) = self.session.as_mut() {
                                let ids = session.selected_ids_sorted();
                                let mut changed = 0usize;
                                for id in &ids {
                                    if session.set_item_status(
                                        page_idx,
                                        *id,
                                        InspectionStatus::Confirmed,
                                    ) {
                                        changed += 1;
                                    }
                                }
                                self.status_message = if ids.len() > 1 {
                                    format!("선택 {changed}건 확정 완료")
                                } else {
                                    format!("항목 #{anchor_id} 확정 완료")
                                };
                            }
                            self.canvas_badge_menu = None;
                        } else if do_delete {
                            self.canvas_badge_menu = None;
                            self.request_delete_selected();
                        } else if do_clear {
                            if let Some(session) = self.session.as_mut() {
                                session.clear_selection();
                            }
                            self.draft_key = None;
                            self.loupe_cache = None;
                            self.canvas_badge_menu = None;
                        } else if close_menu {
                            self.canvas_badge_menu = None;
                        }
                    }
                }
            });
    }

    fn render_overlays_and_modals(&mut self, ctx: &egui::Context) {
        let pal = self.palette();

        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            Area::new(Id::unique("drop_overlay"))
                .order(Order::Foreground)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    Frame::NONE
                        .fill(pal.card_bg)
                        .stroke(Stroke::new(2.0, pal.accent))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(24))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(
                                    "파일을 놓아 열기 (TIFF/PDF/이미지/EXR, results.json, rules.yaml)",
                                )
                                .strong()
                                .size(17.0)
                                .color(pal.accent),
                            );
                        });
                });
        }

        if self.show_help_modal {
            let mut open = self.show_help_modal;
            egui::Window::new("단축키 및 제품 정보")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("Fast-OCR v{VERSION} · Windows Portable")).strong(),
                    );
                    ui.label(
                        RichText::new("좌측 메뉴 · 우측 도면 작업 캔버스 (폐쇄망 오프라인 전용)")
                            .size(12.5)
                            .color(pal.muted),
                    );
                    ui.separator();
                    Grid::new("shortcut_grid")
                        .num_columns(2)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            for (key, desc) in [
                                ("Ctrl + O", "도면(TIFF/PDF/이미지/EXR) 열기"),
                                ("Ctrl + S", "PNG / CSV / JSON 내보내기"),
                                ("N 또는 Space", "다음 검토 필요(NeedsReview) 항목 이동"),
                                ("Enter", "선택 항목 확정(Confirmed)"),
                                ("↑ / ↓", "좌측 목록에서 이전/다음 치수 선택"),
                                ("← / →", "이전/다음 도면 페이지 이동"),
                                ("F", "선택 치수로 우측 도면 중심 확대"),
                                ("H", "선택 치수 집중 강조(주변 어둡게) 전환"),
                                ("T", "도면 배지에 인식 원문 함께 표시 전환"),
                                ("O", "도면 위 마킹/배지 표시 전환"),
                                ("클릭 / Ctrl+클릭", "우측 도면 마킹 선택 / 다중 토글"),
                                ("Ctrl + 드래그", "우측 도면 영역 다중 선택 (+Shift 추가)"),
                                (
                                    "Alt + 드래그",
                                    "우측 도면 영역 지정해 수동 마킹 추가 (단건 OCR)",
                                ),
                                (
                                    "Delete / Backspace",
                                    "선택된 마킹 삭제 (확인 팝업 · Enter 삭제)",
                                ),
                                (
                                    "마우스 휠 / 드래그 / 더블클릭",
                                    "줌(휠 감도 1~25% 조절) / 팬 / 화면 맞춤(0)",
                                ),
                            ] {
                                ui.label(RichText::new(key).strong().monospace().color(pal.accent));
                                ui.label(desc);
                                ui.end_row();
                            }
                            let gauge_hint: Vec<String> = self
                                .configured_gauge_list()
                                .into_iter()
                                .filter_map(|g| {
                                    self.gauge_shortcuts.get(&g).map(|ch| format!("{ch}={g}"))
                                })
                                .collect();
                            if !gauge_hint.is_empty() {
                                ui.label(
                                    RichText::new("계측기 단축키")
                                        .strong()
                                        .monospace()
                                        .color(pal.accent),
                                );
                                ui.label(gauge_hint.join(" · "));
                                ui.end_row();
                            }
                        });
                    ui.separator();
                    ui.label(
                        RichText::new(ADVISORY_NOTICE)
                            .strong()
                            .size(12.0)
                            .color(pal.review),
                    );
                });
            self.show_help_modal = open;
        }

        if let Some(prompt) = self.confirm_delete_modal.clone() {
            let count = prompt.item_ids.len();
            let mut action = if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                Some(true)
            } else {
                None
            };
            egui::Window::new("마킹 삭제 확인")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("선택한 마킹 {count}건을 삭제하시겠습니까?"))
                            .strong()
                            .size(13.5),
                    );
                    ui.add_space(6.0);
                    Frame::NONE
                        .fill(pal.surface_subtle)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(280.0);
                            for line in &prompt.preview_lines {
                                ui.label(RichText::new(line).monospace().size(11.5));
                            }
                        });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("삭제된 마킹은 내보내기(PNG·CSV·JSON)에서도 제외됩니다.")
                            .size(12.0)
                            .color(pal.muted),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                Button::new(
                                    RichText::new(format!("삭제 ({count}건 · Enter)"))
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.danger),
                            )
                            .clicked()
                        {
                            action = Some(true);
                        }
                        if ui.button("취소 (Esc)").clicked() {
                            action = Some(false);
                        }
                    });
                });
            match action {
                Some(true) => {
                    if let Some(session) = self.session.as_mut() {
                        let removed = session.delete_items(prompt.page_idx, &prompt.item_ids);
                        for id in &prompt.item_ids {
                            self.item_arrivals.remove(&(prompt.page_idx, *id));
                        }
                        self.loupe_cache = None;
                        self.draft_key = None;
                        logger::log_info(&format!(
                            "마킹 삭제 완료: page={} | removed={} | ids={:?}",
                            prompt.page_idx + 1,
                            removed,
                            prompt.item_ids
                        ));
                        self.status_message = format!("선택된 마킹 {removed}건을 삭제했습니다.");
                    }
                    self.confirm_delete_modal = None;
                }
                Some(false) => {
                    self.confirm_delete_modal = None;
                }
                None => {}
            }
        }

        if self.confirm_close_modal {
            let mut action = None;
            egui::Window::new("저장되지 않은 검토 내역")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        "수정 또는 확정한 항목이 아직 PNG/CSV/JSON으로 내보내지지 않았습니다.",
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("내보내기 후 종료").strong().color(pal.accent))
                            .clicked()
                        {
                            action = Some(1);
                        }
                        if ui
                            .button(RichText::new("저장 안 하고 종료").color(pal.danger))
                            .clicked()
                        {
                            action = Some(2);
                        }
                        if ui.button("취소").clicked() {
                            action = Some(0);
                        }
                    });
                });
            match action {
                Some(1) => {
                    self.confirm_close_modal = false;
                    self.pending_export_and_close = true;
                }
                Some(2) => {
                    self.confirm_close_modal = false;
                    self.allow_close_unsaved = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Some(0) => {
                    self.confirm_close_modal = false;
                }
                _ => {}
            }
        }

        if self.pending_export_and_close {
            self.pending_export_and_close = false;
            if self.pick_and_export() {
                self.allow_close_unsaved = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }

        if let Some(prompt) = self.pdf_password_modal.take() {
            let mut action = None;
            let mut still_open = true;
            egui::Window::new("암호화된 PDF 열기")
                .open(&mut still_open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!("대상 파일: {}", file_label(&prompt.path)));
                    if prompt.wrong_password {
                        ui.colored_label(pal.danger, "암호가 올바르지 않습니다. 다시 입력하세요.");
                    } else {
                        ui.label("이 PDF는 암호로 보호되어 있습니다. 암호를 입력하세요.");
                    }
                    ui.add_space(6.0);
                    let resp = ui.add_sized(
                        [280.0, 26.0],
                        TextEdit::singleline(&mut self.pdf_password_draft)
                            .password(true)
                            .hint_text("PDF 암호 입력"),
                    );
                    if ui.ctx().memory(|m| m.focused().is_none()) {
                        resp.request_focus();
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        action = Some(true);
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("열기").strong().color(pal.accent))
                            .clicked()
                        {
                            action = Some(true);
                        }
                        if ui.button("취소").clicked() {
                            action = Some(false);
                        }
                    });
                });

            if !still_open {
                action = Some(false);
            }

            match action {
                Some(true) => {
                    let pw = std::mem::take(&mut self.pdf_password_draft);
                    if pw.is_empty() {
                        self.pdf_password_modal = Some(PdfPasswordPrompt {
                            path: prompt.path,
                            wrong_password: true,
                        });
                    } else {
                        self.start_open_drawing_with_password(ctx, prompt.path, Some(pw));
                    }
                }
                Some(false) => {
                    self.pdf_password_draft.clear();
                    self.status_message = "PDF 암호 입력이 취소되었습니다.".to_owned();
                }
                None => {
                    self.pdf_password_modal = Some(prompt);
                }
            }
        }
    }
}

impl eframe::App for FastOcrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_background_jobs(ui.ctx());
        self.handle_shortcuts_and_drops(ui.ctx());
        self.render_left_sidebar(ui);
        self.render_right_canvas(ui);
        self.render_overlays_and_modals(ui.ctx());
    }
}

fn render_kpi_filter_tile(
    ui: &mut Ui,
    label: &str,
    value: usize,
    color: Color32,
    active: bool,
    pal: Palette,
    on_click: impl FnOnce(),
) {
    let fill = if active { pal.accent_bg } else { pal.panel_bg };
    let stroke = if active {
        Stroke::new(1.8, pal.accent)
    } else {
        Stroke::new(1.0, pal.border)
    };
    let resp = Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(4, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(format!("{value}"))
                        .strong()
                        .size(16.0)
                        .color(color),
                );
                ui.label(RichText::new(label).size(11.0).color(if active {
                    pal.accent
                } else {
                    pal.muted
                }));
            });
        })
        .response;
    if resp.interact(Sense::click()).clicked() {
        on_click();
    }
}

fn load_runtime_fonts(
    ctx: &egui::Context,
    custom_font: Option<&Path>,
) -> (Option<FontFace>, Option<String>) {
    let bytes_result = match custom_font {
        Some(path) => read_font_bytes(path),
        None => read_system_malgun_bytes(),
    };
    match bytes_result {
        Ok(bytes) => {
            let mut defs = FontDefinitions::default();
            defs.font_data.insert(
                "fastocr-korean".to_owned(),
                Arc::new(FontData::from_owned(bytes.clone())),
            );
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "fastocr-korean".to_owned());
            defs.families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("fastocr-korean".to_owned());
            ctx.set_fonts(defs);

            match FontFace::from_bytes(bytes) {
                Ok(face) => (Some(face), None),
                Err(err) => (None, Some(format!("폰트 파싱 실패: {err}"))),
            }
        }
        Err(err) => (None, Some(format!("한글 폰트 로드 실패: {err}"))),
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn status_korean(status: InspectionStatus) -> &'static str {
    match status {
        InspectionStatus::Auto => "Auto",
        InspectionStatus::NeedsReview => "검토필요",
        InspectionStatus::Confirmed => "확정",
    }
}

fn kind_korean(kind: Kind) -> &'static str {
    match kind {
        Kind::Length => "길이(Length)",
        Kind::Diameter => "지름(Diameter)",
        Kind::Radius => "반지름(Radius)",
        Kind::Chamfer => "모따기(Chamfer)",
        Kind::Angle => "각도(Angle)",
        Kind::Thread => "나사(Thread)",
        Kind::GdtFrame => "기하공차(GdtFrame)",
        Kind::GeneralTolerance => "일반공차(GeneralTolerance)",
        Kind::Unknown => "미분류(Unknown)",
    }
}

fn format_tolerance(tol: Tolerance) -> String {
    if (tol.lower + tol.upper).abs() <= 1e-9 {
        format!("±{}", tol.upper)
    } else {
        format!("{:+.4}/{:+.4}", tol.upper, tol.lower)
    }
}

fn format_conf(score: Option<f32>) -> String {
    match score {
        Some(v) if v.is_finite() => format!("{v:.3}"),
        _ => "없음".to_owned(),
    }
}

fn live_reveal_progress(
    arrivals: &HashMap<(usize, usize), f64>,
    page_idx: usize,
    item_id: usize,
    now: f64,
) -> Option<f32> {
    match arrivals.get(&(page_idx, item_id)) {
        Some(&start) => {
            let age = now - start;
            if age < 0.0 {
                None
            } else {
                Some((age / 0.34).clamp(0.0, 1.0) as f32)
            }
        }
        None => Some(1.0),
    }
}

fn drain_marking_rx(rx: &Receiver<MarkingEvent>) -> (Vec<MarkingEvent>, bool) {
    let mut events = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(ev) => {
                let is_terminal = matches!(ev, MarkingEvent::Finished(_) | MarkingEvent::Failed(_));
                events.push(ev);
                if is_terminal {
                    return (events, false);
                }
            }
            Err(TryRecvError::Empty) => return (events, false),
            Err(TryRecvError::Disconnected) => return (events, true),
        }
    }
}

fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("로그 폴더 생성 실패 ({}): {err}", dir.display()))?;
    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(dir)
            .spawn()
            .map_err(|err| format!("탐색기 열기 실패: {err}"))?;
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
    }
    Ok(())
}

fn spawn_worker(name: &str, f: impl FnOnce() + Send + 'static) -> Result<(), String> {
    thread::Builder::new()
        .name(name.to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(f)
        .map(|_| ())
        .map_err(|err| format!("작업 스레드 시작 실패: {err}"))
}

fn panic_payload_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "알 수 없는 패닉".to_owned()
    }
}

/// Parse a user general-tolerance input ("0.3", "±0,3"); `None` unless finite and in (0, 10] mm.
fn parse_general_tolerance_input(text: &str) -> Option<f64> {
    let cleaned = text
        .trim()
        .trim_start_matches(['±', '+'])
        .trim_end_matches("mm")
        .trim()
        .replace(',', ".");
    let value: f64 = cleaned.parse().ok()?;
    (value.is_finite() && value > 0.0 && value <= 10.0).then_some(value)
}

/// Move zoom by whole 10% steps (10%..800%); off-grid zooms snap to the next grid line.
fn step_zoom_10pct(zoom: f32, steps: i32) -> f32 {
    step_zoom_pct(zoom, steps, 10.0)
}

/// Move zoom by whole `grid`-percent steps (10%..800%); off-grid zooms snap to the next grid line.
fn step_zoom_pct(zoom: f32, steps: i32, grid: f64) -> f32 {
    let grid = if grid.is_finite() && grid > 0.0 {
        grid.clamp(0.5, 50.0)
    } else {
        1.0
    };
    let mut pct = f64::from(zoom) * 100.0;
    for _ in 0..steps.unsigned_abs() {
        pct = if steps > 0 {
            ((pct + 1e-3) / grid).floor() * grid + grid
        } else {
            ((pct - 1e-3) / grid).ceil() * grid - grid
        };
        pct = pct.clamp(10.0, 800.0);
    }
    (pct.clamp(10.0, 800.0) / 100.0) as f32
}

/// Convert wheel events into discrete zoom steps: one per mouse notch, 50 points per step
/// for pixel-precise devices (accumulated across frames).
fn wheel_zoom_steps(events: &[egui::Event], point_accum_y: &mut f32) -> i32 {
    let mut steps = 0;
    for event in events {
        if let egui::Event::MouseWheel { unit, delta, .. } = event {
            match unit {
                egui::MouseWheelUnit::Point => {
                    *point_accum_y += delta.y;
                    while point_accum_y.abs() >= 50.0 {
                        steps += if *point_accum_y > 0.0 { 1 } else { -1 };
                        *point_accum_y -= 50.0 * point_accum_y.signum();
                    }
                }
                _ => {
                    if delta.y > 0.0 {
                        steps += 1;
                    } else if delta.y < 0.0 {
                        steps -= 1;
                    }
                }
            }
        }
    }
    steps
}

const SHORTCUT_KEYS: [Key; 36] = [
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
    Key::Num0,
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

fn default_gauge_shortcuts() -> BTreeMap<String, char> {
    BTreeMap::from([
        ("R.G".to_owned(), 'R'),
        ("C.G".to_owned(), 'C'),
        ("3차원".to_owned(), '3'),
        ("V.C".to_owned(), 'V'),
        ("줄자".to_owned(), 'J'),
        ("M.M".to_owned(), 'M'),
    ])
}

fn parse_shortcut_char(text: &str) -> Option<char> {
    let mut chars = text.trim().chars();
    let ch = chars.next()?;
    if chars.next().is_some() || !ch.is_ascii_alphanumeric() {
        return None;
    }
    Some(ch.to_ascii_uppercase())
}

fn egui_key_to_shortcut_char(key: Key) -> Option<char> {
    match key {
        Key::A => Some('A'),
        Key::B => Some('B'),
        Key::C => Some('C'),
        Key::D => Some('D'),
        Key::E => Some('E'),
        Key::F => Some('F'),
        Key::G => Some('G'),
        Key::H => Some('H'),
        Key::I => Some('I'),
        Key::J => Some('J'),
        Key::K => Some('K'),
        Key::L => Some('L'),
        Key::M => Some('M'),
        Key::N => Some('N'),
        Key::O => Some('O'),
        Key::P => Some('P'),
        Key::Q => Some('Q'),
        Key::R => Some('R'),
        Key::S => Some('S'),
        Key::T => Some('T'),
        Key::U => Some('U'),
        Key::V => Some('V'),
        Key::W => Some('W'),
        Key::X => Some('X'),
        Key::Y => Some('Y'),
        Key::Z => Some('Z'),
        Key::Num0 => Some('0'),
        Key::Num1 => Some('1'),
        Key::Num2 => Some('2'),
        Key::Num3 => Some('3'),
        Key::Num4 => Some('4'),
        Key::Num5 => Some('5'),
        Key::Num6 => Some('6'),
        Key::Num7 => Some('7'),
        Key::Num8 => Some('8'),
        Key::Num9 => Some('9'),
        _ => None,
    }
}

fn assign_gauge_shortcut(
    map: &mut BTreeMap<String, char>,
    gauge: &str,
    ch: Option<char>,
) -> Option<String> {
    let Some(raw_c) = ch else {
        map.remove(gauge);
        return None;
    };
    let upper = raw_c.to_ascii_uppercase();
    let displaced = map
        .iter()
        .find_map(|(k, &v)| (v == upper && k != gauge).then(|| k.clone()));
    if let Some(prev) = &displaced {
        map.remove(prev);
    }
    map.insert(gauge.to_owned(), upper);
    displaced
}

fn find_gauge_for_key(map: &BTreeMap<String, char>, key: Key) -> Option<&str> {
    let target = egui_key_to_shortcut_char(key)?;
    map.iter()
        .find_map(|(gauge, &ch)| (ch == target).then_some(gauge.as_str()))
}

fn shortcuts_config_path(rules_path: &Path) -> PathBuf {
    let candidate = rules_path.with_file_name("gauge_shortcuts.json");
    if candidate.as_os_str().is_empty() {
        PathBuf::from("gauge_shortcuts.json")
    } else {
        candidate
    }
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn encode_shortcuts_json(entries: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{\n");
    for (idx, (k, v)) in entries.iter().enumerate() {
        let comma = if idx + 1 < entries.len() { "," } else { "" };
        out.push_str(&format!(
            "  \"{}\": \"{}\"{comma}\n",
            escape_json_str(k),
            escape_json_str(v)
        ));
    }
    out.push_str("}\n");
    out
}

fn decode_shortcuts_json(text: &str) -> Option<BTreeMap<String, String>> {
    let mut chars = text.chars().peekable();
    let skip_ws = |c: &mut std::iter::Peekable<std::str::Chars<'_>>| {
        while c.peek().is_some_and(|ch| ch.is_whitespace()) {
            c.next();
        }
    };
    let read_str = |c: &mut std::iter::Peekable<std::str::Chars<'_>>| -> Option<String> {
        if c.next()? != '"' {
            return None;
        }
        let mut s = String::new();
        while let Some(ch) = c.next() {
            match ch {
                '"' => return Some(s),
                '\\' => match c.next()? {
                    '"' => s.push('"'),
                    '\\' => s.push('\\'),
                    '/' => s.push('/'),
                    'n' => s.push('\n'),
                    'r' => s.push('\r'),
                    't' => s.push('\t'),
                    other => s.push(other),
                },
                other => s.push(other),
            }
        }
        None
    };

    skip_ws(&mut chars);
    if chars.next()? != '{' {
        return None;
    }
    let mut map = BTreeMap::new();
    loop {
        skip_ws(&mut chars);
        if chars.peek() == Some(&'}') {
            chars.next();
            return Some(map);
        }
        let key = read_str(&mut chars)?;
        skip_ws(&mut chars);
        if chars.next()? != ':' {
            return None;
        }
        skip_ws(&mut chars);
        let val = read_str(&mut chars)?;
        map.insert(key, val);
        skip_ws(&mut chars);
        match chars.next() {
            Some(',') => continue,
            Some('}') => return Some(map),
            _ => return None,
        }
    }
}

fn load_gauge_shortcuts(path: &Path) -> BTreeMap<String, char> {
    let mut map = default_gauge_shortcuts();
    let Ok(file) = fs::File::open(path) else {
        return map;
    };
    let mut bytes = Vec::new();
    if file.take(64 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 64 * 1024 {
        return map;
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return map;
    };
    let Some(raw_map) = decode_shortcuts_json(&text) else {
        return map;
    };
    for (gauge, raw) in raw_map {
        if raw.trim().is_empty() {
            assign_gauge_shortcut(&mut map, &gauge, None);
        } else if let Some(ch) = parse_shortcut_char(&raw) {
            assign_gauge_shortcut(&mut map, &gauge, Some(ch));
        }
    }
    map
}

fn save_gauge_shortcuts(
    path: &Path,
    map: &BTreeMap<String, char>,
    known_gauges: &[String],
) -> Result<(), String> {
    let mut serialized = BTreeMap::new();
    for g in default_gauge_shortcuts().keys() {
        serialized.insert(g.clone(), String::new());
    }
    for g in known_gauges {
        serialized.entry(g.clone()).or_default();
    }
    for (g, ch) in map {
        serialized.insert(g.clone(), ch.to_string());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("단축키 설정 폴더 생성 실패 ({}): {err}", parent.display()))?;
    }
    let json = encode_shortcuts_json(&serialized);
    fs::write(path, json.as_bytes())
        .map_err(|err| format!("단축키 설정 저장 실패 ({}): {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_gauge_shortcuts_match_spec() {
        let map = default_gauge_shortcuts();
        assert_eq!(find_gauge_for_key(&map, Key::R), Some("R.G"));
        assert_eq!(find_gauge_for_key(&map, Key::C), Some("C.G"));
        assert_eq!(find_gauge_for_key(&map, Key::Num3), Some("3차원"));
        assert_eq!(find_gauge_for_key(&map, Key::V), Some("V.C"));
        assert_eq!(find_gauge_for_key(&map, Key::J), Some("줄자"));
        assert_eq!(find_gauge_for_key(&map, Key::M), Some("M.M"));
    }

    #[test]
    fn assign_gauge_shortcut_reassigns_duplicate_key_cleanly() {
        let mut map = default_gauge_shortcuts();
        // Assigning 'R' to "M.M" displaces "R.G".
        let displaced = assign_gauge_shortcut(&mut map, "M.M", Some('r'));
        assert_eq!(displaced.as_deref(), Some("R.G"));
        assert_eq!(map.get("M.M"), Some(&'R'));
        assert_eq!(map.get("R.G"), None);
    }

    #[test]
    fn gauge_shortcuts_json_roundtrip_preserves_custom_and_cleared_bindings() {
        let dir = std::env::temp_dir().join(format!("fastocr-shortcut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gauge_shortcuts.json");

        let mut map = default_gauge_shortcuts();
        assign_gauge_shortcut(&mut map, "V.C", Some('1'));
        assign_gauge_shortcut(&mut map, "줄자", None);
        save_gauge_shortcuts(&path, &map, &["R.G".to_owned(), "CUSTOM".to_owned()]).unwrap();

        let loaded = load_gauge_shortcuts(&path);
        assert_eq!(loaded.get("V.C"), Some(&'1'));
        assert_eq!(loaded.get("줄자"), None);
        assert_eq!(loaded.get("R.G"), Some(&'R'));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zoom_steps_are_exact_10_percent_increments() {
        assert_eq!(step_zoom_10pct(1.0, 1), 1.1);
        assert_eq!(step_zoom_10pct(1.0, -1), 0.9);
        assert_eq!(step_zoom_10pct(0.373, 1), 0.4);
        assert_eq!(step_zoom_10pct(0.373, -1), 0.3);
        assert_eq!(step_zoom_10pct(0.1, -1), 0.1);
        assert_eq!(step_zoom_10pct(8.0, 1), 8.0);
        assert_eq!(step_zoom_10pct(1.0, 3), 1.3);
    }

    #[test]
    fn wheel_zoom_grid_supports_configurable_steps_and_invalid_fallback() {
        assert_eq!(step_zoom_pct(1.0, 1, 1.0), 1.01);
        assert_eq!(step_zoom_pct(1.0, -2, 1.0), 0.98);
        assert_eq!(step_zoom_pct(1.0, 1, 2.0), 1.02);
        assert_eq!(step_zoom_pct(1.0, 1, 5.0), 1.05);
        assert_eq!(step_zoom_pct(1.0, 1, 10.0), 1.1);
        assert_eq!(step_zoom_pct(1.0, 1, 20.0), 1.2);
        assert_eq!(step_zoom_pct(1.0, 1, 0.0), 1.01);
        assert_eq!(step_zoom_pct(1.0, 1, f64::NAN), 1.01);
    }

    #[test]
    fn general_tolerance_input_parsing() {
        assert_eq!(parse_general_tolerance_input("0.3"), Some(0.3));
        assert_eq!(parse_general_tolerance_input(" ±0,5 mm"), Some(0.5));
        assert_eq!(parse_general_tolerance_input("0"), None);
        assert_eq!(parse_general_tolerance_input("-1"), None);
        assert_eq!(parse_general_tolerance_input("abc"), None);
        assert_eq!(parse_general_tolerance_input("NaN"), None);
        assert_eq!(parse_general_tolerance_input("11"), None);
    }

    #[test]
    fn wheel_notch_is_single_step_and_points_accumulate() {
        let ev = |unit, y: f32| egui::Event::MouseWheel {
            unit,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        let mut acc = 0.0;
        assert_eq!(
            wheel_zoom_steps(&[ev(egui::MouseWheelUnit::Line, 3.0)], &mut acc),
            1
        );
        assert_eq!(
            wheel_zoom_steps(&[ev(egui::MouseWheelUnit::Line, -1.0)], &mut acc),
            -1
        );
        assert_eq!(
            wheel_zoom_steps(&[ev(egui::MouseWheelUnit::Point, 30.0)], &mut acc),
            0
        );
        assert_eq!(
            wheel_zoom_steps(&[ev(egui::MouseWheelUnit::Point, 30.0)], &mut acc),
            1
        );
    }

    #[test]
    fn drain_marking_rx_preserves_terminal_event_after_sender_drops() {
        let (tx, rx) = mpsc::channel();
        tx.send(MarkingEvent::LoadingModel).unwrap();
        tx.send(MarkingEvent::Failed("bad asset".to_owned()))
            .unwrap();
        drop(tx);

        let (events, unexpected_disconnect) = drain_marking_rx(&rx);
        assert!(!unexpected_disconnect);
        assert_eq!(events.len(), 2);
        assert!(matches!(&events[1], MarkingEvent::Failed(msg) if msg == "bad asset"));
    }

    #[test]
    fn drain_marking_rx_reports_disconnect_when_worker_drops_without_terminal_event() {
        let (tx, rx) = mpsc::channel();
        tx.send(MarkingEvent::LoadingModel).unwrap();
        drop(tx);

        let (events, unexpected_disconnect) = drain_marking_rx(&rx);
        assert!(unexpected_disconnect);
        assert_eq!(events.len(), 1);
    }
}
