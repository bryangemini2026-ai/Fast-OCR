//! CAD inspection desktop workstation: top menu bar & toolbar, central drawing canvas, right dimension inspector.
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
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
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use eframe::{
    CreationContext,
    egui::{
        self, Align, Align2, Area, Button, Color32, CornerRadius, DragValue, FontData,
        FontDefinitions, FontFamily, FontId, Frame, Grid, Id, Key, Layout, Margin, MenuBar,
        Modifiers, Order, Pos2, ProgressBar, Rect, RichText, ScrollArea, Sense, Slider, Stroke,
        StrokeKind, TextEdit, TextureHandle, TextureOptions, Ui, Vec2, ViewportCommand,
    },
};
use fastocr_ocr::{OarEngine, OcrEngine};
use fastocr_parse::{ExclusionZone, Kind, Tolerance, parse_dimension};
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, FontFace, InspectionStatus, NumberingStyle, PageAnnotation,
    RenderOptions, font::read_font_bytes, read_system_malgun_bytes, render_numbering_overlay,
    render_page_overlay, write_numbering_csv_file,
};
use fastocr_rules::{
    DecisionReason, KindRuleConfig, LearnedTier, LearningStore, MatchedBy, RuleConfig, RuleContext,
    RuleEngine, RuleError, ToleranceRuleConfig, quality,
};
use image::ImageFormat;
use rfd::FileDialog;

use crate::{
    args::GuiArgs,
    canvas::{
        LoupeCropMeta, MAX_DISPLAY_TEXTURE_SIDE, ScanHudState, build_loupe_crop_with_range,
        compute_badge_dropdown_pos, compute_badge_layout, format_overlay_label,
        hit_test_screen_markings, make_display_texture_image, make_thumbnail, markings_in_marquee,
        paint_add_marking_box, paint_cyber_scan_overlay, paint_exclusion_rect, paint_item_badge,
        paint_item_leader, paint_item_polygon, paint_marquee_box, paint_spotlight_dim,
        screen_rect_to_image_bbox,
    },
    logger,
    numbering::{
        NumberingItem, NumberingValidation, RectDragHandle, UserExclusionRect,
        apply_exclusion_drag, apply_numbering_color_to_ids, apply_numbering_group_to_ids,
        apply_numbering_style_to_ids, assign_sequential_nearest_from_top_left,
        default_numbering_groups, hit_test_exclusion_handle, numbering_image_font_px,
        resolve_numbering_color, verify_numbering,
    },
    session::{PageStreamUpdate, ReviewSession, StatusFilter, finite_bbox, format_reason_korean},
    theme::{Palette, ThemeMode, apply_theme},
    update::{UPDATE_ALERT_BG, UpdateController},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_WHEEL_ZOOM_STEP_PCT: f32 = 25.0;
const MAX_WHEEL_ZOOM_STEP_PCT: f32 = 50.0;
const WHEEL_ZOOM_PRESETS: [f32; 5] = [1.0, 5.0, 10.0, 25.0, 50.0];
const MIN_FOCUS_ZOOM_PCT: f32 = 25.0;
const DEFAULT_FOCUS_ZOOM_PCT: f32 = 150.0;
const MAX_FOCUS_ZOOM_PCT: f32 = 400.0;
const FOCUS_ZOOM_PRESETS: [(&str, f32); 5] = [
    ("넓게", 50.0),
    ("보통", 100.0),
    ("기본", 150.0),
    ("크게", 200.0),
    ("최대", 300.0),
];
const MIN_MARKING_SCALE: f32 = 0.5;
const DEFAULT_MARKING_SCALE: f32 = 1.0;
const MAX_MARKING_SCALE: f32 = 2.5;
const MARKING_SCALE_PRESETS: [f32; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];
const MIN_PRINT_MARKING_SCALE: f32 = 0.5;
const DEFAULT_PRINT_MARKING_SCALE: f32 = 2.0; // 기존 기본(100%)의 2배(200%)
const MAX_PRINT_MARKING_SCALE: f32 = 5.0;
const PRINT_MARKING_SCALE_PRESETS: [f32; 6] = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0];
const DEFAULT_NUMBERING_FONT_SIZE: f32 = 24.0;
const DEFAULT_NUMBERING_COLOR: [u8; 3] = [0, 0, 0];
const NUMBERING_COLOR_PRESETS: [(&str, [u8; 3]); 6] = [
    ("검정", [0, 0, 0]),
    ("빨강", [220, 38, 38]),
    ("파랑", [37, 99, 235]),
    ("초록", [22, 163, 74]),
    ("주황", [234, 88, 12]),
    ("보라", [124, 58, 237]),
];

type F32Rect = (f32, f32, f32, f32);
type PlacedBadgeImg = (F32Rect, (f32, f32));
type ExclusionDrag = (usize, RectDragHandle, F32Rect, Pos2);
type NumberingDrag = (usize, (f32, f32), Option<F32Rect>, Pos2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightPanelTab {
    Dimensions,
    Numbering,
    Pages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Rules,
    Learning,
    Shortcuts,
    Display,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpTab {
    QuickStart,
    Features,
    GaugesAndStatus,
    Shortcuts,
}

impl HelpTab {
    fn all() -> [Self; 4] {
        [
            Self::QuickStart,
            Self::Features,
            Self::GaugesAndStatus,
            Self::Shortcuts,
        ]
    }

    fn title(self) -> &'static str {
        match self {
            Self::QuickStart => "시작 가이드",
            Self::Features => "화면 · 기능 설명",
            Self::GaugesAndStatus => "계측기 · 상태 안내",
            Self::Shortcuts => "단축키",
        }
    }
}

fn default_help_tab_for_state(has_session: bool, is_marked: bool) -> HelpTab {
    if !has_session || !is_marked {
        HelpTab::QuickStart
    } else {
        HelpTab::Features
    }
}

fn workflow_step_hint(
    has_session: bool,
    is_marked: bool,
    needs_review: usize,
    total_items: usize,
    tab: RightPanelTab,
) -> &'static str {
    if !has_session {
        "1단계: 도면 열기 (Ctrl+O 또는 파일 끌어다 놓기)"
    } else if tab == RightPanelTab::Numbering {
        "넘버링: Shift+클릭 번호 추가 · 드래그 이동 · Ctrl+S 저장"
    } else if !is_marked {
        "2단계: 상단 '마킹 시작 (F5)'을 눌러 자동 계측기 마킹 실행"
    } else if needs_review > 0 {
        "3단계: 'N' 키로 검토 필요 항목 순차 확인 후 Enter 확정"
    } else if total_items > 0 {
        "4단계: Ctrl+S 내보내기 · Ctrl+P 2배 크기 인쇄 · 넘버링 전환"
    } else {
        "도면 검토 완료 · Alt+드래그로 수동 마킹 추가 가능"
    }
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

struct ListRow {
    id: usize,
    raw: String,
    gauge: Option<String>,
    status: InspectionStatus,
    manual: bool,
    min_conf: Option<f32>,
}

#[derive(Clone, PartialEq, Eq)]
struct CanvasLayoutKey {
    page_idx: usize,
    revision: u64,
    zoom_bits: u32,
    marking_scale_bits: u32,
    ppp_bits: u32,
    theme_mode: ThemeMode,
    show_overlay: bool,
    show_text_with_gauge: bool,
    badge_outline_only: bool,
    filter: StatusFilter,
    search_query: String,
    hidden_gauges: Vec<Option<String>>,
    extra_selected_ids: Vec<usize>,
}

struct CachedOverlayEntry {
    item_idx: usize,
    item_id: usize,
    rel_screen_box: Rect,
    rel_badge_rect: Rect,
    rel_leader_pts: Vec<Pos2>,
    galley: Arc<egui::Galley>,
    color: Color32,
}

struct CachedCanvasLayout {
    key: CanvasLayoutKey,
    visible_ids: HashSet<usize>,
    entries: Vec<CachedOverlayEntry>,
}

pub struct FastOcrApp {
    rules_path: PathBuf,
    assets_dir: PathBuf,
    log_dir: PathBuf,
    font_path: Option<PathBuf>,
    render_font: Option<FontFace>,
    cached_rules_preview: Result<Vec<String>, String>,
    rule_editor_draft: RuleConfig,
    rule_editor_dirty: bool,
    rule_editor_error: Option<String>,
    recent_log_lines: Vec<String>,
    theme_mode: ThemeMode,
    show_right_panel: bool,
    right_panel_tab: RightPanelTab,
    show_settings_modal: bool,
    settings_tab: SettingsTab,
    help_tab: HelpTab,
    show_print_modal: bool,
    print_all_pages: bool,
    print_include_markings: bool,
    show_about_modal: bool,
    update: UpdateController,
    last_window_title: String,
    session: Option<ReviewSession>,
    cached_engine: Option<(PathBuf, Arc<OarEngine>)>,
    pending_load: Option<LoadJob>,
    pending_marking: Option<MarkingJob>,
    pending_print: Option<Receiver<Result<(), String>>>,
    scan_hud: Option<(usize, ScanHudState)>,
    item_arrivals: HashMap<(usize, usize), f64>,
    main_texture: Option<(usize, TextureHandle)>,
    scaled_texture_logged_page: Option<(usize, u32)>,
    thumb_textures: Vec<Option<TextureHandle>>,
    loupe_cache: Option<((usize, usize, u32), TextureHandle, LoupeCropMeta)>,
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
    hidden_gauges: HashSet<Option<String>>,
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
    default_wheel_zoom_step_pct: f32,
    focus_zoom_pct: f32,
    default_focus_zoom_pct: f32,
    auto_zoom_on_select: bool,
    marking_scale: f32,
    default_marking_scale: f32,
    print_marking_scale: f32,
    default_print_marking_scale: f32,
    badge_outline_only: bool,
    user_exclusions: HashMap<usize, Vec<UserExclusionRect>>,
    next_exclusion_id: usize,
    selected_exclusion_id: Option<usize>,
    exclusion_drag: Option<ExclusionDrag>,
    show_exclusion_zones: bool,
    default_exclusion_norm: Option<F32Rect>,
    auto_apply_default_exclusion: bool,
    post_save_numbering_modal: bool,
    exported_json: PathBuf,
    check_report: String,
    last_placed_badges: HashMap<(usize, usize), PlacedBadgeImg>,
    badge_layout_cache: Option<CachedCanvasLayout>,
    numbering_pages: HashMap<usize, Vec<NumberingItem>>,
    numbering_undo: Vec<(usize, Vec<NumberingItem>)>,
    next_numbering_id: usize,
    selected_numbering_id: Option<usize>,
    checked_numbering_ids: HashSet<usize>,
    numbering_drag: Option<NumberingDrag>,
    numbering_start_num: u32,
    numbering_next_num: u32,
    numbering_font_size: f32,
    numbering_color: [u8; 3],
    numbering_per_item_color_enabled: bool,
    numbering_item_color_draft: [u8; 3],
    numbering_groups: BTreeMap<String, [u8; 3]>,
    numbering_active_group: Option<String>,
    numbering_assign_group_on_create: bool,
    numbering_new_group_name: String,
    numbering_new_group_color: [u8; 3],
    numbering_create_style: NumberingStyle,
    numbering_border_color: [u8; 3],
    numbering_border_match_text: bool,
    numbering_validation_banner: Option<NumberingValidation>,
    marquee_drag: Option<(Pos2, Pos2, bool)>,
    add_marking_drag: Option<(Pos2, Pos2)>,
    gauge_shortcuts: BTreeMap<String, char>,
    recording_shortcut_gauge: Option<String>,
    learning_store: LearningStore,
    approval_review: Option<(String, String, String)>,
    approval_reason: String,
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
        let settings_path = gui_settings_path(&args.rules_path);
        let settings_map = read_gui_settings_map(&settings_path);
        let initial_wheel_default = load_default_wheel_zoom_step_pct_from_map(&settings_map);
        let (initial_focus_pct, initial_auto_zoom) =
            load_focus_zoom_settings_from_map(&settings_map);
        let initial_marking_scale = load_marking_scale_from_map(&settings_map);
        let initial_print_marking_scale = load_print_marking_scale_from_map(&settings_map);
        let initial_badge_outline_only = load_badge_outline_only_from_map(&settings_map);
        let (initial_excl_norm, initial_auto_excl) = load_default_exclusion_from_map(&settings_map);
        let (initial_num_font, initial_num_color) = load_numbering_style_from_map(&settings_map);
        let initial_learning = LearningStore::load_file(learning_config_path(&args.rules_path));
        let update = UpdateController::new(VERSION);

        let mut app = Self {
            rules_path: args.rules_path,
            assets_dir: args.assets_dir,
            log_dir,
            font_path: args.font_path,
            render_font,
            cached_rules_preview: Err("초기화 중".to_owned()),
            rule_editor_draft: RuleConfig::default_preset(),
            rule_editor_dirty: false,
            rule_editor_error: None,
            recent_log_lines: Vec::new(),
            theme_mode,
            show_right_panel: true,
            right_panel_tab: RightPanelTab::Dimensions,
            show_settings_modal: false,
            settings_tab: SettingsTab::Rules,
            help_tab: HelpTab::QuickStart,
            show_print_modal: false,
            print_all_pages: false,
            print_include_markings: true,
            show_about_modal: false,
            update,
            last_window_title: String::new(),
            session: None,
            cached_engine: None,
            pending_load: None,
            pending_marking: None,
            pending_print: None,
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
            hidden_gauges: HashSet::new(),
            hovered_list_item_id: None,
            scroll_list_to_selected: false,
            allow_overwrite: true,
            search_query: String::new(),
            custom_gauge_draft: String::new(),
            note_draft: String::new(),
            draft_key: None,
            status_message: if status_notes.is_empty() {
                "준비 완료 — 상단 '열기' 또는 도면 파일을 창으로 끌어다 놓으세요.".to_owned()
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
            wheel_zoom_step_pct: initial_wheel_default,
            default_wheel_zoom_step_pct: initial_wheel_default,
            focus_zoom_pct: initial_focus_pct,
            default_focus_zoom_pct: initial_focus_pct,
            auto_zoom_on_select: initial_auto_zoom,
            marking_scale: initial_marking_scale,
            default_marking_scale: initial_marking_scale,
            print_marking_scale: initial_print_marking_scale,
            default_print_marking_scale: initial_print_marking_scale,
            badge_outline_only: initial_badge_outline_only,
            user_exclusions: HashMap::new(),
            next_exclusion_id: 1,
            selected_exclusion_id: None,
            exclusion_drag: None,
            show_exclusion_zones: true,
            default_exclusion_norm: initial_excl_norm,
            auto_apply_default_exclusion: initial_auto_excl,
            post_save_numbering_modal: false,
            exported_json: PathBuf::new(),
            check_report: String::new(),
            last_placed_badges: HashMap::new(),
            badge_layout_cache: None,
            numbering_pages: HashMap::new(),
            numbering_undo: Vec::new(),
            next_numbering_id: 1,
            selected_numbering_id: None,
            checked_numbering_ids: HashSet::new(),
            numbering_drag: None,
            numbering_start_num: 1,
            numbering_next_num: 1,
            numbering_font_size: initial_num_font,
            numbering_color: initial_num_color,
            numbering_per_item_color_enabled: false,
            numbering_item_color_draft: [220, 38, 38],
            numbering_groups: default_numbering_groups(),
            numbering_active_group: None,
            numbering_assign_group_on_create: false,
            numbering_new_group_name: String::new(),
            numbering_new_group_color: [14, 116, 144],
            numbering_create_style: NumberingStyle::PlainNoBackground,
            numbering_border_color: [0, 0, 0],
            numbering_border_match_text: false,
            numbering_validation_banner: None,
            marquee_drag: None,
            add_marking_drag: None,
            gauge_shortcuts: initial_shortcuts,
            recording_shortcut_gauge: None,
            learning_store: initial_learning,
            approval_review: None,
            approval_reason: String::new(),
            canvas_badge_menu: None,
        };
        app.refresh_settings_cache();

        if let Some(open_path) = args.open_path {
            app.open_any_path(&cc.egui_ctx, open_path);
        }

        app
    }

    fn refresh_settings_cache(&mut self) {
        let loaded_rules = RuleEngine::from_approved_file(&self.rules_path);
        if let Ok(r) = &loaded_rules {
            self.default_general_tol = r.default_general_tolerance_plus_minus();
            if !self.rule_editor_dirty {
                self.rule_editor_draft = r.to_config();
                self.rule_editor_error = None;
            }
        }
        if let Err(err) = &loaded_rules
            && !self.rule_editor_dirty
        {
            if let Ok(preview) = RuleEngine::from_yaml_file(&self.rules_path) {
                self.rule_editor_draft = preview.to_config();
            }
            self.rule_editor_error = Some(err.to_string());
        }
        self.cached_rules_preview = loaded_rules
            .map(|r| r.configured_gauges())
            .map_err(|e| e.to_string());
        self.recent_log_lines = logger::read_recent_lines(40);
    }

    fn open_settings_modal(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.show_settings_modal = true;
        if !self.rule_editor_dirty {
            self.refresh_settings_cache();
        }
    }

    fn open_help_modal(&mut self, tab: HelpTab) {
        self.help_tab = tab;
        self.show_help_modal = true;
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
            "json" => match RuleEngine::from_approved_file(&self.rules_path)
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
            .add_filter("MetroMark AI 결과 JSON", &["json"])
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
                    let rules = RuleEngine::from_approved_file(&rules_path)?;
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
        session.clear_undo_history();

        for page in &mut session.document.pages {
            page.items.clear();
        }
        let now = ctx.input(|i| i.time);
        self.scan_hud = Some((0, ScanHudState::new(now)));
        self.item_arrivals.clear();
        self.hidden_gauges.clear();

        self.marquee_drag = None;
        self.add_marking_drag = None;
        self.canvas_badge_menu = None;
        self.show_overlay = true;
        self.right_panel_tab = RightPanelTab::Dimensions;
        self.show_right_panel = true;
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
        let learning_store = self.learning_store.clone();
        let page_exclusions: Vec<Vec<ExclusionZone>> = (0..total_pages)
            .map(|idx| {
                self.user_exclusions
                    .get(&idx)
                    .map(|list| list.iter().map(|r| r.to_exclusion_zone()).collect())
                    .unwrap_or_default()
            })
            .collect();
        self.last_placed_badges.clear();
        self.badge_layout_cache = None;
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

                    let rules = RuleEngine::from_approved_file(&rules_path)?;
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
                        let excl_slice = page_exclusions
                            .get(page_idx)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let (page_annotation, filtered_out) =
                            ReviewSession::recognize_page_streaming_with_learning_and_exclusions(
                                &loaded_page,
                                dpi,
                                &rules,
                                engine.as_ref(),
                                filter_non_dimensions,
                                general_tolerance_override,
                                Some(&learning_store),
                                excl_slice,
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
        self.poll_pending_print();
        self.update.poll(ctx);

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

    fn poll_pending_print(&mut self) {
        let Some(rx) = self.pending_print.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {
                self.pending_print = None;
                self.last_error = None;
                self.status_message = "시스템 인쇄 대화상자 작업을 완료했습니다.".to_owned();
            }
            Ok(Err(err)) => {
                self.pending_print = None;
                self.set_error(err);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending_print = None;
            }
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
            let backend = format!(
                "검출 {} · 방향 {} · 1차 판독 {}",
                engine.detection_backend(),
                engine.orientation_backend(),
                engine.reading_backend()
            );
            logger::log_info(&backend);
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
                    "마킹 완료 · {backend}: {} ({}쪽, 전체 {} / Auto {} / 검토필요 {})",
                    file_label(Path::new(&session.document.source_file)),
                    session.document.pages.len(),
                    counts.total,
                    counts.auto,
                    counts.needs_review
                );
            }
            self.show_overlay = true;
            self.right_panel_tab = RightPanelTab::Dimensions;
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
        self.user_exclusions.clear();
        self.selected_exclusion_id = None;
        self.exclusion_drag = None;
        self.last_placed_badges.clear();
        self.badge_layout_cache = None;
        self.numbering_pages.clear();
        self.numbering_undo.clear();
        self.selected_numbering_id = None;
        self.checked_numbering_ids.clear();
        self.numbering_drag = None;
        self.numbering_validation_banner = None;
        self.numbering_next_num = self.numbering_start_num.max(1);
        if self.auto_apply_default_exclusion
            && let Some(norm) = self.default_exclusion_norm
        {
            for (idx, raw) in session.raw_pages.iter().enumerate() {
                let id = self.next_exclusion_id;
                self.next_exclusion_id += 1;
                let rect = UserExclusionRect::from_norm(
                    id,
                    norm,
                    raw.raw_image.width().max(1) as f32,
                    raw.raw_image.height().max(1) as f32,
                );
                self.user_exclusions.entry(idx).or_default().push(rect);
            }
        }
        self.session = Some(session);
        self.right_panel_tab = RightPanelTab::Dimensions;
        self.show_right_panel = true;
        self.main_texture = None;
        self.scaled_texture_logged_page = None;
        self.thumb_textures = vec![None; page_len];
        self.loupe_cache = None;
        self.scan_hud = None;
        self.item_arrivals.clear();
        self.hidden_gauges.clear();

        self.marquee_drag = None;
        self.add_marking_drag = None;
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

    fn render_general_tolerance_strip(&mut self, ui: &mut Ui, pal: Palette) {
        let mut apply = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("공통공차").strong().size(12.0))
                .on_hover_text(
                    "개별 공차가 없는 일반 치수에 일괄 적용할 기본 공차(±mm)입니다.\n도면 표제란의 일반공차 기준에 맞춰 입력한 뒤 '적용'을 누르세요.",
                );
            ui.label(RichText::new("±").size(12.0).color(pal.muted));
            let hint = format!("{}", self.default_general_tol);
            let resp = ui
                .add(
                    egui::TextEdit::singleline(&mut self.general_tolerance_draft)
                        .desired_width(42.0)
                        .hint_text(hint),
                )
                .on_hover_text(
                    "표제란 공통공차 수치(예: 0.3, 0.5, 2.0)를 입력 후 Enter 또는 적용 클릭",
                );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                apply = true;
            }
            for preset in [0.3, 0.5, 2.0] {
                let effective = self
                    .general_tolerance_override
                    .unwrap_or(self.default_general_tol);
                let active = (effective - preset).abs() < 1e-6;
                let btn = Button::new(
                    RichText::new(format!("{preset}"))
                        .size(11.0)
                        .color(if active { pal.accent_text } else { pal.text }),
                )
                .fill(if active {
                    pal.accent
                } else {
                    pal.surface_subtle
                });
                if ui
                    .add_sized(Vec2::new(34.0, 21.0), btn)
                    .on_hover_text(format!("공통공차를 ±{preset} mm로 즉시 적용"))
                    .clicked()
                {
                    self.general_tolerance_draft = preset.to_string();
                    apply = true;
                }
            }
            if ui
                .small_button("적용")
                .on_hover_text("입력한 공통공차 값을 현재 도면의 자동 계측기 판정에 즉시 반영합니다.")
                .clicked()
            {
                apply = true;
            }
        });
        let current = match self.general_tolerance_override {
            Some(v) => format!("적용 중: ±{v} mm (사용자 지정)"),
            None => format!("적용 중: ±{} mm (YAML 기본)", self.default_general_tol),
        };
        ui.label(RichText::new(current).size(11.0).color(pal.muted));
        if apply {
            self.apply_general_tolerance_override();
        }
    }

    fn reload_rules_from_path(&mut self, new_rules_path: PathBuf) {
        match RuleEngine::from_approved_file(&new_rules_path) {
            Ok(rules) => {
                if self.rules_path != new_rules_path {
                    self.learning_store =
                        LearningStore::load_file(learning_config_path(&new_rules_path));
                }
                self.approval_review = None;
                self.rules_path = new_rules_path.clone();
                self.rule_editor_draft = rules.to_config();
                self.rule_editor_dirty = false;
                self.rule_editor_error = None;
                self.refresh_settings_cache();
                if let Some(session) = self.session.as_mut() {
                    let res = session.reload_rules_with_learning(
                        new_rules_path.clone(),
                        &rules,
                        self.general_tolerance_override,
                        Some(&self.learning_store),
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

    fn open_print_modal(&mut self) {
        if self.is_busy() || self.session.is_none() {
            return;
        }
        self.canvas_badge_menu = None;
        self.print_include_markings = self.session.as_ref().is_some_and(|s| s.is_marked);
        self.print_all_pages = false;
        self.show_print_modal = true;
    }

    fn execute_system_print(&mut self, ctx: &egui::Context) {
        if self.pending_print.is_some() {
            self.status_message = "이미 시스템 인쇄 대화상자가 열려 있습니다.".to_owned();
            return;
        }
        let all_pages = self.print_all_pages;
        let include_markings = self.print_include_markings;
        let print_scale = self.print_marking_scale;
        let outline_only = self.badge_outline_only;
        let with_markings = include_markings && self.session.as_ref().is_some_and(|s| s.is_marked);
        let font = if with_markings {
            match self.ensure_render_font() {
                Ok(face) => Some(face.clone()),
                Err(msg) => {
                    self.set_error(msg);
                    return;
                }
            }
        } else {
            None
        };
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let inputs = match collect_print_page_inputs(session, all_pages, with_markings) {
            Ok(inputs) => inputs,
            Err(err) => {
                self.set_error(format!("인쇄 파일 준비 실패: {err}"));
                return;
            }
        };
        let page_count = inputs.len();
        let out_dir = std::env::temp_dir().join("fastocr-print");
        match spawn_print_job(
            inputs,
            font,
            print_scale,
            outline_only,
            out_dir,
            ctx.clone(),
        ) {
            Ok(rx) => {
                self.pending_print = Some(rx);
            }
            Err(err) => {
                self.set_error(err);
                return;
            }
        }
        logger::log_info(&format!(
            "인쇄 대화상자 백그라운드 실행: pages={page_count} | all_pages={all_pages} | markings={include_markings} | print_scale={print_scale:.2} | outline_only={outline_only}"
        ));
        self.show_print_modal = false;
        self.last_error = None;
        self.status_message = format!(
            "인쇄 이미지 생성 및 Windows 인쇄 대화상자를 여는 중... (인쇄 마킹 크기 {:.0}%)",
            print_scale * 100.0
        );
    }

    fn save_print_image_to_disk(&mut self) {
        let all_pages = self.print_all_pages;
        let include_markings = self.print_include_markings;
        let print_scale = self.print_marking_scale;
        let outline_only = self.badge_outline_only;
        let font = if include_markings {
            match self.ensure_render_font() {
                Ok(face) => Some(face.clone()),
                Err(msg) => {
                    self.set_error(msg);
                    return;
                }
            }
        } else {
            None
        };
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let page_indices: Vec<usize> = if all_pages {
            (0..session.raw_pages.len()).collect()
        } else {
            vec![
                session
                    .current_page_idx
                    .min(session.raw_pages.len().saturating_sub(1)),
            ]
        };
        if page_indices.len() == 1 {
            let pidx = page_indices[0];
            let default_name = format!("fastocr-print-p{:04}.png", pidx + 1);
            let Some(save_path) = FileDialog::new()
                .add_filter("PNG 이미지", &["png"])
                .set_file_name(&default_name)
                .save_file()
            else {
                return;
            };
            let rendered = render_page_for_print(
                session,
                pidx,
                font.as_ref(),
                include_markings,
                print_scale,
                outline_only,
            );
            match rendered.and_then(|img| {
                img.save_with_format(&save_path, ImageFormat::Png)
                    .map_err(|e| format!("PNG 저장 실패: {e}"))
            }) {
                Ok(()) => {
                    self.show_print_modal = false;
                    self.last_error = None;
                    self.status_message =
                        format!("인쇄용 이미지 저장 완료: {}", save_path.display());
                }
                Err(err) => self.set_error(err),
            }
        } else {
            let Some(dir) = FileDialog::new().pick_folder() else {
                return;
            };
            let mut saved = 0usize;
            for pidx in page_indices {
                let path = dir.join(format!("fastocr-print-p{:04}.png", pidx + 1));
                match render_page_for_print(
                    session,
                    pidx,
                    font.as_ref(),
                    include_markings,
                    print_scale,
                    outline_only,
                )
                .and_then(|img| {
                    img.save_with_format(&path, ImageFormat::Png)
                        .map_err(|e| format!("PNG 저장 실패: {e}"))
                }) {
                    Ok(()) => saved += 1,
                    Err(err) => {
                        self.set_error(err);
                        return;
                    }
                }
            }
            self.show_print_modal = false;
            self.last_error = None;
            self.status_message = format!("인쇄용 이미지 {saved}쪽 저장: {}", dir.display());
        }
    }

    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let next = match self.session.as_ref() {
            Some(s) => {
                let name = file_label(Path::new(&s.document.source_file));
                let dirty_mark = if s.dirty { " *" } else { "" };
                format!("{name}{dirty_mark} — MetroMark AI v{VERSION}")
            }
            None => format!("MetroMark AI v{VERSION} — 도면 치수 계측기 검토"),
        };
        if next != self.last_window_title {
            self.last_window_title = next.clone();
            ctx.send_viewport_cmd(ViewportCommand::Title(next));
        }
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
        let render_options = RenderOptions {
            badge_scale: self.marking_scale,
            badge_outline_only: self.badge_outline_only,
            ..RenderOptions::default()
        };
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        match session.export_to_dir_with_options(&out_dir, &font, allow_overwrite, &render_options)
        {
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
                if !self.pending_export_and_close {
                    self.exported_json = summary.output_dir.join("results.json");
                    self.check_report.clear();
                    self.post_save_numbering_modal = true;
                }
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
        self.focus_selected_item_with_zoom(self.auto_zoom_on_select);
    }

    fn focus_selected_item_force_zoom(&mut self) {
        self.focus_selected_item_with_zoom(true);
    }

    fn focus_selected_item_with_zoom(&mut self, auto_zoom: bool) {
        let Some((page_idx, item_id)) = self
            .session
            .as_ref()
            .and_then(|s| Some((s.current_page_idx, s.selected_item_id?)))
        else {
            return;
        };
        self.focus_item_by_id(page_idx, item_id, auto_zoom);
    }

    fn focus_item_by_id(&mut self, page_idx: usize, item_id: usize, auto_zoom: bool) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let Some(raw) = session.raw_pages.get(page_idx) else {
            return;
        };
        let Some(item) = session
            .document
            .pages
            .get(page_idx)
            .and_then(|p| p.items.iter().find(|it| it.id == item_id))
        else {
            return;
        };
        let Some(bbox) = finite_bbox(&item.polygon) else {
            return;
        };
        let img_dims = (
            raw.raw_image.width().max(1) as f32,
            raw.raw_image.height().max(1) as f32,
        );
        let (zoom, pan) = compute_focus_view(
            bbox,
            img_dims,
            self.canvas_avail_size,
            self.focus_zoom_pct,
            auto_zoom,
            self.zoom,
        );
        self.zoom = zoom;
        self.pan = pan;
        self.fit_next_frame = false;
    }

    fn focus_image_point(&mut self, cx: f32, cy: f32, box_w: f32, box_h: f32, auto_zoom: bool) {
        let Some(raw) = self.session.as_ref().and_then(|s| s.current_raw_page()) else {
            return;
        };
        let img_dims = (
            raw.raw_image.width().max(1) as f32,
            raw.raw_image.height().max(1) as f32,
        );
        let hw = box_w.max(60.0) * 0.5;
        let hh = box_h.max(40.0) * 0.5;
        let (zoom, pan) = compute_focus_view(
            (cx - hw, cy - hh, cx + hw, cy + hh),
            img_dims,
            self.canvas_avail_size,
            self.focus_zoom_pct,
            auto_zoom,
            self.zoom,
        );
        self.zoom = zoom;
        self.pan = pan;
        self.fit_next_frame = false;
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
            self.canvas_badge_menu = None;
            self.checked_numbering_ids.clear();
            self.fit_next_frame = true;
            self.draft_key = None;
            self.scroll_list_to_selected = true;
        }
    }

    fn delete_selected_immediately(&mut self) {
        if self.is_busy() {
            return;
        }
        self.canvas_badge_menu = None;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let page_idx = session.current_page_idx;
        let item_ids = session.selected_ids_sorted();
        if item_ids.is_empty() {
            return;
        }
        let removed = session.delete_items(page_idx, &item_ids);
        if removed == 0 {
            return;
        }
        for id in &item_ids {
            self.item_arrivals.remove(&(page_idx, *id));
        }
        self.loupe_cache = None;
        self.draft_key = None;
        logger::log_info(&format!(
            "마킹 즉시 삭제: page={} | removed={} | ids={:?}",
            page_idx + 1,
            removed,
            item_ids
        ));
        self.status_message = format!("마킹 {removed}건 삭제됨 (Ctrl+Z로 되돌리기)");
    }

    fn undo_last_action(&mut self) {
        if self.is_busy() {
            return;
        }
        self.canvas_badge_menu = None;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let prev_page_idx = session.current_page_idx;
        match session.undo() {
            Some(label) => {
                if session.current_page_idx != prev_page_idx {
                    self.main_texture = None;
                    self.scaled_texture_logged_page = None;
                    self.fit_next_frame = true;
                }
                self.loupe_cache = None;
                self.draft_key = None;
                self.scroll_list_to_selected = true;
                let remain = session.undo_len();
                logger::log_info(&format!("실행 취소(Ctrl+Z): {label} | 남은 이력={remain}"));
                self.status_message = format!("되돌리기 완료: {label} (남은 이력 {remain}건)");
            }
            None => {
                self.status_message = "되돌릴 작업 이력이 없습니다.".to_owned();
            }
        }
    }

    fn save_learning_store(&self) {
        let path = learning_config_path(&self.rules_path);
        if let Err(err) = self.learning_store.save_file(&path) {
            logger::log_warn(&format!(
                "자가 학습 데이터 저장 실패 ({}): {err}",
                path.display()
            ));
        }
    }

    fn submit_feedback(&mut self, page_idx: usize, item_id: usize) {
        let Some(sample) = self
            .session
            .as_ref()
            .and_then(|s| s.feedback_sample(page_idx, item_id, now_epoch_ms()))
        else {
            self.status_message =
                "검토 사유가 없는 일반치수의 확정된 수정값만 등록할 수 있습니다.".into();
            return;
        };
        let mut pending = self.learning_store.clone();
        if !pending.record_sample(sample) {
            self.status_message = "이미 등록했거나 학습에서 제외한 항목입니다.".into();
            return;
        }
        match pending.save_file(learning_config_path(&self.rules_path)) {
            Ok(()) => {
                self.learning_store = pending;
                self.status_message =
                    "학습 후보를 등록했습니다. 기준서와 배정은 유지됩니다.".into();
            }
            Err(e) => self.set_error(format!("후보 등록 실패: {e}")),
        }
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

    fn is_gauge_visible(&self, gauge: Option<&str>) -> bool {
        gauge_is_visible(&self.hidden_gauges, gauge)
    }

    fn is_item_gauge_visible(&self, page_idx: usize, item_id: usize) -> bool {
        let Some(session) = self.session.as_ref() else {
            return true;
        };
        let Some(page) = session.document.pages.get(page_idx) else {
            return true;
        };
        page.items
            .iter()
            .find(|it| it.id == item_id)
            .is_some_and(|it| self.is_gauge_visible(it.gauge.as_deref()))
    }

    fn gauge_filter_keys(&self) -> Vec<Option<String>> {
        let mut keys: Vec<Option<String>> =
            self.configured_gauge_list().into_iter().map(Some).collect();
        if let Some(session) = self.session.as_ref()
            && let Some(page) = session.current_page()
        {
            for item in &page.items {
                if let Some(g) = item.gauge.as_ref()
                    && !keys.iter().any(|k| k.as_ref() == Some(g))
                {
                    keys.push(Some(g.clone()));
                }
            }
        }
        keys.push(None);
        keys
    }

    fn review_rule_draft(&mut self) {
        self.approval_review = None;
        self.approval_reason.clear();
        let result = (|| -> Result<_, RuleError> {
            Ok((
                quality::reviewer()?,
                quality::review_text(&self.rules_path)?,
                self.rule_editor_draft.to_yaml_string()?,
            ))
        })();
        match result {
            Ok(review) => {
                self.approval_review = Some(review);
                self.rule_editor_error = None;
            }
            Err(e) => self.rule_editor_error = Some(format_rule_error_korean(&e)),
        }
    }

    fn approve_rule_draft(&mut self) {
        let Some((reviewer, previous, reviewed)) = self.approval_review.take() else {
            return;
        };
        if self.is_busy()
            || self.rule_editor_draft.to_yaml_string().ok().as_ref() != Some(&reviewed)
        {
            self.rule_editor_error =
                Some("작업이 진행 중이거나 초안이 변경되었습니다. 다시 검토하세요.".into());
            return;
        }
        match quality::approve_rules(
            &self.rules_path,
            &previous,
            &self.rule_editor_draft,
            &self.approval_reason,
        ) {
            Ok(()) => {
                logger::log_info(&format!(
                    "품질 승인 완료 | {reviewer} | {}",
                    self.rules_path.display()
                ));
                self.approval_reason.clear();
                self.reload_rules_from_path(self.rules_path.clone());
            }
            Err(e) => self.rule_editor_error = Some(format_rule_error_korean(&e)),
        }
    }

    fn save_wheel_default_step_pct(&mut self, step_pct: f32) {
        let clamped = step_pct.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT);
        let path = gui_settings_path(&self.rules_path);
        match save_default_wheel_zoom_step_pct(&path, clamped) {
            Ok(()) => {
                self.default_wheel_zoom_step_pct = clamped;
                self.wheel_zoom_step_pct = clamped;
                self.last_error = None;
                self.status_message =
                    format!("마우스 휠 줌 기본값을 {clamped:.0}%로 저장했습니다.");
            }
            Err(err) => self.set_error(err),
        }
    }

    fn save_focus_zoom_defaults(&mut self, pct: f32, auto_zoom: bool) {
        let clamped = pct.clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT);
        let path = gui_settings_path(&self.rules_path);
        match save_focus_zoom_settings(&path, clamped, auto_zoom) {
            Ok(()) => {
                self.default_focus_zoom_pct = clamped;
                self.focus_zoom_pct = clamped;
                self.auto_zoom_on_select = auto_zoom;
                self.loupe_cache = None;
                if auto_zoom
                    && self
                        .session
                        .as_ref()
                        .and_then(|s| s.selected_item())
                        .is_some()
                {
                    self.focus_selected_item();
                }
                self.last_error = None;
                let auto_label = if auto_zoom { "켜짐" } else { "꺼짐" };
                self.status_message = format!(
                    "선택 확대 기본값을 {clamped:.0}%(자동 확대 {auto_label})로 저장했습니다."
                );
            }
            Err(err) => self.set_error(err),
        }
    }

    fn save_marking_scale_default(&mut self, scale: f32) {
        let clamped = scale.clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE);
        let path = gui_settings_path(&self.rules_path);
        match save_marking_scale(&path, clamped) {
            Ok(()) => {
                self.default_marking_scale = clamped;
                self.marking_scale = clamped;
                self.last_error = None;
                self.status_message =
                    format!("마킹 크기 기본값을 {:.0}%로 저장했습니다.", clamped * 100.0);
            }
            Err(err) => self.set_error(err),
        }
    }

    fn save_print_marking_scale_default(&mut self, scale: f32) {
        let clamped = scale.clamp(MIN_PRINT_MARKING_SCALE, MAX_PRINT_MARKING_SCALE);
        let path = gui_settings_path(&self.rules_path);
        match save_print_marking_scale(&path, clamped) {
            Ok(()) => {
                self.default_print_marking_scale = clamped;
                self.print_marking_scale = clamped;
                self.last_error = None;
                self.status_message = format!(
                    "인쇄 마킹 크기 기본값을 {:.0}%로 저장했습니다.",
                    clamped * 100.0
                );
            }
            Err(err) => self.set_error(err),
        }
    }

    fn set_badge_outline_only(&mut self, enabled: bool) {
        self.badge_outline_only = enabled;
        let path = gui_settings_path(&self.rules_path);
        if let Err(err) = save_badge_outline_only(&path, enabled) {
            logger::log_warn(&format!("배지 테두리 설정 저장 경고: {err}"));
        }
        self.status_message = if enabled {
            "계측기 배지를 테두리만 표시하도록 전환했습니다.".to_owned()
        } else {
            "계측기 배지를 채움 배경으로 전환했습니다.".to_owned()
        };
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
        let normalized = new_gauge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let Some(session) = self.session.as_mut() else {
            return;
        };
        let page_idx = session.current_page_idx;
        let ids = session.selected_ids_sorted();
        if ids.is_empty() {
            return;
        }
        if session.set_items_gauge(page_idx, &ids, normalized.clone()) == 0 {
            self.status_message =
                "변경 없음 · 보호 치수는 허용 계측기만 지정할 수 있습니다.".into();
            return;
        }
        self.custom_gauge_draft = normalized.clone().unwrap_or_default();
        self.draft_key = None;
        let label = normalized.as_deref().unwrap_or("미할당");
        logger::log_info(&format!(
            "계측기 변경 적용: page={} | count={} | gauge={label} | ids={ids:?}",
            page_idx + 1,
            ids.len()
        ));
        let base_msg = if ids.len() == 1 {
            format!("항목 #{} 계측기 → {label}", ids[0])
        } else {
            format!("선택 {}건 계측기 → {label}", ids.len())
        };
        self.status_message = format!("{base_msg} · 개별 확인 필요");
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
            self.canvas_badge_menu = None;
            self.right_panel_tab = RightPanelTab::Dimensions;
            self.draft_key = None;
            self.scroll_list_to_selected = true;
            self.focus_selected_item();
            self.status_message = format!("검토 필요 항목 #{item_id} ({}쪽) 선택", target_page + 1);
        } else {
            self.status_message = "남은 검토 필요 항목이 없습니다.".to_owned();
        }
    }

    fn step_visible_selection(&mut self, delta: isize) {
        let hidden = &self.hidden_gauges;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let visible_ids: Vec<usize> = session
            .visible_items_filtered(session.current_page_idx, &self.search_query)
            .into_iter()
            .filter(|it| gauge_is_visible(hidden, it.gauge.as_deref()))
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
        self.canvas_badge_menu = None;
        self.draft_key = None;
        self.scroll_list_to_selected = true;
        self.focus_selected_item();
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        if !self.show_settings_modal || self.settings_tab != SettingsTab::Shortcuts {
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
            || self.show_settings_modal
            || self.show_print_modal
            || self.show_about_modal
            || self.confirm_close_modal
            || self.post_save_numbering_modal
            || self.pdf_password_modal.is_some()
            || self.update.is_modal_open()
        {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.show_help_modal = false;
                self.show_settings_modal = false;
                self.show_print_modal = false;
                self.show_about_modal = false;
                self.confirm_close_modal = false;
                self.post_save_numbering_modal = false;
                self.pdf_password_modal = None;
                self.pdf_password_draft.clear();
                self.update.close_modal();
            }
            return;
        }

        let typing = ctx.egui_wants_keyboard_input();
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
            self.pick_and_open_drawing(ctx);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            if self.right_panel_tab == RightPanelTab::Numbering && self.session.is_some() {
                self.pick_and_export_numbering();
                return;
            } else if self.session.as_ref().is_some_and(|s| s.is_marked) {
                self.pick_and_export();
                return;
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::P)) && self.session.is_some() {
            self.open_print_modal();
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.open_settings_modal(self.settings_tab);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F1)) {
            let tab = default_help_tab_for_state(
                self.session.is_some(),
                self.session.as_ref().is_some_and(|s| s.is_marked),
            );
            self.open_help_modal(tab);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F5))
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.has_clean_base_images)
        {
            self.start_marking(ctx);
            return;
        }
        if typing {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
            if self.right_panel_tab == RightPanelTab::Numbering {
                self.undo_numbering_action();
            } else {
                self.undo_last_action();
            }
            return;
        }

        let no_mods = ctx.input(|i| !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command);
        if no_mods
            && self.right_panel_tab != RightPanelTab::Numbering
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.selected_count() > 0)
        {
            let matched_gauge = ctx.input(|i| {
                SHORTCUT_KEYS
                    .iter()
                    .copied()
                    .find_map(|k| {
                        if i.key_pressed(k) {
                            find_gauge_for_key(&self.gauge_shortcuts, k).map(str::to_owned)
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        i.events.iter().find_map(|ev| {
                            if let egui::Event::Text(txt) = ev {
                                find_gauge_for_shortcut_char(&self.gauge_shortcuts, txt)
                                    .map(str::to_owned)
                            } else {
                                None
                            }
                        })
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
        if no_mods && ctx.input(|i| i.key_pressed(Key::H)) {
            self.spotlight_selected = !self.spotlight_selected;
        }
        if no_mods && ctx.input(|i| i.key_pressed(Key::T)) {
            self.show_text_with_gauge = !self.show_text_with_gauge;
        }
        if no_mods && ctx.input(|i| i.key_pressed(Key::F)) {
            self.focus_selected_item_force_zoom();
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
                if self.right_panel_tab == RightPanelTab::Numbering {
                    self.delete_selected_numbering_item();
                } else if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.selected_count() > 0)
                {
                    self.delete_selected_immediately();
                } else if let Some(excl_id) = self.selected_exclusion_id {
                    let pidx = self.session.as_ref().map_or(0, |s| s.current_page_idx);
                    self.remove_exclusion_by_id(pidx, excl_id);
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
            } else if no_mods && ctx.input(|i| i.key_pressed(Key::N) || i.key_pressed(Key::Space)) {
                self.jump_next_needs_review();
            } else if ctx.input(|i| i.key_pressed(Key::Enter)) {
                self.canvas_badge_menu = None;
                if let Some(session) = self.session.as_mut() {
                    let ids = session.selected_ids_sorted();
                    let page_idx = session.current_page_idx;
                    if ids.len() > 1 {
                        let changed =
                            session.set_items_status(page_idx, &ids, InspectionStatus::Confirmed);
                        self.status_message = format!("선택 {changed}건 확정 완료");
                    } else if let Some(item_id) = ids.first().copied() {
                        self.status_message = if session.set_item_status(
                            page_idx,
                            item_id,
                            InspectionStatus::Confirmed,
                        ) {
                            format!("항목 #{item_id} 확정 완료")
                        } else {
                            "변경 없음 · 계측기 배정과 보호 기준을 확인하세요.".into()
                        };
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

    fn render_top_menu_bar(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        let busy = self.is_busy();
        let has_session = self.session.is_some();
        let is_marked = self.session.as_ref().is_some_and(|s| s.is_marked);
        let can_remark = self
            .session
            .as_ref()
            .is_some_and(|s| s.has_clean_base_images);
        let can_undo = self.session.as_ref().is_some_and(|s| s.can_undo());
        let has_selection = self
            .session
            .as_ref()
            .is_some_and(|s| s.selected_count() > 0);
        let next_review_available = self
            .session
            .as_ref()
            .is_some_and(|s| s.next_needs_review().is_some());

        let mut act_open_doc = false;
        let mut act_open_json = false;
        let mut act_export = false;
        let mut act_print = false;
        let mut act_quit = false;
        let mut act_undo = false;
        let mut act_delete = false;
        let mut act_clear_sel = false;
        let mut act_confirm_page = false;
        let mut act_confirm_all = false;
        let mut act_start_mark = false;
        let mut act_next_review = false;
        let mut act_pick_rules = false;
        let mut act_reapply_rules = false;
        let mut act_open_logs = false;
        let mut act_open_settings: Option<SettingsTab> = None;
        let mut act_toggle_theme = false;
        let mut act_open_help: Option<HelpTab> = None;
        let mut act_open_about = false;
        let mut act_open_update = false;

        let bar_frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::symmetric(8, 3))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::ZERO);

        egui::Panel::top("top_menu_bar")
            .frame(bar_frame)
            .show(ui, |ui| {
                MenuBar::new().ui(ui, |ui| {
                    ui.menu_button("파일(F)", |ui| {
                        if ui
                            .add_enabled(!busy, Button::new("도면 열기...").shortcut_text("Ctrl+O"))
                            .clicked()
                        {
                            act_open_doc = true;
                        }
                        if ui
                            .add_enabled(!busy, Button::new("검토 결과 열기 (.json)..."))
                            .clicked()
                        {
                            act_open_json = true;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                !busy && is_marked,
                                Button::new("결과 내보내기...").shortcut_text("Ctrl+S"),
                            )
                            .clicked()
                        {
                            act_export = true;
                        }
                        if ui
                            .add_enabled(
                                !busy && has_session,
                                Button::new("인쇄...").shortcut_text("Ctrl+P"),
                            )
                            .clicked()
                        {
                            act_print = true;
                        }
                        ui.separator();
                        if ui
                            .add(Button::new("끝내기").shortcut_text("Alt+F4"))
                            .clicked()
                        {
                            act_quit = true;
                        }
                    });

                    ui.menu_button("편집(E)", |ui| {
                        if ui
                            .add_enabled(
                                !busy && can_undo,
                                Button::new("실행 취소").shortcut_text("Ctrl+Z"),
                            )
                            .clicked()
                        {
                            act_undo = true;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                !busy && has_selection,
                                Button::new("선택 마킹 삭제").shortcut_text("Del"),
                            )
                            .clicked()
                        {
                            act_delete = true;
                        }
                        if ui
                            .add_enabled(
                                !busy && has_selection,
                                Button::new("선택 해제").shortcut_text("Esc"),
                            )
                            .clicked()
                        {
                            act_clear_sel = true;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(!busy && is_marked, Button::new("현재 쪽 Auto 일괄 확정"))
                            .clicked()
                        {
                            act_confirm_page = true;
                        }
                        if ui
                            .add_enabled(!busy && is_marked, Button::new("전체 쪽 Auto 일괄 확정"))
                            .clicked()
                        {
                            act_confirm_all = true;
                        }
                    });

                    ui.menu_button("보기(V)", |ui| {
                        if ui
                            .add_enabled(has_session, Button::new("확대").shortcut_text("+"))
                            .clicked()
                        {
                            self.zoom = step_zoom_10pct(self.zoom, 1);
                        }
                        if ui
                            .add_enabled(has_session, Button::new("축소").shortcut_text("-"))
                            .clicked()
                        {
                            self.zoom = step_zoom_10pct(self.zoom, -1);
                        }
                        if ui
                            .add_enabled(has_session, Button::new("화면 맞춤").shortcut_text("0"))
                            .clicked()
                        {
                            self.fit_next_frame = true;
                        }
                        if ui
                            .add_enabled(
                                has_selection,
                                Button::new("선택 치수 확대").shortcut_text("F"),
                            )
                            .clicked()
                        {
                            self.focus_selected_item_force_zoom();
                        }
                        ui.separator();
                        ui.checkbox(&mut self.auto_zoom_on_select, "우측 목록 선택 시 자동 확대");
                        ui.checkbox(&mut self.show_overlay, "계측기 마킹 표시 (O)");
                        let mut outline_only = self.badge_outline_only;
                        if ui
                            .checkbox(&mut outline_only, "계측기 배경 없이 테두리만 표시")
                            .changed()
                        {
                            self.set_badge_outline_only(outline_only);
                        }
                        ui.checkbox(&mut self.spotlight_selected, "선택 치수 집중 강조 (H)");
                        ui.checkbox(&mut self.show_text_with_gauge, "배지에 원문 함께 표시 (T)");
                        ui.checkbox(&mut self.show_loupe_preview, "확대 미리보기 표시");
                        ui.checkbox(&mut self.enable_marking_animation, "실시간 스캔 애니메이션");
                        ui.separator();
                        ui.checkbox(&mut self.show_right_panel, "우측 치수 패널 표시");
                        let theme_menu_label = match self.theme_mode {
                            ThemeMode::Light => "다크 테마로 전환",
                            ThemeMode::Dark => "라이트 테마로 전환",
                        };
                        if ui.button(theme_menu_label).clicked() {
                            act_toggle_theme = true;
                        }
                    });

                    ui.menu_button("도구(T)", |ui| {
                        let mark_label = if is_marked {
                            "다시 마킹"
                        } else {
                            "계측기 마킹 시작"
                        };
                        if ui
                            .add_enabled(
                                !busy && can_remark,
                                Button::new(mark_label).shortcut_text("F5"),
                            )
                            .clicked()
                        {
                            act_start_mark = true;
                        }
                        if ui
                            .add_enabled(
                                !busy && next_review_available,
                                Button::new("다음 검토 항목 이동").shortcut_text("N"),
                            )
                            .clicked()
                        {
                            act_next_review = true;
                        }
                        ui.separator();
                        if ui.button("판정 규칙 파일 변경...").clicked() {
                            act_pick_rules = true;
                        }
                        if ui.button("판정 규칙 다시 적용").clicked() {
                            act_reapply_rules = true;
                        }
                        if ui.button("진단 로그 폴더 열기").clicked() {
                            act_open_logs = true;
                        }
                    });

                    ui.menu_button("설정(S)", |ui| {
                        if ui
                            .add(Button::new("환경 설정...").shortcut_text("Ctrl+,"))
                            .clicked()
                        {
                            act_open_settings = Some(SettingsTab::Rules);
                        }
                        if ui.button("판정 규칙 편집...").clicked() {
                            act_open_settings = Some(SettingsTab::Rules);
                        }
                        if ui.button("자가 학습 설정...").clicked() {
                            act_open_settings = Some(SettingsTab::Learning);
                        }
                        if ui.button("계측기 단축키 설정...").clicked() {
                            act_open_settings = Some(SettingsTab::Shortcuts);
                        }
                        if ui.button("화면 · 마킹 옵션...").clicked() {
                            act_open_settings = Some(SettingsTab::Display);
                        }
                        ui.separator();
                        if ui.button("다른 규칙 YAML 불러오기...").clicked() {
                            act_pick_rules = true;
                        }
                    });

                    let help_label = if self.update.available_release().is_some() {
                        RichText::new("도움말(H) ●").strong().color(UPDATE_ALERT_BG)
                    } else {
                        RichText::new("도움말(H)")
                    };
                    ui.menu_button(help_label, |ui| {
                        if ui
                            .add(Button::new("처음 사용 가이드...").shortcut_text("F1"))
                            .on_hover_text("처음 사용자용 4단계 작업 흐름과 자주 묻는 질문 보기")
                            .clicked()
                        {
                            act_open_help = Some(HelpTab::QuickStart);
                        }
                        if ui
                            .button("화면 · 기능 설명...")
                            .on_hover_text(
                                "상단 보기 토글, 확대, 미인식 영역, 인쇄, 넘버링 기능 설명",
                            )
                            .clicked()
                        {
                            act_open_help = Some(HelpTab::Features);
                        }
                        if ui
                            .button("계측기 · 상태 안내...")
                            .on_hover_text("6종 계측기 기준과 자동/검토필요/확정 상태 의미 보기")
                            .clicked()
                        {
                            act_open_help = Some(HelpTab::GaugesAndStatus);
                        }
                        if ui
                            .button("단축키 안내...")
                            .on_hover_text("전체 키보드·마우스 단축키 및 계측기 단축키 보기")
                            .clicked()
                        {
                            act_open_help = Some(HelpTab::Shortcuts);
                        }
                        ui.separator();
                        let update_btn_text = if let Some(rel) = self.update.available_release() {
                            RichText::new(format!("● 업데이트 있음 (v{})...", rel.version))
                                .strong()
                                .color(UPDATE_ALERT_BG)
                        } else {
                            RichText::new("업데이트 확인...")
                        };
                        if ui.button(update_btn_text).clicked() {
                            act_open_update = true;
                        }
                        if ui.button("MetroMark AI 정보...").clicked() {
                            act_open_about = true;
                        }
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.update.render_menu_bar_controls(ui, pal);
                        let panel_label = if self.show_right_panel {
                            "치수 패널 숨기기"
                        } else {
                            "치수 패널 표시"
                        };
                        if ui.small_button(panel_label).clicked() {
                            self.show_right_panel = !self.show_right_panel;
                        }
                        let theme_label = match self.theme_mode {
                            ThemeMode::Light => "다크",
                            ThemeMode::Dark => "라이트",
                        };
                        if ui.small_button(theme_label).clicked() {
                            act_toggle_theme = true;
                        }
                    });
                });
            });

        if act_open_doc {
            self.pick_and_open_drawing(ui.ctx());
        } else if act_open_json {
            self.pick_and_open_json(ui.ctx());
        } else if act_export {
            self.pick_and_export();
        } else if act_print {
            self.open_print_modal();
        } else if act_quit {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        } else if act_undo {
            self.undo_last_action();
        } else if act_delete {
            self.delete_selected_immediately();
        } else if act_clear_sel && let Some(session) = self.session.as_mut() {
            session.clear_selection();
            self.canvas_badge_menu = None;
            self.draft_key = None;
            self.loupe_cache = None;
        } else if act_confirm_page && let Some(session) = self.session.as_mut() {
            let n = session.confirm_current_page_auto();
            self.status_message = format!("현재 페이지 Auto {n}건 확정");
        } else if act_confirm_all && let Some(session) = self.session.as_mut() {
            let n = session.confirm_all_auto();
            self.status_message = format!("전체 페이지 Auto {n}건 확정");
        } else if act_start_mark {
            self.start_marking(ui.ctx());
        } else if act_next_review {
            self.jump_next_needs_review();
        } else if act_pick_rules {
            self.pick_and_load_rules();
        } else if act_reapply_rules {
            let current = self.rules_path.clone();
            self.reload_rules_from_path(current);
        } else if act_open_logs {
            if let Err(err) = open_directory_in_explorer(&self.log_dir) {
                self.set_error(err);
            }
        } else if let Some(tab) = act_open_settings {
            self.open_settings_modal(tab);
        } else if act_toggle_theme {
            self.toggle_theme(ui.ctx());
        } else if let Some(help_tab) = act_open_help {
            self.open_help_modal(help_tab);
        } else if act_open_update {
            self.update.open_modal();
        } else if act_open_about {
            self.show_about_modal = true;
        }
    }

    fn render_top_toolbar(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        let busy = self.is_busy();
        let (has_session, is_marked, can_remark, can_undo, page_idx, total_pages) = self
            .session
            .as_ref()
            .map_or((false, false, false, false, 0, 1), |s| {
                (
                    true,
                    s.is_marked,
                    s.has_clean_base_images,
                    s.can_undo(),
                    s.current_page_idx,
                    s.document.pages.len().max(1),
                )
            });

        let mut act_open = false;
        let mut act_export = false;
        let mut act_print = false;
        let mut act_mark = false;
        let mut act_undo = false;
        let mut page_delta: Option<isize> = None;
        let mut open_settings = false;
        let mut open_help = false;

        let toolbar_frame = Frame::NONE
            .fill(pal.card_bg)
            .inner_margin(Margin::symmetric(8, 4))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::ZERO);

        egui::Panel::top("top_toolbar")
            .frame(toolbar_frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    if ui
                        .add_enabled(!busy, Button::new("열기"))
                        .on_hover_text(
                            "도면 파일(TIFF·PDF·PNG·JPG·EXR) 열기 (Ctrl+O)\n탐색기에서 창으로 파일을 끌어다 놓아도 열립니다.",
                        )
                        .clicked()
                    {
                        act_open = true;
                    }
                    if ui
                        .add_enabled(!busy && is_marked, Button::new("내보내기"))
                        .on_hover_text(
                            "검토·확정한 결과를 오버레이 PNG · CSV 검사표 · results.json으로 저장 (Ctrl+S)",
                        )
                        .clicked()
                    {
                        act_export = true;
                    }
                    if ui
                        .add_enabled(!busy && has_session, Button::new("인쇄"))
                        .on_hover_text(
                            "인쇄 창 열기 (Ctrl+P)\n인쇄 전용 배지 크기(기본 200%, 50~500%)와 테두리 전용 모드를 설정해 출력합니다.",
                        )
                        .clicked()
                    {
                        act_print = true;
                    }

                    ui.separator();

                    if let Some(load) = self.pending_load.as_ref() {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!("불러오는 중: {}", load.target_name)).size(12.0),
                        );
                    } else if let Some(job) = self.pending_marking.as_ref() {
                        ui.spinner();
                        let denom = job.total_pages.max(1) as f32;
                        let page_frac = if job.page_total > 0 {
                            0.15 + 0.85 * (job.page_processed as f32 / job.page_total as f32)
                        } else {
                            0.08
                        };
                        let ratio =
                            ((job.completed_pages as f32 + page_frac) / denom).clamp(0.05, 1.0);
                        let bar_text = if job.page_total > 0 {
                            format!(
                                "{}/{}쪽 · {}/{}",
                                job.completed_pages + 1,
                                job.total_pages,
                                job.page_processed,
                                job.page_total
                            )
                        } else {
                            format!("{}/{}쪽", job.completed_pages, job.total_pages)
                        };
                        ui.add(
                            ProgressBar::new(ratio)
                                .desired_width(150.0)
                                .desired_height(16.0)
                                .fill(pal.accent)
                                .text(bar_text),
                        );
                        ui.label(RichText::new(&job.stage_text).size(11.5).color(pal.muted));
                    } else if has_session && !is_marked {
                        let btn =
                            Button::new(RichText::new("마킹 시작").strong().color(pal.accent_text))
                                .fill(pal.accent);
                        if ui
                            .add_enabled(can_remark, btn)
                            .on_hover_text(
                                "사내 PC 오프라인 OCR로 치수를 자동 판독하고 YAML 기준서에 따라 계측기를 배정합니다 (F5)",
                            )
                            .clicked()
                        {
                            act_mark = true;
                        }
                    } else {
                        let btn = Button::new(if is_marked {
                            "다시 마킹"
                        } else {
                            "마킹 시작"
                        });
                        if ui
                            .add_enabled(has_session && can_remark, btn)
                            .on_hover_text(
                                "현재 판정 규칙 및 미인식 제외 영역을 반영해 다시 마킹합니다 (F5)",
                            )
                            .clicked()
                        {
                            act_mark = true;
                        }
                    }

                    ui.separator();

                    if ui
                        .add_enabled(!busy && can_undo, Button::new("되돌리기"))
                        .on_hover_text("마지막 마킹 수정·삭제 작업을 되돌립니다 (Ctrl+Z)")
                        .clicked()
                    {
                        act_undo = true;
                    }

                    if has_session {
                        ui.separator();
                        if ui
                            .add_enabled(page_idx > 0, Button::new("<"))
                            .on_hover_text("이전 페이지")
                            .clicked()
                        {
                            page_delta = Some(-1);
                        }
                        ui.label(
                            RichText::new(format!("{}/{}쪽", page_idx + 1, total_pages))
                                .monospace()
                                .size(11.5),
                        );
                        if ui
                            .add_enabled(page_idx + 1 < total_pages, Button::new(">"))
                            .on_hover_text("다음 페이지")
                            .clicked()
                        {
                            page_delta = Some(1);
                        }

                        ui.separator();
                        if ui.small_button("−").on_hover_text("축소 (-)").clicked() {
                            self.zoom = step_zoom_10pct(self.zoom, -1);
                        }
                        ui.label(
                            RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                .monospace()
                                .size(11.5),
                        );
                        if ui.small_button("+").on_hover_text("확대 (+)").clicked() {
                            self.zoom = step_zoom_10pct(self.zoom, 1);
                        }
                        if ui
                            .small_button("맞춤")
                            .on_hover_text("화면 맞춤 (0)")
                            .clicked()
                        {
                            self.fit_next_frame = true;
                        }
                        ui.label(RichText::new("휠").size(11.0).color(pal.muted))
                            .on_hover_text(format!(
                                "마우스 휠 한 칸당 확대/축소 비율 (1~50%, 기본 {:.0}%)",
                                self.default_wheel_zoom_step_pct
                            ));
                        ui.add(
                            DragValue::new(&mut self.wheel_zoom_step_pct)
                                .range(1.0..=MAX_WHEEL_ZOOM_STEP_PCT)
                                .speed(0.5)
                                .fixed_decimals(0)
                                .suffix("%"),
                        );
                        self.wheel_zoom_step_pct =
                            self.wheel_zoom_step_pct.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT);
                        ui.label(RichText::new("선택확대").size(11.0).color(pal.muted))
                            .on_hover_text(format!(
                                "우측 목록에서 치수 선택 시 도면·계측기가 확대되는 배율 ({MIN_FOCUS_ZOOM_PCT:.0}~{MAX_FOCUS_ZOOM_PCT:.0}%, 기본 {:.0}%)",
                                self.default_focus_zoom_pct
                            ));
                        let prev_focus_pct = self.focus_zoom_pct;
                        ui.add(
                            DragValue::new(&mut self.focus_zoom_pct)
                                .range(MIN_FOCUS_ZOOM_PCT..=MAX_FOCUS_ZOOM_PCT)
                                .speed(2.0)
                                .fixed_decimals(0)
                                .suffix("%"),
                        );
                        self.focus_zoom_pct = self
                            .focus_zoom_pct
                            .clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT);
                        if (self.focus_zoom_pct - prev_focus_pct).abs() > 0.1 {
                            self.loupe_cache = None;
                            if self.auto_zoom_on_select
                                && self.session.as_ref().and_then(|s| s.selected_item()).is_some()
                            {
                                self.focus_selected_item();
                            }
                        }
                        ui.label(RichText::new("마킹크기").size(11.0).color(pal.muted))
                            .on_hover_text(format!(
                                "도면 위 계측기 마킹/배지/지시선 크기 (50~250%, 기본 {:.0}%)",
                                self.default_marking_scale * 100.0
                            ));
                        let mut marking_pct = self.marking_scale * 100.0;
                        ui.add(
                            DragValue::new(&mut marking_pct)
                                .range((MIN_MARKING_SCALE * 100.0)..=(MAX_MARKING_SCALE * 100.0))
                                .speed(1.0)
                                .fixed_decimals(0)
                                .suffix("%"),
                        );
                        self.marking_scale =
                            (marking_pct / 100.0).clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE);

                        ui.separator();
                        for (flag, label, tip) in [
                            (
                                self.show_overlay,
                                "마킹",
                                "도면 위 계측기 배지와 지시선을 보이거나 숨깁니다 (O)\n원도면 선·글자만 깨끗하게 볼 때 끄세요.",
                            ),
                            (
                                self.badge_outline_only,
                                "테두리",
                                "계측기 배지의 배경 색상을 빼고 색상 테두리·글자만 표시합니다.\n복잡한 도면선 가림을 줄일 때 유용하며 인쇄·저장에도 공통 반영됩니다.",
                            ),
                            (
                                self.show_text_with_gauge,
                                "원문",
                                "계측기 이름 옆에 OCR이 읽은 치수 원문을 함께 표시합니다 (T)\n예: V.C | 25±0.1",
                            ),
                            (
                                self.spotlight_selected,
                                "집중",
                                "선택한 치수와 배지만 밝게 남기고 주변 도면을 어둡게 처리합니다 (H)\n대형 도면에서 현재 검토 위치를 한눈에 찾을 때 사용하세요.",
                            ),
                        ] {
                            let btn = Button::new(RichText::new(label).size(11.5).color(if flag {
                                pal.accent
                            } else {
                                pal.text
                            }))
                            .fill(if flag {
                                pal.accent_bg
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(Stroke::new(1.0, if flag { pal.accent } else { pal.border }));
                            if ui.add(btn).on_hover_text(tip).clicked() {
                                match label {
                                    "마킹" => self.show_overlay = !self.show_overlay,
                                    "테두리" => {
                                        self.set_badge_outline_only(!self.badge_outline_only);
                                    }
                                    "원문" => {
                                        self.show_text_with_gauge = !self.show_text_with_gauge
                                    }
                                    "집중" => self.spotlight_selected = !self.spotlight_selected,
                                    _ => {}
                                }
                            }
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button("설정")
                            .on_hover_text(
                                "판정 규칙(YAML), 자가 학습, 계측기 단축키, 화면·마킹 옵션, 진단 로그 열기 (Ctrl+,)",
                            )
                            .clicked()
                        {
                            open_settings = true;
                        }
                        let help_btn = Button::new(
                            RichText::new("? 도움말").strong().size(11.5).color(pal.accent),
                        )
                        .fill(pal.accent_bg)
                        .stroke(Stroke::new(1.0, pal.accent));
                        if ui
                            .add(help_btn)
                            .on_hover_text(
                                "처음 사용 가이드 · 화면/기능 설명 · 계측기 기준 · 단축키 보기 (F1)",
                            )
                            .clicked()
                        {
                            open_help = true;
                        }
                        self.update.render_toolbar_badge(ui);
                    });
                });
            });

        if act_open {
            self.pick_and_open_drawing(ui.ctx());
        } else if act_export {
            self.pick_and_export();
        } else if act_print {
            self.open_print_modal();
        } else if act_mark {
            self.start_marking(ui.ctx());
        } else if act_undo {
            self.undo_last_action();
        } else if let Some(delta) = page_delta
            && let Some(cur) = self.session.as_ref().map(|s| s.current_page_idx)
        {
            let target = (cur as isize + delta).max(0) as usize;
            self.switch_page(target);
        } else if open_settings {
            self.open_settings_modal(self.settings_tab);
        } else if open_help {
            self.open_help_modal(default_help_tab_for_state(has_session, is_marked));
        }
    }

    fn render_bottom_status_bar(&self, ui: &mut Ui) {
        let pal = self.palette();
        let (has_session, is_marked, needs_review, total_items) =
            self.session.as_ref().map_or((false, false, 0, 0), |s| {
                let c = s.summary_counts();
                (true, s.is_marked, c.needs_review, c.total)
            });
        let step_hint = workflow_step_hint(
            has_session,
            is_marked,
            needs_review,
            total_items,
            self.right_panel_tab,
        );
        let bar_frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::symmetric(10, 4))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::ZERO);

        egui::Panel::bottom("bottom_status_bar")
            .frame(bar_frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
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
                    ui.separator();
                    ui.label(
                        RichText::new(step_hint)
                            .strong()
                            .size(11.0)
                            .color(pal.accent),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.session.is_some() {
                            ui.label(
                                RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                    .monospace()
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                            ui.separator();
                            if let Some((cx, cy)) = self.hover_canvas_coords {
                                ui.label(
                                    RichText::new(format!("X: {cx}, Y: {cy}"))
                                        .monospace()
                                        .size(11.0)
                                        .color(pal.muted),
                                );
                                ui.separator();
                            }
                            if let Some(s) = self.session.as_ref() {
                                let name = file_label(Path::new(&s.document.source_file));
                                let total = s.document.pages.len().max(1);
                                ui.label(
                                    RichText::new(format!(
                                        "{name} · {}/{}쪽",
                                        s.current_page_idx + 1,
                                        total
                                    ))
                                    .size(11.0)
                                    .color(pal.muted),
                                );
                                ui.separator();
                            }
                        }
                        ui.label(RichText::new(ADVISORY_NOTICE).size(11.0).color(pal.review));
                    });
                });
            });
    }

    fn render_right_dimension_panel(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::same(10))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::ZERO);

        egui::Panel::right("right_dimension_panel")
            .resizable(true)
            .default_size(368.0)
            .min_size(310.0)
            .max_size(520.0)
            .frame(frame)
            .show(ui, |ui| {
                let page_count = self.session.as_ref().map_or(0, |s| s.document.pages.len());
                let cur_pidx = self.session.as_ref().map_or(0, |s| s.current_page_idx);
                let num_count = self.numbering_pages.get(&cur_pidx).map_or(0, Vec::len);
                let num_label = if num_count > 0 {
                    format!("넘버링 ({num_count})")
                } else {
                    "넘버링".to_owned()
                };
                let pages_label = if page_count > 0 {
                    format!("페이지 ({page_count})")
                } else {
                    "페이지".to_owned()
                };

                ui.columns(3, |cols| {
                    for (idx, (tab, label, tip)) in [
                        (
                            RightPanelTab::Dimensions,
                            "치수·계측기".to_owned(),
                            "인식된 치수 목록, 계측기 수정, 공통공차·미인식 제외 영역, 확대 미리보기",
                        ),
                        (
                            RightPanelTab::Numbering,
                            num_label,
                            "확정된 치수에 검사 번호(순번·그룹·색상·테두리)를 부여하고 내보냅니다",
                        ),
                        (
                            RightPanelTab::Pages,
                            pages_label,
                            "다중 페이지 도면의 썸네일과 페이지별 검토 진행률을 확인·전환합니다",
                        ),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let active = self.right_panel_tab == tab;
                        let resp = cols[idx]
                            .add(
                                Button::new(
                                    RichText::new(label).strong().size(12.0).color(if active {
                                        pal.text
                                    } else {
                                        pal.muted
                                    }),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::new(cols[idx].available_width(), 24.0)),
                            )
                            .on_hover_text(tip);
                        if active {
                            let r = resp.rect;
                            cols[idx].painter().line_segment(
                                [Pos2::new(r.min.x, r.max.y), Pos2::new(r.max.x, r.max.y)],
                                Stroke::new(2.0, pal.accent),
                            );
                        }
                        if resp.clicked() {
                            self.right_panel_tab = tab;
                            self.canvas_badge_menu = None;
                            self.exclusion_drag = None;
                            self.numbering_drag = None;
                        }
                    }
                });
                ui.separator();

                match self.right_panel_tab {
                    RightPanelTab::Dimensions => self.render_right_dimensions_tab(ui, pal),
                    RightPanelTab::Numbering => self.render_right_numbering_tab(ui, pal),
                    RightPanelTab::Pages => self.render_right_pages_tab(ui, pal),
                }
            });
    }

    fn render_right_dimensions_tab(&mut self, ui: &mut Ui, pal: Palette) {
        self.render_general_tolerance_strip(ui, pal);
        self.render_exclusion_zones_card(ui, pal);
        if let Some(session) = self.session.as_ref()
            && !session.has_clean_base_images
        {
            ui.label(
                RichText::new("참고: 원본 도면 없이 오버레이 PNG로 열림 (재마킹 비활성)")
                    .size(11.0)
                    .color(pal.danger),
            );
        }
        ui.separator();

        let Some((is_marked, counts, next_review_available, can_remark)) =
            self.session.as_ref().map(|s| {
                (
                    s.is_marked,
                    s.summary_counts(),
                    s.next_needs_review().is_some(),
                    s.has_clean_base_images,
                )
            })
        else {
            self.hovered_list_item_id = None;
            ui.add_space(10.0);
            Frame::NONE
                .fill(pal.surface_subtle)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("1단계 · 도면 파일을 열어 시작하세요")
                            .strong()
                            .size(13.0)
                            .color(pal.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "상단 '열기(Ctrl+O)'를 누르거나 TIFF · PDF · 이미지 · results.json 파일을 화면으로 끌어다 놓으세요.",
                        )
                        .size(11.5)
                        .color(pal.muted),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("① 열기  →  ② 마킹 시작(F5)  →  ③ 검토·수정(N)  →  ④ 저장·인쇄")
                            .strong()
                            .size(11.0)
                            .color(pal.accent),
                    );
                    ui.add_space(8.0);
                    if ui
                        .button("? 처음 사용 가이드 열기 (F1)")
                        .on_hover_text("초보자용 4단계 안내, 화면 설명, 계측기 기준을 열어봅니다")
                        .clicked()
                    {
                        self.open_help_modal(HelpTab::QuickStart);
                    }
                });
            return;
        };

        if !is_marked && self.pending_marking.is_none() {
            self.hovered_list_item_id = None;
            ui.add_space(10.0);
            let mut open_guide = false;
            Frame::NONE
                .fill(pal.accent_bg)
                .stroke(Stroke::new(1.0, pal.accent))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("2단계 · 자동 계측기 마킹 대기 중")
                            .strong()
                            .size(13.0)
                            .color(pal.accent),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "필요하면 위의 '공통공차'나 '미인식 마킹 영역(표제란 제외)'을 먼저 정한 뒤 마킹을 시작하세요.",
                        )
                        .size(11.5)
                        .color(pal.text),
                    );
                    ui.add_space(8.0);
                    let btn = Button::new(
                        RichText::new("계측기 마킹 시작 (F5)")
                            .strong()
                            .color(pal.accent_text),
                    )
                    .fill(pal.accent)
                    .min_size(Vec2::new(ui.available_width(), 30.0));
                    if ui
                        .add_enabled(can_remark && !self.is_busy(), btn)
                        .on_hover_text(
                            "도면 치수를 오프라인 OCR로 읽고 YAML 기준서에 따라 계측기를 배정합니다",
                        )
                        .clicked()
                    {
                        self.start_marking(ui.ctx());
                    }
                    ui.add_space(6.0);
                    if ui
                        .button("? 화면 · 기능 설명 보기")
                        .on_hover_text("마킹/테두리/원문/집중 및 검토 방법 설명 보기")
                        .clicked()
                    {
                        open_guide = true;
                    }
                });
            if open_guide {
                self.open_help_modal(HelpTab::Features);
            }
            return;
        }

        // 1. Flat 4-column status filter strip + slim progress bar
        let current_filter = self
            .session
            .as_ref()
            .map_or(StatusFilter::All, |s| s.filter);
        let mut picked_filter = current_filter;
        ui.columns(4, |cols| {
            render_status_filter_tab(
                &mut cols[0],
                "전체",
                counts.total,
                pal.text,
                current_filter == StatusFilter::All,
                pal,
                || picked_filter = StatusFilter::All,
            );
            render_status_filter_tab(
                &mut cols[1],
                "검토",
                counts.needs_review,
                pal.review,
                current_filter == StatusFilter::NeedsReview,
                pal,
                || picked_filter = StatusFilter::NeedsReview,
            );
            render_status_filter_tab(
                &mut cols[2],
                "자동",
                counts.auto,
                pal.auto,
                current_filter == StatusFilter::Auto,
                pal,
                || picked_filter = StatusFilter::Auto,
            );
            render_status_filter_tab(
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

        ui.add_space(4.0);
        let ratio = if counts.total > 0 {
            counts.confirmed as f32 / counts.total as f32
        } else {
            0.0
        };
        ui.add(
            ProgressBar::new(ratio)
                .desired_height(6.0)
                .fill(pal.confirmed)
                .corner_radius(CornerRadius::same(2)),
        );
        ui.label(
            RichText::new(format!(
                "확정 {:.0}% ({}/{})",
                ratio * 100.0,
                counts.confirmed,
                counts.total
            ))
            .size(11.0)
            .color(pal.muted),
        );

        ui.add_space(4.0);

        // 2. Search + batch actions
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 28.0, 24.0],
                TextEdit::singleline(&mut self.search_query)
                    .hint_text("원문, 계측기, 메모, #ID 검색..."),
            );
            if ui.button("×").on_hover_text("검색 지우기").clicked() {
                self.search_query.clear();
            }
        });

        ui.horizontal(|ui| {
            let next_btn = Button::new(RichText::new("다음 검토 (N)").size(11.5).color(
                if next_review_available {
                    pal.review
                } else {
                    pal.muted
                },
            ))
            .fill(if next_review_available {
                pal.review_bg
            } else {
                pal.surface_subtle
            })
            .stroke(Stroke::new(
                1.0,
                if next_review_available {
                    pal.review
                } else {
                    pal.border
                },
            ));
            if ui
                .add_enabled(next_review_available, next_btn)
                .on_hover_text("다음 NeedsReview 항목으로 이동 (N 또는 Space)")
                .clicked()
            {
                self.jump_next_needs_review();
            }

            if let Some(session) = self.session.as_mut() {
                if ui
                    .small_button("쪽 확정")
                    .on_hover_text(
                        "현재 페이지의 '자동(Auto)' 항목을 한 번에 확정(Confirmed) 처리합니다.\n'검토 필요(NeedsReview)' 항목은 안전을 위해 유지됩니다.",
                    )
                    .clicked()
                {
                    let n = session.confirm_current_page_auto();
                    self.status_message = format!("현재 페이지 Auto {n}건 확정");
                }
                if ui
                    .small_button("전체 확정")
                    .on_hover_text(
                        "모든 페이지의 '자동(Auto)' 항목을 일괄 확정 처리합니다.\n'검토 필요' 항목은 직접 확인 후 확정하세요.",
                    )
                    .clicked()
                {
                    let n = session.confirm_all_auto();
                    self.status_message = format!("전체 페이지 Auto {n}건 확정");
                }
            }
        });

        ui.separator();

        self.render_gauge_visibility_strip(ui, pal);
        ui.separator();

        // 3. Flat tabular list
        let now = ui.ctx().input(|i| i.time);
        let ctrl_click = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let hidden = &self.hidden_gauges;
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
                .filter(|it| gauge_is_visible(hidden, it.gauge.as_deref()))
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
        let list_h = (ui.available_height() * 0.42).clamp(130.0, 290.0);

        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::ZERO)
            .show(ui, |ui| {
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

                            let mut header_rect_opt = None;
                            let show_inline_menu = is_sel
                                && (primary_selected_id == Some(row.id) || selected_set.len() == 1);
                            ui.push_id(row.id, |ui| {
                                Frame::NONE
                                    .fill(bg)
                                    .inner_margin(Margin::symmetric(6, 4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        let header_resp = ui
                                            .horizontal(|ui| {
                                                let (bar_rect, _) = ui.allocate_exact_size(
                                                    Vec2::new(3.0, 18.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().rect_filled(bar_rect, 0.0, fg);

                                                ui.label(
                                                    RichText::new(format!("#{}", row.id))
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(pal.muted),
                                                );
                                                ui.label(
                                                    RichText::new(&row.raw).strong().size(12.5),
                                                );

                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if let Some(conf) = row.min_conf {
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{:.0}%",
                                                                    conf * 100.0
                                                                ))
                                                                .size(10.5)
                                                                .color(pal.muted),
                                                            );
                                                        }
                                                        let gauge_label = row
                                                            .gauge
                                                            .as_deref()
                                                            .unwrap_or("미할당");
                                                        let chip_text = if row.manual {
                                                            format!("{gauge_label}*")
                                                        } else {
                                                            gauge_label.to_owned()
                                                        };
                                                        let chip_fill =
                                                            pal.gauge_color(row.gauge.as_deref());
                                                        Frame::NONE
                                                            .fill(chip_fill)
                                                            .corner_radius(CornerRadius::same(2))
                                                            .inner_margin(Margin::symmetric(5, 1))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new(chip_text)
                                                                        .strong()
                                                                        .size(11.0)
                                                                        .color(Color32::WHITE),
                                                                );
                                                            });
                                                    },
                                                );
                                            })
                                            .response;
                                        header_rect_opt = Some(header_resp.rect);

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
                                                            Vec2::new(68.0, 19.0),
                                                            Button::new(
                                                                RichText::new("되돌리기")
                                                                    .strong()
                                                                    .size(10.5)
                                                                    .color(pal.review),
                                                            )
                                                            .fill(pal.review_bg)
                                                            .stroke(Stroke::new(1.0, pal.review)),
                                                        )
                                                        .on_hover_text(
                                                            "확정 상태를 되돌려 다시 편집합니다",
                                                        )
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
                                                if let Some(picked) = self
                                                    .render_uniform_gauge_buttons(
                                                        ui,
                                                        &inline_gauges,
                                                        sel_label,
                                                        18.0,
                                                        pal,
                                                    )
                                                {
                                                    inline_picked_gauge = Some(picked);
                                                }
                                                ui.add_space(2.0);
                                                ui.horizontal(|ui| {
                                                    let action_w = 52.0_f32;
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

                                let row_rect = ui.min_rect();
                                let bottom_y = ui.cursor().top();
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(row_rect.min.x, bottom_y),
                                        Pos2::new(row_rect.max.x, bottom_y),
                                    ],
                                    Stroke::new(1.0, pal.border),
                                );

                                if let Some(hrect) = header_rect_opt {
                                    let interact = ui.interact(
                                        hrect,
                                        ui.scope_id().with(("dim_row_click", row.id)),
                                        Sense::click(),
                                    );
                                    if interact.hovered() {
                                        new_hover = Some(row.id);
                                    }
                                    if interact.clicked() {
                                        clicked_row_id = Some(row.id);
                                    }
                                    if primary_selected_id == Some(row.id)
                                        && self.scroll_list_to_selected
                                    {
                                        interact.scroll_to_me(Some(Align::Center));
                                        self.scroll_list_to_selected = false;
                                    }
                                }
                            });
                        }
                        if list_rows.is_empty() {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("조건에 맞는 치수 항목이 없습니다.")
                                    .size(12.0)
                                    .color(pal.muted),
                            );
                        }
                    });
            });

        self.hovered_list_item_id = new_hover;
        if new_hover != prev_hover {
            ui.ctx().request_repaint();
        }

        if let Some(new_gauge) = inline_picked_gauge {
            self.canvas_badge_menu = None;
            self.apply_gauge_to_selected(new_gauge);
        }
        if inline_confirm && let Some(session) = self.session.as_mut() {
            self.canvas_badge_menu = None;
            let ids = session.selected_ids_sorted();
            let pidx = session.current_page_idx;
            let changed = session.set_items_status(pidx, &ids, InspectionStatus::Confirmed);
            self.status_message = if ids.len() > 1 {
                format!("선택 {changed}건 확정 완료")
            } else if let Some(first_id) = ids.first().copied() {
                format!("항목 #{first_id} 확정 완료")
            } else {
                String::new()
            };
        } else if inline_unconfirm && let Some(session) = self.session.as_mut() {
            self.canvas_badge_menu = None;
            let ids = session.selected_ids_sorted();
            let pidx = session.current_page_idx;
            let reverted = session.unconfirm_items(pidx, &ids);
            self.status_message = if ids.len() > 1 {
                format!("선택 {reverted}건 확정을 되돌렸습니다.")
            } else if let Some(first_id) = ids.first().copied() {
                format!("항목 #{first_id} 확정을 되돌렸습니다.")
            } else {
                String::new()
            };
        }
        if inline_delete {
            self.delete_selected_immediately();
        } else if inline_clear && let Some(session) = self.session.as_mut() {
            session.clear_selection();
            self.canvas_badge_menu = None;
            self.draft_key = None;
            self.loupe_cache = None;
        }

        if let Some(clicked_id) = clicked_row_id
            && let Some(session) = self.session.as_mut()
        {
            self.canvas_badge_menu = None;
            if ctrl_click {
                session.toggle_item_selection(clicked_id);
            } else {
                session.select_single_item(Some(clicked_id));
            }
            self.draft_key = None;
            self.focus_selected_item();
        }

        self.sync_drafts();
        ui.separator();

        // 4. Selected Item Editor + Embedded Magnifier Loupe
        self.render_selected_item_editor(ui, page_idx, pal);
    }

    fn render_gauge_visibility_strip(&mut self, ui: &mut Ui, pal: Palette) {
        let now = ui.ctx().input(|i| i.time);
        let counts = self
            .session
            .as_ref()
            .and_then(|s| {
                let pidx = s.current_page_idx;
                s.current_page().map(|page| {
                    count_gauges_from_iter(
                        page.items
                            .iter()
                            .filter(|it| {
                                live_reveal_progress(&self.item_arrivals, pidx, it.id, now)
                                    .is_some()
                            })
                            .map(|it| it.gauge.as_deref()),
                    )
                })
            })
            .unwrap_or_default();

        let keys = self.gauge_filter_keys();
        let page_total: usize = counts.values().sum();
        let visible_total: usize = counts
            .iter()
            .filter(|(g, _)| self.is_gauge_visible(g.as_deref()))
            .map(|(_, c)| *c)
            .sum();
        let filtering = !self.hidden_gauges.is_empty();

        ui.horizontal(|ui| {
            ui.label(RichText::new("표시 계측기").strong().size(13.0))
                .on_hover_text(
                    "체크한 계측기만 도면과 치수 목록에 표시합니다.\n특정 계측기(예: M.M, 3차원)만 골라 집중 검토할 때 유용합니다.",
                );
            ui.label(
                RichText::new(format!("{visible_total}/{page_total}개"))
                    .monospace()
                    .strong()
                    .size(12.0)
                    .color(if filtering { pal.accent } else { pal.muted }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        Button::new(RichText::new("해제").size(12.0))
                            .min_size(Vec2::new(42.0, 24.0)),
                    )
                    .clicked()
                {
                    for k in &keys {
                        self.hidden_gauges.insert(k.clone());
                    }
                    self.canvas_badge_menu = None;
                }
                if ui
                    .add_enabled(
                        filtering,
                        Button::new(RichText::new("전체").size(12.0))
                            .min_size(Vec2::new(42.0, 24.0)),
                    )
                    .clicked()
                {
                    self.hidden_gauges.clear();
                }
            });
        });
        ui.add_space(4.0);

        for pair in keys.chunks(2) {
            ui.columns(2, |cols| {
                for (col_idx, key) in pair.iter().enumerate() {
                    let cell_ui = &mut cols[col_idx];
                    let count = counts.get(key).copied().unwrap_or(0);
                    let mut visible = !self.hidden_gauges.contains(key);
                    let g_color = pal.gauge_color(key.as_deref());
                    let label = key.as_deref().unwrap_or("미할당");
                    let bg = if visible {
                        pal.card_bg
                    } else {
                        pal.surface_subtle
                    };
                    let border = if visible { g_color } else { pal.border };

                    let toggled = Frame::NONE
                        .fill(bg)
                        .stroke(Stroke::new(1.0, border))
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(cell_ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_min_height(22.0);
                            ui.spacing_mut().icon_width = 16.0;
                            ui.spacing_mut().icon_width_inner = 10.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let cb_resp = ui.checkbox(&mut visible, "");
                                let (swatch, _) =
                                    ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                                ui.painter()
                                    .rect_filled(swatch, CornerRadius::same(2), g_color);
                                let lbl_resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(label)
                                            .strong()
                                            .size(13.0)
                                            .color(if visible { pal.text } else { pal.muted }),
                                    )
                                    .sense(Sense::click()),
                                );
                                let cnt_clicked = ui
                                    .with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{count}개"))
                                                    .monospace()
                                                    .strong()
                                                    .size(12.5)
                                                    .color(if visible && count > 0 {
                                                        g_color
                                                    } else {
                                                        pal.muted
                                                    }),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .clicked()
                                    })
                                    .inner;
                                if lbl_resp.clicked() || cnt_clicked {
                                    visible = !visible;
                                    true
                                } else {
                                    cb_resp.changed()
                                }
                            })
                            .inner
                        })
                        .inner;

                    if toggled {
                        if visible {
                            self.hidden_gauges.remove(key);
                        } else {
                            self.hidden_gauges.insert(key.clone());
                            if let Some((menu_page, menu_id)) = self.canvas_badge_menu
                                && !self.is_item_gauge_visible(menu_page, menu_id)
                            {
                                self.canvas_badge_menu = None;
                            }
                        }
                    }
                }
            });
            ui.add_space(3.0);
        }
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
                                Vec2::new(96.0, 21.0),
                                Button::new(
                                    RichText::new(format!("되돌리기 ({}건)", selected_ids.len()))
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
                let changed =
                    session.set_items_status(page_idx, &selected_ids, InspectionStatus::Confirmed);
                self.status_message = format!("선택 {changed}건 확정 완료");
            } else if request_unconfirm && let Some(session) = self.session.as_mut() {
                let reverted = session.unconfirm_items(page_idx, &selected_ids);
                self.status_message = format!("선택 {reverted}건 확정을 되돌렸습니다.");
            } else if request_del {
                self.delete_selected_immediately();
            } else if request_clear && let Some(session) = self.session.as_mut() {
                session.clear_selection();
                self.canvas_badge_menu = None;
                self.draft_key = None;
                self.loupe_cache = None;
            }
            return;
        }

        let Some(item) = item else {
            ui.label(
                RichText::new(
                    "목록이나 도면에서 치수를 선택해 편집하세요. (Ctrl+드래그 다중 선택, Alt+드래그 수동 추가)",
                )
                .size(11.5)
                .color(pal.muted),
            );
            return;
        };

        let item_id = item.id;
        let bbox = finite_bbox(&item.polygon);
        if self.show_loupe_preview
            && let Some(bbox_coords) = bbox
        {
            let range_key = self.focus_zoom_pct.round() as u32;
            let key = (page_idx, item_id, range_key);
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
                let loupe_scale = (DEFAULT_FOCUS_ZOOM_PCT / self.focus_zoom_pct).clamp(0.45, 3.5);
                let crop = build_loupe_crop_with_range(&raw_img, bbox_coords, 360, 86, loupe_scale);
                let handle = ui.ctx().load_texture(
                    format!("fastocr-loupe-{page_idx}-{item_id}-{range_key}"),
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
        let mut submit_feedback = false;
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
                                        .on_hover_text(
                                            "선택된 마킹 즉시 삭제 (Del / Backspace · Ctrl+Z 복구)",
                                        )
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
                                    .on_hover_text(format!(
                                        "도면에서 이 치수와 계측기를 중앙 확대 (확대 배율 {:.0}%)",
                                        self.focus_zoom_pct
                                    ))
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
                                if let Some(raw) = &item.ocr_source {
                                    ui.label("보정 전 OCR");
                                    ui.label(raw);
                                    ui.end_row();
                                }
                                ui.label(
                                    RichText::new(if item.ocr_source.is_some() {
                                        "보정값"
                                    } else {
                                        "원문"
                                    })
                                    .size(11.5)
                                    .color(pal.muted),
                                );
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

                                ui.label(RichText::new("판정 근거").size(11.5).color(pal.muted));
                                ui.label(
                                    RichText::new(matched_by_korean(item.matched_by))
                                        .size(11.5)
                                        .color(if item.matched_by == MatchedBy::LearnedFeedback {
                                            pal.accent
                                        } else {
                                            pal.text
                                        }),
                                );
                                ui.label("");
                                ui.label("");
                                ui.end_row();
                            });

                        if item
                            .review_reasons
                            .contains(&DecisionReason::LearningSuggestion)
                            && let Some(hint) = self.learning_store.predict(
                                &parse_dimension(
                                    item.raw_text.as_deref(),
                                    item.detection_confidence,
                                    item.recognition_confidence,
                                ),
                                &RuleContext::default(),
                                item.auto_gauge.as_deref(),
                                item.applied_tolerance_plus_minus,
                            )
                        {
                            ui.label(format!(
                                "미승인 후보 {} · {}건 · {:.0}%",
                                hint.gauge,
                                hint.support,
                                hint.confidence * 100.0
                            ));
                        }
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
                            if self.learning_store.config.enabled
                                && item.manual_override
                                && item.review_reasons.is_empty()
                                && item.tolerance.is_none()
                                && ui.button("확정값을 학습 후보로 등록").clicked()
                            {
                                submit_feedback = true;
                            }
                            if ui
                                .add_sized(
                                    Vec2::new(78.0, 21.0),
                                    Button::new(
                                        RichText::new("되돌리기")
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

        if submit_feedback {
            self.submit_feedback(page_idx, item_id);
        }
        if let Some(session) = self.session.as_mut() {
            if unconfirm_requested {
                session.unconfirm_item(page_idx, item_id);
                self.status_message = format!("항목 #{item_id} 확정을 되돌렸습니다.");
            }
            if reset_requested {
                session.reset_item_to_auto(page_idx, item_id);
                self.draft_key = None;
            }
            if let Some(st) = next_status
                && !session.set_item_status(page_idx, item_id, st)
            {
                self.status_message =
                    "변경 없음 · 보호 치수는 유효한 배정과 개별 확인이 필요합니다.".into();
            }
            if note_changed {
                session.set_item_note(page_idx, item_id, Some(self.note_draft.clone()));
            }
        }
        if let Some(new_gauge) = clicked_gauge {
            self.apply_gauge_to_selected(new_gauge);
        } else if apply_custom_gauge {
            let custom = self.custom_gauge_draft.clone();
            self.apply_gauge_to_selected(Some(custom));
        }
        if focus_requested {
            self.focus_selected_item_force_zoom();
        }
        if delete_requested {
            self.delete_selected_immediately();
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

    fn add_exclusion_rect(&mut self, page_idx: usize, norm: (f32, f32, f32, f32)) {
        let Some(raw) = self
            .session
            .as_ref()
            .and_then(|s| s.raw_pages.get(page_idx))
        else {
            return;
        };
        let (w, h) = (
            raw.raw_image.width().max(1) as f32,
            raw.raw_image.height().max(1) as f32,
        );
        let id = self.next_exclusion_id;
        self.next_exclusion_id += 1;
        let rect = UserExclusionRect::from_norm(id, norm, w, h);
        self.user_exclusions.entry(page_idx).or_default().push(rect);
        self.selected_exclusion_id = Some(id);
        self.show_exclusion_zones = true;
        self.status_message =
            format!("미인식 영역 #{id} 추가 — 도면에서 모서리/변/내부를 드래그해 조정하세요.");
    }

    fn remove_exclusion_by_id(&mut self, page_idx: usize, excl_id: usize) {
        if let Some(list) = self.user_exclusions.get_mut(&page_idx) {
            list.retain(|r| r.id != excl_id);
        }
        if self.selected_exclusion_id == Some(excl_id) {
            self.selected_exclusion_id = None;
        }
        self.exclusion_drag = None;
        self.status_message = format!("미인식 영역 #{excl_id} 삭제됨");
    }

    fn save_default_exclusion_rect(
        &mut self,
        norm: Option<(f32, f32, f32, f32)>,
        auto_apply: bool,
    ) {
        let path = gui_settings_path(&self.rules_path);
        match save_default_exclusion(&path, norm, auto_apply) {
            Ok(()) => {
                self.default_exclusion_norm = norm;
                self.auto_apply_default_exclusion = auto_apply;
                self.last_error = None;
                self.status_message = match norm {
                    Some(_) => format!(
                        "기본 미인식 영역 저장 완료 (도면 열기 시 자동 배치: {})",
                        if auto_apply { "켜짐" } else { "꺼짐" }
                    ),
                    None => "기본 미인식 영역 설정을 해제했습니다.".to_owned(),
                };
            }
            Err(err) => self.set_error(err),
        }
    }

    fn render_exclusion_zones_card(&mut self, ui: &mut Ui, pal: Palette) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let page_idx = session.current_page_idx;
        let is_marked = session.is_marked;
        let (img_w, img_h) = session.raw_pages.get(page_idx).map_or((1.0, 1.0), |p| {
            (
                p.raw_image.width().max(1) as f32,
                p.raw_image.height().max(1) as f32,
            )
        });
        let count = self.user_exclusions.get(&page_idx).map_or(0, Vec::len);
        let mut add_norm: Option<(f32, f32, f32, f32)> = None;
        let mut remove_id: Option<usize> = None;
        let mut clear_all = false;
        let mut apply_remove_items = false;
        let mut save_default: Option<(Option<F32Rect>, bool)> = None;

        ui.collapsing(
            RichText::new(format!("미인식 마킹 영역 ({count})")).size(11.5),
            |ui| {
                ui.label(
                    RichText::new(
                        "도면의 표제란·주기란 등 OCR 인식에서 제외할 사각형을 지정합니다. 도면 위 사각형 변·모서리를 드래그해 조절하세요.",
                    )
                    .size(10.5)
                    .color(pal.muted),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .small_button("+ 영역 추가")
                        .on_hover_text("현재 페이지에 OCR 제외 사각형을 추가합니다")
                        .clicked()
                    {
                        add_norm = Some(
                            self.default_exclusion_norm
                                .unwrap_or((0.68, 0.72, 0.98, 0.98)),
                        );
                    }
                    if ui
                        .small_button("표제란(우하)")
                        .on_hover_text("도면 오른쪽 아래 표제란 영역 프리셋을 추가합니다")
                        .clicked()
                    {
                        add_norm = Some((0.64, 0.74, 0.99, 0.99));
                    }
                    if ui
                        .small_button("주기란(우상)")
                        .on_hover_text("도면 오른쪽 위 주기란(노트) 영역 프리셋을 추가합니다")
                        .clicked()
                    {
                        add_norm = Some((0.68, 0.04, 0.99, 0.34));
                    }
                    ui.checkbox(&mut self.show_exclusion_zones, "표시")
                        .on_hover_text("도면 위에 제외 영역 테두리를 표시하거나 숨깁니다");
                });
                if count > 0 {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(is_marked, Button::new("영역 내 마킹 제거").small())
                            .on_hover_text(
                                "이미 마킹된 항목 중 현재 제외 영역 안에 들어온 항목을 즉시 제거합니다",
                            )
                            .clicked()
                        {
                            apply_remove_items = true;
                        }
                        if ui.small_button("전체 삭제").clicked() {
                            clear_all = true;
                        }
                    });
                }
                let zones_snapshot = self
                    .user_exclusions
                    .get(&page_idx)
                    .cloned()
                    .unwrap_or_default();
                for z in &zones_snapshot {
                    let is_sel = self.selected_exclusion_id == Some(z.id);
                    ui.horizontal(|ui| {
                        let label = format!("영역 #{} ({:.0}×{:.0})", z.id, z.width(), z.height());
                        if ui
                            .selectable_label(is_sel, RichText::new(label).size(11.0))
                            .clicked()
                        {
                            self.selected_exclusion_id = Some(z.id);
                        }
                        if ui.small_button("×").on_hover_text("영역 삭제").clicked() {
                            remove_id = Some(z.id);
                        }
                    });
                }
                if let Some(sel_id) = self.selected_exclusion_id
                    && let Some(list) = self.user_exclusions.get_mut(&page_idx)
                    && let Some(rect) = list.iter_mut().find(|r| r.id == sel_id)
                {
                    let mut x = rect.x0.min(rect.x1);
                    let mut y = rect.y0.min(rect.y1);
                    let mut w = rect.width().max(8.0);
                    let mut h = rect.height().max(8.0);
                    let mut changed = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("X").size(10.5).color(pal.muted));
                        changed |= ui
                            .add(
                                DragValue::new(&mut x)
                                    .range(0.0..=img_w)
                                    .speed(4.0)
                                    .fixed_decimals(0),
                            )
                            .changed();
                        ui.label(RichText::new("Y").size(10.5).color(pal.muted));
                        changed |= ui
                            .add(
                                DragValue::new(&mut y)
                                    .range(0.0..=img_h)
                                    .speed(4.0)
                                    .fixed_decimals(0),
                            )
                            .changed();
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("W").size(10.5).color(pal.muted));
                        changed |= ui
                            .add(
                                DragValue::new(&mut w)
                                    .range(8.0..=img_w)
                                    .speed(4.0)
                                    .fixed_decimals(0),
                            )
                            .changed();
                        ui.label(RichText::new("H").size(10.5).color(pal.muted));
                        changed |= ui
                            .add(
                                DragValue::new(&mut h)
                                    .range(8.0..=img_h)
                                    .speed(4.0)
                                    .fixed_decimals(0),
                            )
                            .changed();
                    });
                    if changed {
                        w = w.clamp(8.0, img_w);
                        h = h.clamp(8.0, img_h);
                        x = x.clamp(0.0, (img_w - w).max(0.0));
                        y = y.clamp(0.0, (img_h - h).max(0.0));
                        rect.x0 = x;
                        rect.y0 = y;
                        rect.x1 = x + w;
                        rect.y1 = y + h;
                    }
                    let cur_norm = rect.to_norm(img_w, img_h);
                    ui.horizontal(|ui| {
                        if ui.small_button("기본 위치/크기 저장").clicked() {
                            save_default =
                                Some((Some(cur_norm), self.auto_apply_default_exclusion));
                        }
                        let mut auto_flag = self.auto_apply_default_exclusion;
                        if ui.checkbox(&mut auto_flag, "열기 시 자동 배치").changed() {
                            save_default =
                                Some((self.default_exclusion_norm.or(Some(cur_norm)), auto_flag));
                        }
                    });
                } else if self.default_exclusion_norm.is_some() {
                    let mut auto_flag = self.auto_apply_default_exclusion;
                    if ui
                        .checkbox(&mut auto_flag, "도면 열기 시 기본 영역 자동 배치")
                        .changed()
                    {
                        save_default = Some((self.default_exclusion_norm, auto_flag));
                    }
                }
            },
        );
        ui.separator();

        if let Some(norm) = add_norm {
            self.add_exclusion_rect(page_idx, norm);
        }
        if let Some(rid) = remove_id {
            self.remove_exclusion_by_id(page_idx, rid);
        }
        if clear_all {
            self.user_exclusions.remove(&page_idx);
            self.selected_exclusion_id = None;
            self.exclusion_drag = None;
            self.status_message = "현재 페이지 미인식 영역을 모두 삭제했습니다.".to_owned();
        }
        if apply_remove_items {
            let zones: Vec<ExclusionZone> = self
                .user_exclusions
                .get(&page_idx)
                .map(|list| list.iter().map(|r| r.to_exclusion_zone()).collect())
                .unwrap_or_default();
            if let Some(session) = self.session.as_mut() {
                let removed = session.remove_items_in_zones(page_idx, &zones);
                self.loupe_cache = None;
                self.draft_key = None;
                self.status_message = format!("미인식 영역 내 마킹 {removed}건 제거 완료");
            }
        }
        if let Some((norm, auto_flag)) = save_default {
            self.save_default_exclusion_rect(norm, auto_flag);
        }
    }

    fn push_numbering_undo(&mut self, page_idx: usize) {
        let snap = self
            .numbering_pages
            .get(&page_idx)
            .cloned()
            .unwrap_or_default();
        self.numbering_undo.push((page_idx, snap));
        if self.numbering_undo.len() > 50 {
            self.numbering_undo.remove(0);
        }
    }

    fn undo_numbering_action(&mut self) {
        let Some((pidx, prev)) = self.numbering_undo.pop() else {
            self.status_message = "되돌릴 넘버링 작업이 없습니다.".to_owned();
            return;
        };
        self.numbering_pages.insert(pidx, prev);
        self.selected_numbering_id = None;
        self.checked_numbering_ids.clear();
        self.numbering_drag = None;
        self.numbering_validation_banner = None;
        self.status_message = format!("{}쪽 넘버링 직전 상태로 되돌렸습니다.", pidx + 1);
    }

    fn delete_selected_numbering_item(&mut self) {
        let Some(sel_id) = self.selected_numbering_id else {
            return;
        };
        let pidx = self.session.as_ref().map_or(0, |s| s.current_page_idx);
        self.push_numbering_undo(pidx);
        if let Some(list) = self.numbering_pages.get_mut(&pidx) {
            list.retain(|it| it.id != sel_id);
        }
        self.checked_numbering_ids.remove(&sel_id);
        self.selected_numbering_id = None;
        self.numbering_drag = None;
        self.status_message = format!("넘버링 항목 #{sel_id} 삭제됨 (Ctrl+Z 복구)");
    }

    fn convert_gauge_boxes_to_cleared_numbering(&mut self) {
        let mut converted_pages: Vec<(usize, Vec<NumberingItem>)> = Vec::new();
        {
            let Some(session) = self.session.as_ref() else {
                return;
            };
            let page_count = session.document.pages.len();
            for pidx in 0..page_count {
                let Some(page) = session.document.pages.get(pidx) else {
                    continue;
                };
                let mut items = Vec::with_capacity(page.items.len());
                for item in &page.items {
                    if !self.is_gauge_visible(item.gauge.as_deref()) {
                        continue;
                    }
                    let (box_rect, anchor) =
                        if let Some(&(br, anc)) = self.last_placed_badges.get(&(pidx, item.id)) {
                            (br, Some(anc))
                        } else if let Some((x0, y0, x1, y1)) = finite_bbox(&item.polygon) {
                            let bh = (y1 - y0).max(28.0);
                            let bw = (x1 - x0).clamp(52.0, 180.0);
                            let bx0 = x0;
                            let by1 = (y0 - 4.0).max(bh);
                            let by0 = (by1 - bh).max(0.0);
                            (
                                (bx0, by0, bx0 + bw, by0 + bh),
                                Some(((x0 + x1) * 0.5, (y0 + y1) * 0.5)),
                            )
                        } else {
                            continue;
                        };
                    let cx = (box_rect.0 + box_rect.2) * 0.5;
                    let cy = (box_rect.1 + box_rect.3) * 0.5;
                    let id = self.next_numbering_id;
                    self.next_numbering_id += 1;
                    items.push(NumberingItem {
                        id,
                        x: cx,
                        y: cy,
                        box_rect: Some(box_rect),
                        anchor,
                        number: None,
                        style: NumberingStyle::BoxedTransparent,
                        custom_color: None,
                        group: None,
                    });
                }
                if !items.is_empty() {
                    converted_pages.push((pidx, items));
                }
            }
        }
        let mut total_converted = 0usize;
        for (pidx, items) in converted_pages {
            total_converted += items.len();
            self.push_numbering_undo(pidx);
            self.numbering_pages.insert(pidx, items);
        }
        self.selected_numbering_id = None;
        self.checked_numbering_ids.clear();
        self.canvas_badge_menu = None;
        self.numbering_validation_banner = None;
        self.right_panel_tab = RightPanelTab::Numbering;
        self.status_message = format!(
            "계측기 칸 {total_converted}건을 투명 배경 · 검은 테두리 빈 칸으로 변환했습니다. '빈 칸 순차 생성' 또는 Shift+클릭으로 번호를 채우세요."
        );
    }

    fn save_numbering_style_default(&mut self, font_size: f32, color: [u8; 3]) {
        let clamped = font_size.clamp(8.0, 72.0);
        let path = gui_settings_path(&self.rules_path);
        match save_numbering_style(&path, clamped, color) {
            Ok(()) => {
                self.numbering_font_size = clamped;
                self.numbering_color = color;
                self.last_error = None;
                self.status_message = format!("넘버링 기본 스타일 저장 완료 (크기 {clamped:.0})");
            }
            Err(err) => self.set_error(err),
        }
    }

    fn pick_and_export_numbering(&mut self) -> bool {
        let Some(out_dir) = FileDialog::new().pick_folder() else {
            return false;
        };
        let font = match self.ensure_render_font() {
            Ok(face) => face.clone(),
            Err(msg) => {
                self.set_error(msg);
                return false;
            }
        };
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        if let Err(err) = fs::create_dir_all(&out_dir) {
            self.set_error(format!("저장 폴더 생성 실패: {err}"));
            return false;
        }
        let mut csv_pages = Vec::new();
        let mut saved_pages = 0usize;
        for (pidx, raw) in session.raw_pages.iter().enumerate() {
            let items = self.numbering_pages.get(&pidx).cloned().unwrap_or_default();
            if items.is_empty() {
                continue;
            }
            let report = verify_numbering(&items, self.numbering_start_num);
            let dup_set: HashSet<u32> = report.duplicates.iter().copied().collect();
            let overlay_items: Vec<_> = items
                .iter()
                .map(|it| {
                    let is_dup = it.number.is_some_and(|n| dup_set.contains(&n));
                    let eff_rgb =
                        resolve_numbering_color(it, &self.numbering_groups, self.numbering_color);
                    let border_rgb = if self.numbering_border_match_text {
                        eff_rgb
                    } else {
                        self.numbering_border_color
                    };
                    it.to_overlay_item(is_dup, eff_rgb, border_rgb)
                })
                .collect();
            let img_h = raw.raw_image.height().max(1) as f32;
            let opts = fastocr_render::NumberingRenderOptions {
                font_size_px: numbering_image_font_px(self.numbering_font_size, img_h),
                text_rgb: self.numbering_color,
                border_rgb: self.numbering_border_color,
            };
            let rendered = render_numbering_overlay(&raw.raw_image, &overlay_items, &font, &opts);
            let img_path = out_dir.join(format!("numbering-page-{:04}.png", raw.page));
            if let Err(err) = rendered.save_with_format(&img_path, ImageFormat::Png) {
                self.set_error(format!("넘버링 PNG 저장 실패: {err}"));
                return false;
            }
            csv_pages.push((raw.page, overlay_items));
            saved_pages += 1;
        }
        if saved_pages == 0 {
            self.set_error("저장할 넘버링 항목이 없습니다.".to_owned());
            return false;
        }
        let csv_path = out_dir.join("numbering.csv");
        if let Err(err) = write_numbering_csv_file(&csv_path, &csv_pages) {
            self.set_error(format!("넘버링 CSV 저장 실패: {err}"));
            return false;
        }
        self.last_error = None;
        self.status_message = format!(
            "넘버링 저장 완료: {} ({saved_pages}쪽 PNG + numbering.csv)",
            out_dir.display()
        );
        true
    }

    fn render_right_numbering_tab(&mut self, ui: &mut Ui, pal: Palette) {
        self.hovered_list_item_id = None;
        let Some(page_idx) = self.session.as_ref().map(|s| s.current_page_idx) else {
            ui.label(
                RichText::new("먼저 도면을 여세요.")
                    .size(12.0)
                    .color(pal.muted),
            );
            return;
        };

        Frame::NONE
            .fill(pal.accent_bg)
            .stroke(Stroke::new(1.0, pal.accent))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "Shift+클릭: 배경 없는 숫자 생성 · 드래그: 이동 · Del: 삭제 · Ctrl+Z: 되돌리기",
                    )
                    .size(11.0)
                    .color(pal.text),
                );
            });
        ui.add_space(6.0);

        // Keep only IDs that still exist on the current page.
        if let Some(list) = self.numbering_pages.get(&page_idx) {
            let valid: HashSet<usize> = list.iter().map(|it| it.id).collect();
            self.checked_numbering_ids.retain(|id| valid.contains(id));
        } else {
            self.checked_numbering_ids.clear();
        }

        let current_items = self
            .numbering_pages
            .get(&page_idx)
            .cloned()
            .unwrap_or_default();
        let validation = verify_numbering(&current_items, self.numbering_start_num);
        let dup_set: HashSet<u32> = validation.duplicates.iter().copied().collect();
        let target_ids: HashSet<usize> = if !self.checked_numbering_ids.is_empty() {
            self.checked_numbering_ids.clone()
        } else if let Some(sel_id) = self.selected_numbering_id {
            [sel_id].into_iter().collect()
        } else {
            current_items.iter().map(|it| it.id).collect()
        };
        let target_label = if !self.checked_numbering_ids.is_empty() {
            format!("대상: 체크 {}건", self.checked_numbering_ids.len())
        } else if let Some(sel_id) = self.selected_numbering_id {
            let num_txt = current_items
                .iter()
                .find(|it| it.id == sel_id)
                .and_then(|it| it.number)
                .map_or_else(|| "빈칸".to_owned(), |n| format!("#{n}"));
            format!("대상: 선택 {num_txt}")
        } else {
            format!("대상: 전체 {}건", current_items.len())
        };

        let mut focus_item_id: Option<usize> = None;
        let mut del_id: Option<usize> = None;
        let mut delete_checked = false;
        let mut edit_num: Option<(usize, Option<u32>)> = None;
        let mut edit_item_color: Option<(usize, Option<[u8; 3]>)> = None;
        let mut apply_batch_color: Option<Option<[u8; 3]>> = None;
        let mut apply_batch_group: Option<Option<String>> = None;
        let mut apply_batch_style: Option<NumberingStyle> = None;
        let mut check_group_members: Option<String> = None;
        let mut delete_group_name: Option<String> = None;
        let mut add_group: Option<(String, [u8; 3])> = None;

        let scroll_max_h = (ui.available_height() - 40.0).max(160.0);
        ScrollArea::vertical()
            .id_salt("numbering_tab_scroll")
            .max_height(scroll_max_h)
            .show(ui, |ui| {
                Frame::NONE
                    .fill(pal.accent_bg)
                    .stroke(Stroke::new(1.0, pal.accent))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(
                                "Shift+클릭: 번호 생성 · Ctrl+클릭: 체크 토글 · 드래그: 이동 · Del: 삭제 · Ctrl+Z: 복구",
                            )
                            .size(10.5)
                            .color(pal.text),
                        );
                    });
                ui.add_space(6.0);

                // 5. Polished Sequential Generation Card (2x2 uniform grid)
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("순차 생성").strong().size(12.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new("좌상단 → 최근접")
                                        .size(10.5)
                                        .color(pal.muted),
                                );
                            });
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("시작").size(11.0).color(pal.muted));
                            let prev_start = self.numbering_start_num;
                            ui.add(
                                DragValue::new(&mut self.numbering_start_num)
                                    .range(1..=9999)
                                    .speed(0.2),
                            );
                            if self.numbering_start_num != prev_start
                                && self
                                    .numbering_pages
                                    .get(&page_idx)
                                    .is_none_or(Vec::is_empty)
                            {
                                self.numbering_next_num = self.numbering_start_num;
                            }
                            ui.add_space(8.0);
                            ui.label(RichText::new("다음").size(11.0).color(pal.muted));
                            ui.add(
                                DragValue::new(&mut self.numbering_next_num)
                                    .range(1..=9999)
                                    .speed(0.2),
                            );
                            if ui
                                .small_button("↺")
                                .on_hover_text("다음 번호를 시작 번호로 맞춤")
                                .clicked()
                            {
                                self.numbering_next_num = self.numbering_start_num;
                            }
                        });
                        ui.add_space(6.0);
                        let has_gauge_items = self.session.as_ref().is_some_and(|s| s.is_marked);
                        let gap = 6.0_f32;
                        let col_w = ((ui.available_width() - gap) * 0.5).max(90.0);
                        let btn_h = 26.0_f32;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            if ui
                                .add_sized(
                                    Vec2::new(col_w, btn_h),
                                    Button::new(
                                        RichText::new("빈 칸 순차 채우기")
                                            .strong()
                                            .size(11.0)
                                            .color(pal.accent_text),
                                    )
                                    .fill(pal.accent),
                                )
                                .on_hover_text("좌/상단부터 가장 가까운 빈 칸 순서대로 번호 채우기")
                                .clicked()
                            {
                                self.push_numbering_undo(page_idx);
                                let start = self.numbering_start_num;
                                let list = self.numbering_pages.entry(page_idx).or_default();
                                if let Some(last) =
                                    assign_sequential_nearest_from_top_left(list, start, true)
                                {
                                    self.numbering_next_num = last.saturating_add(1);
                                    self.status_message =
                                        format!("좌/상단 기준 빈 칸 순차 생성 완료 ({start}~{last})");
                                } else {
                                    self.status_message = "채울 빈 칸이 없습니다.".to_owned();
                                }
                            }
                            if ui
                                .add_sized(
                                    Vec2::new(col_w, btn_h),
                                    Button::new(
                                        RichText::new("전체 재번호")
                                            .strong()
                                            .size(11.0)
                                            .color(pal.text),
                                    )
                                    .fill(pal.surface_subtle)
                                    .stroke(Stroke::new(1.0, pal.border)),
                                )
                                .on_hover_text(
                                    "모든 넘버링 항목을 좌/상단부터 시작 번호로 다시 부여",
                                )
                                .clicked()
                            {
                                self.push_numbering_undo(page_idx);
                                let start = self.numbering_start_num;
                                let list = self.numbering_pages.entry(page_idx).or_default();
                                if let Some(last) =
                                    assign_sequential_nearest_from_top_left(list, start, false)
                                {
                                    self.numbering_next_num = last.saturating_add(1);
                                    self.status_message =
                                        format!("전체 재번호 완료 ({start}~{last})");
                                }
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            if ui
                                .add_enabled(
                                    has_gauge_items,
                                    Button::new(RichText::new("계측기 칸 가져오기").size(11.0))
                                        .min_size(Vec2::new(col_w, btn_h))
                                        .fill(pal.surface_subtle)
                                        .stroke(Stroke::new(1.0, pal.border)),
                                )
                                .on_hover_text("계측기 마킹을 비워 투명 테두리 빈 칸으로 변환")
                                .clicked()
                            {
                                self.convert_gauge_boxes_to_cleared_numbering();
                            }
                            if ui
                                .add_sized(
                                    Vec2::new(col_w, btn_h),
                                    Button::new(
                                        RichText::new("전체 초기화")
                                            .size(11.0)
                                            .color(pal.danger),
                                    )
                                    .fill(pal.card_bg)
                                    .stroke(Stroke::new(1.0, pal.danger)),
                                )
                                .clicked()
                            {
                                self.push_numbering_undo(page_idx);
                                self.numbering_pages.remove(&page_idx);
                                self.selected_numbering_id = None;
                                self.checked_numbering_ids.clear();
                                self.numbering_next_num = self.numbering_start_num;
                                self.numbering_validation_banner = None;
                                self.status_message =
                                    "현재 페이지 넘버링을 모두 지웠습니다.".to_owned();
                            }
                        });
                    });
                ui.add_space(6.0);

                // 6. Font & Border Style Card
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("폰트 · 테두리").strong().size(12.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("기본값 저장").clicked() {
                                    let fs = self.numbering_font_size;
                                    let col = self.numbering_color;
                                    self.save_numbering_style_default(fs, col);
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("크기").size(11.0).color(pal.muted));
                            ui.add(
                                Slider::new(&mut self.numbering_font_size, 8.0..=72.0)
                                    .step_by(1.0)
                                    .fixed_decimals(0),
                            );
                            ui.add(
                                DragValue::new(&mut self.numbering_font_size)
                                    .range(8.0..=72.0)
                                    .speed(0.5)
                                    .fixed_decimals(0),
                            );
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("기본색").size(11.0).color(pal.muted));
                            for (name, rgb) in NUMBERING_COLOR_PRESETS {
                                let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                let active = self.numbering_color == rgb;
                                let btn =
                                    Button::new(RichText::new(name).size(10.0).color(Color32::WHITE))
                                        .fill(c)
                                        .stroke(if active {
                                            Stroke::new(2.0, pal.selected)
                                        } else {
                                            Stroke::NONE
                                        });
                                if ui.add(btn).clicked() {
                                    self.numbering_color = rgb;
                                }
                            }
                            ui.color_edit_button_srgb(&mut self.numbering_color);
                        });
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(2.0);
                        let gap = 4.0_f32;
                        let third_w = ((ui.available_width() - gap * 2.0) / 3.0).max(60.0);
                        ui.label(
                            RichText::new("Shift+클릭 생성 테두리")
                                .size(11.0)
                                .color(pal.muted),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (label, style) in [
                                ("없음", NumberingStyle::PlainNoBackground),
                                ("사각", NumberingStyle::BoxedTransparent),
                                ("원형", NumberingStyle::CircleTransparent),
                            ] {
                                let active = self.numbering_create_style == style;
                                let btn = Button::new(RichText::new(label).size(11.0).color(
                                    if active {
                                        pal.accent_text
                                    } else {
                                        pal.text
                                    },
                                ))
                                .fill(if active {
                                    pal.accent
                                } else {
                                    pal.surface_subtle
                                })
                                .stroke(Stroke::new(
                                    1.0,
                                    if active { pal.accent } else { pal.border },
                                ));
                                if ui.add_sized(Vec2::new(third_w, 22.0), btn).clicked() {
                                    self.numbering_create_style = style;
                                }
                            }
                        });
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("테두리 색상").size(11.0).color(pal.muted));
                            ui.add_enabled_ui(!self.numbering_border_match_text, |ui| {
                                ui.color_edit_button_srgb(&mut self.numbering_border_color);
                            });
                            ui.checkbox(&mut self.numbering_border_match_text, "글자색과 동일");
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("테두리 적용 ({target_label})"))
                                    .size(10.5)
                                    .color(pal.muted),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (label, style) in [
                                ("사각 테두리", NumberingStyle::BoxedTransparent),
                                ("원형 테두리", NumberingStyle::CircleTransparent),
                                ("테두리 제거", NumberingStyle::PlainNoBackground),
                            ] {
                                if ui
                                    .add_enabled(
                                        !target_ids.is_empty(),
                                        Button::new(RichText::new(label).size(10.5))
                                            .min_size(Vec2::new(third_w, 22.0)),
                                    )
                                    .clicked()
                                {
                                    apply_batch_style = Some(style);
                                }
                            }
                        });
                    });
                ui.add_space(6.0);

                // 4. Per-item Color Checkbox & Group Assignment Card
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("색상 · 그룹 지정").strong().size(12.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(&target_label).size(10.5).color(pal.muted),
                                );
                            });
                        });
                        ui.checkbox(
                            &mut self.numbering_per_item_color_enabled,
                            "숫자별 개별 색상 지정",
                        );
                        if self.numbering_per_item_color_enabled {
                            ui.horizontal_wrapped(|ui| {
                                for (name, rgb) in NUMBERING_COLOR_PRESETS {
                                    let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                    let active = self.numbering_item_color_draft == rgb;
                                    let btn = Button::new(
                                        RichText::new(name).size(10.0).color(Color32::WHITE),
                                    )
                                    .fill(c)
                                    .stroke(if active {
                                        Stroke::new(2.0, pal.selected)
                                    } else {
                                        Stroke::NONE
                                    });
                                    if ui.add(btn).clicked() {
                                        self.numbering_item_color_draft = rgb;
                                    }
                                }
                                ui.color_edit_button_srgb(&mut self.numbering_item_color_draft);
                            });
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        !target_ids.is_empty(),
                                        Button::new("개별색 적용").small(),
                                    )
                                    .clicked()
                                {
                                    apply_batch_color = Some(Some(self.numbering_item_color_draft));
                                }
                                if ui
                                    .add_enabled(
                                        !target_ids.is_empty(),
                                        Button::new("개별색 해제").small(),
                                    )
                                    .clicked()
                                {
                                    apply_batch_color = Some(None);
                                }
                            });
                        }

                        ui.add_space(3.0);
                        ui.separator();
                        ui.add_space(2.0);
                        ui.label(RichText::new("그룹").size(11.0).color(pal.muted));
                        let group_keys: Vec<(String, [u8; 3])> = self
                            .numbering_groups
                            .iter()
                            .map(|(k, &v)| (k.clone(), v))
                            .collect();
                        ui.horizontal_wrapped(|ui| {
                            let none_active = self.numbering_active_group.is_none();
                            if ui.selectable_label(none_active, "없음").clicked() {
                                self.numbering_active_group = None;
                            }
                            for (gname, grgb) in &group_keys {
                                let cnt = current_items
                                    .iter()
                                    .filter(|it| it.group.as_deref() == Some(gname.as_str()))
                                    .count();
                                let active =
                                    self.numbering_active_group.as_deref() == Some(gname.as_str());
                                let gc = Color32::from_rgb(grgb[0], grgb[1], grgb[2]);
                                let btn = Button::new(
                                    RichText::new(format!("{gname} ({cnt})"))
                                        .size(10.5)
                                        .color(if active { Color32::WHITE } else { gc }),
                                )
                                .fill(if active { gc } else { pal.surface_subtle })
                                .stroke(Stroke::new(if active { 1.8 } else { 1.0 }, gc));
                                if ui.add(btn).clicked() {
                                    self.numbering_active_group = Some(gname.clone());
                                }
                            }
                        });
                        if let Some(active_name) = self.numbering_active_group.clone() {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(rgb) = self.numbering_groups.get_mut(&active_name) {
                                    ui.label(RichText::new("그룹색").size(10.5).color(pal.muted));
                                    ui.color_edit_button_srgb(rgb);
                                }
                                if ui
                                    .add_enabled(
                                        !target_ids.is_empty(),
                                        Button::new("그룹 지정").small(),
                                    )
                                    .clicked()
                                {
                                    apply_batch_group = Some(Some(active_name.clone()));
                                }
                                if ui
                                    .add_enabled(
                                        !target_ids.is_empty(),
                                        Button::new("그룹 해제").small(),
                                    )
                                    .clicked()
                                {
                                    apply_batch_group = Some(None);
                                }
                                if ui.small_button("그룹 체크").clicked() {
                                    check_group_members = Some(active_name.clone());
                                }
                                if ui.small_button("그룹 삭제").clicked() {
                                    delete_group_name = Some(active_name.clone());
                                }
                            });
                            ui.checkbox(
                                &mut self.numbering_assign_group_on_create,
                                format!("Shift+클릭 시 '{active_name}' 자동 지정"),
                            );
                        } else if !target_ids.is_empty() && ui.small_button("선택 그룹 해제").clicked()
                        {
                            apply_batch_group = Some(None);
                        }
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(&mut self.numbering_new_group_name)
                                    .hint_text("새 그룹명...")
                                    .desired_width((ui.available_width() - 90.0).max(80.0)),
                            );
                            ui.color_edit_button_srgb(&mut self.numbering_new_group_color);
                            if ui.small_button("+ 추가").clicked() {
                                let trimmed = self.numbering_new_group_name.trim().to_owned();
                                if !trimmed.is_empty() {
                                    add_group = Some((trimmed, self.numbering_new_group_color));
                                }
                            }
                        });
                    });
                ui.add_space(6.0);

                // Verification panel (6-4, 6-6)
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "검증 ({}건 · 번호 {} / 빈 칸 {})",
                                    validation.total_items,
                                    validation.numbered_count,
                                    validation.empty_count
                                ))
                                .strong()
                                .size(12.0),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("번호 검증 실행").clicked() {
                                    self.numbering_validation_banner = Some(validation.clone());
                                    if validation.is_ok() && validation.total_items > 0 {
                                        self.status_message =
                                            "넘버링 검증 통과 — 중복·누락 없음".to_owned();
                                    } else {
                                        self.status_message = format!(
                                            "검증 결과: 중복 {}건, 빈 숫자 {}건, 미입력 칸 {}건",
                                            validation.duplicates.len(),
                                            validation.missing.len(),
                                            validation.empty_count
                                        );
                                    }
                                }
                            });
                        });
                        if validation.total_items == 0 {
                            ui.label(
                                RichText::new("아직 넘버링 항목이 없습니다.")
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                        } else if validation.is_ok() {
                            ui.label(
                                RichText::new("검증 통과 — 중복 및 중간 빈 숫자 없음")
                                    .strong()
                                    .size(11.5)
                                    .color(pal.confirmed),
                            );
                        } else {
                            if !validation.duplicates.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("중복:")
                                            .strong()
                                            .size(11.0)
                                            .color(pal.danger),
                                    );
                                    for &dup in &validation.duplicates {
                                        let btn = Button::new(
                                            RichText::new(format!("{dup}"))
                                                .strong()
                                                .size(11.0)
                                                .color(Color32::from_rgb(255, 235, 59)),
                                        )
                                        .fill(Color32::from_rgb(220, 38, 38));
                                        if ui
                                            .add(btn)
                                            .on_hover_text("클릭하여 중복 위치로 이동")
                                            .clicked()
                                        {
                                            focus_item_id = current_items
                                                .iter()
                                                .find(|it| it.number == Some(dup))
                                                .map(|it| it.id);
                                        }
                                    }
                                });
                            }
                            if !validation.missing.is_empty() {
                                let sample: Vec<String> = validation
                                    .missing
                                    .iter()
                                    .take(20)
                                    .map(u32::to_string)
                                    .collect();
                                let suffix = if validation.missing.len() > 20 {
                                    format!(" 외 {}개", validation.missing.len() - 20)
                                } else {
                                    String::new()
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "중간 빈 숫자: {}{suffix}",
                                        sample.join(", ")
                                    ))
                                    .size(11.0)
                                    .color(pal.review),
                                );
                            }
                            if validation.empty_count > 0 {
                                ui.label(
                                    RichText::new(format!(
                                        "미입력 빈 칸: {}개",
                                        validation.empty_count
                                    ))
                                    .size(11.0)
                                    .color(pal.review),
                                );
                            }
                        }
                    });
                ui.add_space(6.0);

                // Selection bar above numbering list
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!current_items.is_empty(), Button::new("전체 체크").small())
                        .clicked()
                    {
                        self.checked_numbering_ids = current_items.iter().map(|it| it.id).collect();
                    }
                    if ui
                        .add_enabled(
                            !self.checked_numbering_ids.is_empty(),
                            Button::new("체크 해제").small(),
                        )
                        .clicked()
                    {
                        self.checked_numbering_ids.clear();
                    }
                    if ui
                        .add_enabled(
                            !self.checked_numbering_ids.is_empty(),
                            Button::new(RichText::new("체크 삭제").color(pal.danger)).small(),
                        )
                        .clicked()
                    {
                        delete_checked = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("체크 {}건", self.checked_numbering_ids.len()))
                                .size(10.5)
                                .color(pal.muted),
                        );
                    });
                });
                ui.add_space(2.0);

                // Numbering list with checkbox, color swatch, inline color/group, edit & delete
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::ZERO)
                    .show(ui, |ui| {
                        for item in &current_items {
                            let is_sel = self.selected_numbering_id == Some(item.id);
                            let is_dup = item.number.is_some_and(|n| dup_set.contains(&n));
                            let eff_rgb = resolve_numbering_color(
                                item,
                                &self.numbering_groups,
                                self.numbering_color,
                            );
                            let eff_color = Color32::from_rgb(eff_rgb[0], eff_rgb[1], eff_rgb[2]);
                            let row_bg = if is_dup {
                                Color32::from_rgb(220, 38, 38)
                            } else if is_sel {
                                pal.accent_bg
                            } else {
                                pal.card_bg
                            };
                            let fg = if is_dup {
                                Color32::from_rgb(255, 235, 59)
                            } else {
                                pal.text
                            };
                            ui.push_id(("num_row", item.id), |ui| {
                                Frame::NONE
                                    .fill(row_bg)
                                    .inner_margin(Margin::symmetric(6, 3))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let mut checked =
                                                self.checked_numbering_ids.contains(&item.id);
                                            if ui.checkbox(&mut checked, "").changed() {
                                                if checked {
                                                    self.checked_numbering_ids.insert(item.id);
                                                } else {
                                                    self.checked_numbering_ids.remove(&item.id);
                                                }
                                            }
                                            let (dot_rect, _) = ui.allocate_exact_size(
                                                Vec2::new(10.0, 10.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().rect_filled(dot_rect, 2.0, eff_color);
                                            let tag = match item.style {
                                                NumberingStyle::BoxedTransparent => "사각",
                                                NumberingStyle::CircleTransparent => "원형",
                                                NumberingStyle::PlainNoBackground => "없음",
                                            };
                                            let num_label = item.number.map_or_else(
                                                || "빈칸".to_owned(),
                                                |n| format!("#{n}"),
                                            );
                                            if ui
                                                .selectable_label(
                                                    is_sel,
                                                    RichText::new(format!("{num_label} ({tag})"))
                                                        .strong()
                                                        .size(11.0)
                                                        .color(fg),
                                                )
                                                .clicked()
                                            {
                                                focus_item_id = Some(item.id);
                                            }
                                            if let Some(gname) = item.group.as_deref() {
                                                let g_col = self
                                                    .numbering_groups
                                                    .get(gname)
                                                    .map_or(eff_color, |rgb| {
                                                        Color32::from_rgb(rgb[0], rgb[1], rgb[2])
                                                    });
                                                Frame::NONE
                                                    .fill(g_col)
                                                    .corner_radius(CornerRadius::same(2))
                                                    .inner_margin(Margin::symmetric(4, 1))
                                                    .show(ui, |ui| {
                                                        ui.label(
                                                            RichText::new(gname)
                                                                .size(9.5)
                                                                .color(Color32::WHITE),
                                                        );
                                                    });
                                            }
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.small_button("×").clicked() {
                                                        del_id = Some(item.id);
                                                    }
                                                    let mut val = item.number.unwrap_or(0);
                                                    if ui
                                                        .add(
                                                            DragValue::new(&mut val)
                                                                .range(0..=9999)
                                                                .speed(0.2),
                                                        )
                                                        .on_hover_text("0 = 빈칸")
                                                        .changed()
                                                    {
                                                        edit_num = Some((
                                                            item.id,
                                                            (val > 0).then_some(val),
                                                        ));
                                                    }
                                                    if self.numbering_per_item_color_enabled {
                                                        if item.custom_color.is_some()
                                                            && ui
                                                                .small_button("↺")
                                                                .on_hover_text(
                                                                    "개별 색상 해제 (그룹/기본색 복귀)",
                                                                )
                                                                .clicked()
                                                        {
                                                            edit_item_color = Some((item.id, None));
                                                        }
                                                        let mut c = eff_rgb;
                                                        if ui
                                                            .color_edit_button_srgb(&mut c)
                                                            .changed()
                                                        {
                                                            edit_item_color =
                                                                Some((item.id, Some(c)));
                                                        }
                                                    }
                                                },
                                            );
                                        });
                                    });
                            });
                        }
                        if current_items.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("도면에서 Shift+클릭하거나 계측기 칸을 가져오세요.")
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                        }
                    });
            });

        if let Some((gname, grgb)) = add_group {
            self.numbering_groups.insert(gname.clone(), grgb);
            self.numbering_active_group = Some(gname.clone());
            self.numbering_new_group_name.clear();
            self.status_message = format!("넘버링 그룹 '{gname}' 추가 완료");
        }
        if let Some(gname) = check_group_members {
            self.checked_numbering_ids = current_items
                .iter()
                .filter(|it| it.group.as_deref() == Some(gname.as_str()))
                .map(|it| it.id)
                .collect();
            self.status_message = format!(
                "그룹 '{gname}' {}건 체크 선택",
                self.checked_numbering_ids.len()
            );
        }
        if let Some(gname) = delete_group_name {
            self.numbering_groups.remove(&gname);
            if self.numbering_active_group.as_deref() == Some(gname.as_str()) {
                self.numbering_active_group = None;
            }
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx) {
                for it in list.iter_mut() {
                    if it.group.as_deref() == Some(gname.as_str()) {
                        it.group = None;
                    }
                }
            }
            self.status_message = format!("넘버링 그룹 '{gname}' 삭제됨");
        }
        if let Some(color_opt) = apply_batch_color {
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx) {
                let n = apply_numbering_color_to_ids(list, &target_ids, color_opt);
                self.status_message = match color_opt {
                    Some(_) => format!("넘버링 {n}건에 개별 색상 적용"),
                    None => format!("넘버링 {n}건의 개별 색상 해제"),
                };
            }
        }
        if let Some(group_opt) = apply_batch_group {
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx) {
                let n = apply_numbering_group_to_ids(list, &target_ids, group_opt.clone());
                self.status_message = match group_opt {
                    Some(g) => format!("넘버링 {n}건을 그룹 '{g}'으로 지정"),
                    None => format!("넘버링 {n}건의 그룹 지정 해제"),
                };
            }
        }
        if let Some(style) = apply_batch_style {
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx) {
                let n = apply_numbering_style_to_ids(list, &target_ids, style);
                let sname = match style {
                    NumberingStyle::BoxedTransparent => "사각 테두리",
                    NumberingStyle::CircleTransparent => "원형 테두리",
                    NumberingStyle::PlainNoBackground => "테두리 제거",
                };
                self.status_message = format!("넘버링 {n}건 → {sname}");
            }
        }
        if let Some((id, c_opt)) = edit_item_color {
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx)
                && let Some(it) = list.iter_mut().find(|x| x.id == id)
            {
                it.custom_color = c_opt;
            }
        }
        if delete_checked {
            self.push_numbering_undo(page_idx);
            let removed_ids = self.checked_numbering_ids.clone();
            if let Some(list) = self.numbering_pages.get_mut(&page_idx) {
                list.retain(|it| !removed_ids.contains(&it.id));
            }
            if self
                .selected_numbering_id
                .is_some_and(|sid| removed_ids.contains(&sid))
            {
                self.selected_numbering_id = None;
            }
            self.checked_numbering_ids.clear();
            self.status_message =
                format!("체크된 넘버링 {}건 삭제 (Ctrl+Z 복구)", removed_ids.len());
        }
        if let Some(id) = focus_item_id
            && let Some(item) = current_items.iter().find(|it| it.id == id)
        {
            self.selected_numbering_id = Some(id);
            let (bw, bh) = item.box_rect.map_or((80.0, 50.0), |(x0, y0, x1, y1)| {
                ((x1 - x0).abs(), (y1 - y0).abs())
            });
            self.focus_image_point(item.x, item.y, bw, bh, self.auto_zoom_on_select);
        }
        if let Some((id, new_num)) = edit_num {
            self.push_numbering_undo(page_idx);
            if let Some(list) = self.numbering_pages.get_mut(&page_idx)
                && let Some(it) = list.iter_mut().find(|x| x.id == id)
            {
                it.number = new_num;
            }
        }
        if let Some(id) = del_id {
            self.selected_numbering_id = Some(id);
            self.delete_selected_numbering_item();
        }

        ui.add_space(6.0);
        if ui
            .add_sized(
                Vec2::new(ui.available_width(), 28.0),
                Button::new(
                    RichText::new("넘버링 도면 저장 (PNG + CSV)")
                        .strong()
                        .color(pal.accent_text),
                )
                .fill(pal.accent),
            )
            .clicked()
        {
            self.pick_and_export_numbering();
        }
    }

    fn render_right_pages_tab(&mut self, ui: &mut Ui, pal: Palette) {
        self.hovered_list_item_id = None;
        let Some(page_len) = self.session.as_ref().map(|s| s.document.pages.len()) else {
            ui.label(
                RichText::new("열려 있는 도면이 없습니다.")
                    .size(12.0)
                    .color(pal.muted),
            );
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
            .id_salt("right_pages_scroll")
            .show(ui, |ui| {
                for idx in 0..page_len {
                    let counts = self
                        .session
                        .as_ref()
                        .map(|s| s.page_counts(idx))
                        .unwrap_or_default();
                    let active = idx == active_idx;
                    let stroke = if active {
                        Stroke::new(1.5, pal.accent)
                    } else {
                        Stroke::new(1.0, pal.border)
                    };
                    let card_bg = if active { pal.accent_bg } else { pal.card_bg };

                    let resp = Frame::NONE
                        .fill(card_bg)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("{}쪽", idx + 1)).strong().size(12.5),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if scanning_page == Some(idx) {
                                        ui.label(
                                            RichText::new("스캔 중...")
                                                .size(11.0)
                                                .strong()
                                                .color(pal.accent),
                                        );
                                    } else if !is_marked && counts.total == 0 {
                                        ui.label(
                                            RichText::new("마킹 대기").size(11.0).color(pal.review),
                                        );
                                    } else if counts.needs_review > 0 {
                                        ui.label(
                                            RichText::new(format!(
                                                "검토 필요 {} / 전체 {}",
                                                counts.needs_review, counts.total
                                            ))
                                            .size(11.0)
                                            .strong()
                                            .color(pal.review),
                                        );
                                    } else if counts.total > 0 && counts.confirmed == counts.total {
                                        ui.label(
                                            RichText::new(format!("확정 완료 ({})", counts.total))
                                                .size(11.0)
                                                .strong()
                                                .color(pal.confirmed),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(format!("전체 {}건", counts.total))
                                                .size(11.0)
                                                .color(pal.muted),
                                        );
                                    }
                                });
                            });
                            if let Some(Some(tex)) = self.thumb_textures.get(idx) {
                                ui.add_space(4.0);
                                let tsize = tex.resolution_vec2();
                                let w = ui.available_width().min(290.0);
                                let h = (w * (tsize.y / tsize.x.max(1.0))).clamp(60.0, 165.0);
                                ui.add(egui::Image::new((tex.id(), Vec2::new(w, h))));
                            }
                        })
                        .response;

                    if resp.interact(Sense::click()).clicked() {
                        next_page = Some(idx);
                    }
                    ui.add_space(5.0);
                }
            });

        if let Some(target) = next_page {
            self.switch_page(target);
        }
    }

    fn render_settings_body(&mut self, ui: &mut Ui, pal: Palette) {
        let active_log_file = logger::active_log_file();

        let mut pick_rules = false;
        let mut save_rules = false;
        let mut approve_rules = false;
        let mut revert_rules = false;
        let mut reset_rules_default = false;
        let mut open_log_dir = false;
        let mut refresh_logs = false;

        ui.horizontal(|ui| {
            for (tab, label) in [
                (SettingsTab::Rules, "판정 규칙"),
                (SettingsTab::Learning, "자가 학습"),
                (SettingsTab::Shortcuts, "계측기 단축키"),
                (SettingsTab::Display, "화면 · 마킹"),
                (SettingsTab::Logs, "진단 로그 · 보안"),
            ] {
                let active = self.settings_tab == tab;
                let btn = Button::new(RichText::new(label).strong().size(12.0).color(if active {
                    pal.accent_text
                } else {
                    pal.text
                }))
                .fill(if active {
                    pal.accent
                } else {
                    pal.surface_subtle
                });
                if ui.add(btn).clicked() {
                    self.settings_tab = tab;
                }
            }
        });
        ui.separator();

        ScrollArea::vertical()
            .id_salt("settings_modal_scroll")
            .max_height(460.0)
            .show(ui, |ui| match self.settings_tab {
                SettingsTab::Rules => {
                    let mut presets = vec![
                        "R.G".to_owned(),
                        "C.G".to_owned(),
                        "3차원".to_owned(),
                        "V.C".to_owned(),
                        "M.M".to_owned(),
                        "줄자".to_owned(),
                    ];
                    for kr in &self.rule_editor_draft.kind_rules {
                        let g = kr.gauge.trim();
                        if !g.is_empty() && !presets.iter().any(|p| p == g) {
                            presets.push(g.to_owned());
                        }
                    }
                    if let Some(g) = &self.rule_editor_draft.general_tolerance.large_nominal_gauge {
                        let g = g.trim();
                        if !g.is_empty() && !presets.iter().any(|p| p == g) {
                            presets.push(g.to_owned());
                        }
                    }
                    for tr in self
                        .rule_editor_draft
                        .tolerance_rules
                        .iter()
                        .chain(&self.rule_editor_draft.explicit_tolerance_rules)
                        .chain(&self.rule_editor_draft.boxed_tolerance_rules)
                    {
                        let g = tr.gauge.trim();
                        if !g.is_empty() && !presets.iter().any(|p| p == g) {
                            presets.push(g.to_owned());
                        }
                    }

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("계측기 판정 규칙 (YAML 직접 편집)")
                                .strong()
                                .size(13.0),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("다른 YAML 열기...").clicked() {
                                pick_rules = true;
                            }
                            if self.rule_editor_dirty {
                                ui.label(
                                    RichText::new("변경됨 (저장 필요)")
                                        .size(11.0)
                                        .strong()
                                        .color(pal.review),
                                );
                            }
                        });
                    });
                    ui.label(
                        RichText::new(format!("적용 파일: {}", self.rules_path.display()))
                            .size(11.0)
                            .color(pal.muted),
                    );
                    ui.label(
                        RichText::new(
                            "초안은 판정에 쓰이지 않습니다. FastOCR-Quality 담당자가 아래에서 변경 전후를 검토하고 승인하세요.",
                        )
                        .size(11.5)
                        .color(pal.muted),
                    );
                    if let Some(err) = &self.rule_editor_error {
                        ui.add_space(4.0);
                        Frame::NONE
                            .fill(pal.danger_bg)
                            .stroke(Stroke::new(1.0, pal.danger))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.label(RichText::new(err).size(11.5).color(pal.danger));
                            });
                    }
                    ui.separator();

                    let mut edited = false;

                    // 1) Kind Rules
                    ui.label(
                        RichText::new("1. 치수 유형별 우선 규칙 (공차 구간보다 우선)")
                            .strong()
                            .size(12.5),
                    );
                    ui.add_space(3.0);
                    let mut all_kinds = vec![
                        Kind::Radius,
                        Kind::Chamfer,
                        Kind::Angle,
                        Kind::GdtFrame,
                        Kind::Thread,
                    ];
                    for kr in &self.rule_editor_draft.kind_rules {
                        if !all_kinds.contains(&kr.kind) {
                            all_kinds.push(kr.kind);
                        }
                    }
                    Grid::new("rule_editor_kind_grid")
                        .num_columns(4)
                        .spacing([10.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("사용").size(11.0).color(pal.muted));
                            ui.label(RichText::new("치수 유형").size(11.0).color(pal.muted));
                            ui.label(RichText::new("계측기").size(11.0).color(pal.muted));
                            ui.label(RichText::new("상태").size(11.0).color(pal.muted));
                            ui.end_row();

                            for kind in all_kinds {
                                let pos = self
                                    .rule_editor_draft
                                    .kind_rules
                                    .iter()
                                    .position(|kr| kr.kind == kind);
                                let mut enabled = pos.is_some();
                                if ui.checkbox(&mut enabled, "").changed() {
                                    edited = true;
                                    if enabled {
                                        let (def_g, def_rev) = match kind {
                                            Kind::Radius => ("R.G", false),
                                            Kind::Chamfer => ("C.G", false),
                                            Kind::Angle => ("3차원", false),
                                            Kind::GdtFrame => ("3차원", true),
                                            Kind::Thread => ("V.C", true),
                                            _ => ("V.C", false),
                                        };
                                        self.rule_editor_draft.kind_rules.push(KindRuleConfig {
                                            kind,
                                            gauge: def_g.to_owned(),
                                            requires_review: def_rev,
                                            note: None,
                                        });
                                    } else if let Some(idx) = pos {
                                        self.rule_editor_draft.kind_rules.remove(idx);
                                    }
                                }
                                ui.label(RichText::new(kind_korean(kind)).size(12.0));
                                if let Some(idx) = self
                                    .rule_editor_draft
                                    .kind_rules
                                    .iter()
                                    .position(|kr| kr.kind == kind)
                                {
                                    let kr = &mut self.rule_editor_draft.kind_rules[idx];
                                    if render_gauge_input_with_presets(
                                        ui,
                                        ("kind_g", format!("{kind:?}")),
                                        &mut kr.gauge,
                                        &presets,
                                    ) {
                                        edited = true;
                                    }
                                    if ui.checkbox(&mut kr.requires_review, "검토필요").changed()
                                    {
                                        edited = true;
                                    }
                                } else {
                                    ui.label(
                                        RichText::new("공차 규칙 따름")
                                            .size(11.0)
                                            .color(pal.muted),
                                    );
                                    ui.label("");
                                }
                                ui.end_row();
                            }
                        });

                    ui.separator();

                    // 2) General tolerance & large nominal
                    ui.label(
                        RichText::new("2. 일반공차 기본값 · 대형 치수 기준")
                            .strong()
                            .size(12.5),
                    );
                    ui.add_space(3.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("기본 공통공차: ±").size(12.0));
                        if ui
                            .add(
                                DragValue::new(
                                    &mut self
                                        .rule_editor_draft
                                        .general_tolerance
                                        .default_plus_minus,
                                )
                                .range(0.001..=10.0)
                                .speed(0.01)
                                .fixed_decimals(3)
                                .suffix(" mm"),
                            )
                            .changed()
                        {
                            edited = true;
                        }
                        for preset in [0.3_f64, 0.5, 2.0] {
                            let active = (self
                                .rule_editor_draft
                                .general_tolerance
                                .default_plus_minus
                                - preset)
                                .abs()
                                < 1e-6;
                            let btn = Button::new(RichText::new(format!("{preset}")).size(11.0).color(
                                if active { pal.accent_text } else { pal.text },
                            ))
                            .fill(if active {
                                pal.accent
                            } else {
                                pal.surface_subtle
                            });
                            if ui.add(btn).clicked() {
                                self.rule_editor_draft
                                    .general_tolerance
                                    .default_plus_minus = preset;
                                edited = true;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let mut large_enabled = self
                            .rule_editor_draft
                            .general_tolerance
                            .large_nominal_mm
                            .is_some();
                        if ui
                            .checkbox(&mut large_enabled, "대형 공칭치수 별도 계측기 적용")
                            .changed()
                        {
                            edited = true;
                            if large_enabled {
                                self.rule_editor_draft.general_tolerance.large_nominal_mm =
                                    Some(300.0);
                                self.rule_editor_draft
                                    .general_tolerance
                                    .large_nominal_gauge = Some("줄자".to_owned());
                            } else {
                                self.rule_editor_draft.general_tolerance.large_nominal_mm = None;
                                self.rule_editor_draft
                                    .general_tolerance
                                    .large_nominal_gauge = None;
                            }
                        }
                        if let Some(mm) = self
                            .rule_editor_draft
                            .general_tolerance
                            .large_nominal_mm
                            .as_mut()
                        {
                            if ui
                                .add(
                                    DragValue::new(mm)
                                        .range(1.0..=10000.0)
                                        .speed(1.0)
                                        .fixed_decimals(1)
                                        .suffix(" mm 이상"),
                                )
                                .changed()
                            {
                                edited = true;
                            }
                            ui.label("→");
                            let gauge_buf = self
                                .rule_editor_draft
                                .general_tolerance
                                .large_nominal_gauge
                                .get_or_insert_with(|| "줄자".to_owned());
                            if render_gauge_input_with_presets(
                                ui,
                                "large_nominal_g",
                                gauge_buf,
                                &presets,
                            ) {
                                edited = true;
                            }
                        }
                    });

                    ui.separator();

                    // 3) Tolerance rule tables
                    ui.label(
                        RichText::new("3. 공차 폭 구간 규칙 (상한 오름차순)")
                            .strong()
                            .size(12.5),
                    );
                    ui.add_space(4.0);
                    if render_tolerance_rule_table(
                        ui,
                        "tol_general",
                        "일반 치수 공차 구간 (tolerance_rules)",
                        "개별 공차가 없는 일반 치수 적용 (예: ±0.03 이하 M.M / ±2.0 미만 V.C / ±2.0 이상 줄자)",
                        &mut self.rule_editor_draft.tolerance_rules,
                        &presets,
                        pal,
                    ) {
                        edited = true;
                    }
                    ui.add_space(6.0);
                    if render_tolerance_rule_table(
                        ui,
                        "tol_explicit",
                        "개별 공차 치수 전용 구간 (explicit_tolerance_rules)",
                        "도면에 개별 공차(±0.05 등)가 직접 표기된 치수에 적용",
                        &mut self.rule_editor_draft.explicit_tolerance_rules,
                        &presets,
                        pal,
                    ) {
                        edited = true;
                    }
                    ui.add_space(6.0);
                    if render_tolerance_rule_table(
                        ui,
                        "tol_boxed",
                        "사각 박스 중요치수 전용 구간 (boxed_tolerance_rules)",
                        "[310.0]처럼 사각 테두리로 감싸진 중요치수에 적용",
                        &mut self.rule_editor_draft.boxed_tolerance_rules,
                        &presets,
                        pal,
                    ) {
                        edited = true;
                    }

                    if edited {
                        self.approval_review=None;
                        self.rule_editor_dirty = true;
                        self.rule_editor_error = None;
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        let save_btn = Button::new(
                            RichText::new("품질 승인 검토")
                                .strong()
                                .color(pal.accent_text),
                        )
                        .fill(pal.accent);
                        if ui.add(save_btn).clicked() {
                            save_rules = true;
                        }
                        if ui.button("파일 값으로 되돌리기").clicked() {
                            revert_rules = true;
                        }
                        if ui.button("초기 기본 규칙").clicked() {
                            reset_rules_default = true;
                        }
                    });
                    if let Some((actor, previous, proposed)) = &self.approval_review {
                        ui.label(format!("승인 담당자 {actor} · 현재 파일과 저장할 전체 기준서를 확인하세요."));
                        ui.columns(2, |cols| {
                            for (col, (heading, text)) in cols.iter_mut()
                                .zip([("현재 파일", previous), ("저장할 초안", proposed)]) {
                                col.strong(heading);
                                ScrollArea::both().id_salt(heading).max_height(200.0)
                                    .show(col, |ui| { ui.monospace(text); });
                            }
                        });
                        ui.add(TextEdit::singleline(&mut self.approval_reason)
                            .hint_text("승인 사유 (필수)").char_limit(256).desired_width(f32::INFINITY));
                        if ui.add_enabled(!self.approval_reason.trim().is_empty() && !self.is_busy(),
                            Button::new("검토 완료 · 승인 기록 후 저장 및 적용")).clicked() {
                            approve_rules = true;
                        }
                    }
                    if let Some(err) = &self.rule_editor_error {
                        ui.colored_label(pal.danger, err);
                    }
                }
                SettingsTab::Learning => {
                    let mut cfg_changed = false;
                    let mut apply_learning_now = false;
                    let mut clear_learning = false;
                    let mut remove_pattern_key: Option<String> = None;
                    let mut promote_suggestion: Option<(Kind, String)> = None;

                    ui.label(
                        RichText::new("사용자 수정 기반 자가 학습 루프")
                            .strong()
                            .size(13.0),
                    );
                    ui.label(
                        RichText::new(
                            "확정한 일반치수 수정값을 개별 등록합니다. 후보와 기준서가 다르면 검토 대상으로 표시합니다.",
                        )
                        .size(11.5)
                        .color(pal.muted),
                    );
                    ui.add_space(4.0);

                    if ui
                        .checkbox(
                            &mut self.learning_store.config.enabled,
                            "학습 후보 등록 및 불일치 표시 사용 (기본 꺼짐)",
                        )
                        .changed()
                    {
                        cfg_changed = true;
                    }

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("최소 일치 건수:").size(12.0));
                        let mut min_s = self.learning_store.config.min_samples;
                        if ui
                            .add(DragValue::new(&mut min_s).range(3..=20).suffix("회"))
                            .changed()
                        {
                            self.learning_store.config.min_samples = min_s;
                            cfg_changed = true;
                        }
                        ui.add_space(8.0);
                        ui.label(RichText::new("최소 일관성:").size(12.0));
                        let mut conf_pct =
                            (self.learning_store.config.min_confidence * 100.0).round() as usize;
                        if ui
                            .add(DragValue::new(&mut conf_pct).range(75..=100).suffix("%"))
                            .changed()
                        {
                            self.learning_store.config.min_confidence =
                                (conf_pct as f64 / 100.0).clamp(0.75, 1.0);
                            cfg_changed = true;
                        }
                    });
                    ui.label(
                        RichText::new(
                            "동일 원문에도 위 기준을 적용합니다. 승인 전에는 후보가 계측기를 바꾸지 않습니다.",
                        )
                        .size(11.0)
                        .color(pal.muted),
                    );

                    ui.separator();
                    let patterns = self.learning_store.summarize_patterns();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "누적 수정 데이터: {}건 · 활성 학습 패턴: {}개",
                                self.learning_store.samples.len(),
                                patterns.len()
                            ))
                            .strong()
                            .size(12.0),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add_enabled(!self.learning_store.samples.is_empty(),Button::new("최근 등록 취소")).clicked(){
                                self.learning_store.pop_recent(1);
                                cfg_changed=true;
                            }
                            if ui
                                .add_enabled(
                                    !self.learning_store.samples.is_empty(),
                                    Button::new(RichText::new("학습 초기화").color(pal.danger)),
                                )
                                .clicked()
                            {
                                clear_learning = true;
                            }
                            if ui
                                .add_enabled(
                                    self.session.is_some(),
                                    Button::new("불일치 재검사"),
                                )
                                .clicked()
                            {
                                apply_learning_now = true;
                            }
                        });
                    });
                    ui.label(
                        RichText::new(format!(
                            "저장 파일: {}",
                            learning_config_path(&self.rules_path).display()
                        ))
                        .size(11.0)
                        .color(pal.muted),
                    );

                    let suggestions = self
                        .learning_store
                        .suggest_yaml_improvements(&self.rule_editor_draft);
                    if !suggestions.is_empty() {
                        ui.add_space(6.0);
                        Frame::NONE
                            .fill(pal.accent_bg)
                            .stroke(Stroke::new(1.0, pal.accent))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("YAML 기본 규칙 영구 개선 제안")
                                        .strong()
                                        .size(12.0)
                                        .color(pal.accent),
                                );
                                for sug in &suggestions {
                                    ui.horizontal(|ui| {
                                        let from_g = sug.current_gauge.as_deref().unwrap_or("없음");
                                        ui.label(
                                            RichText::new(format!(
                                                "{}: {} → {} ({}건 · {:.0}%)",
                                                kind_korean(sug.kind),
                                                from_g,
                                                sug.suggested_gauge,
                                                sug.support,
                                                sug.confidence * 100.0
                                            ))
                                            .size(11.5),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.small_button("검토 초안에 추가").clicked() {
                                                promote_suggestion = Some((
                                                    sug.kind,
                                                    sug.suggested_gauge.clone(),
                                                ));
                                            }
                                        });
                                    });
                                }
                            });
                    }

                    ui.separator();
                    ui.label(RichText::new("학습된 패턴 목록").strong().size(12.5));
                    Frame::NONE
                        .fill(pal.canvas_bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ScrollArea::vertical()
                                .id_salt("learned_patterns_scroll")
                                .max_height(185.0)
                                .show(ui, |ui| {
                                    if patterns.is_empty() {
                                        ui.label(
                                            RichText::new(
                                                "확정된 수정값을 개별 등록하면 기준을 충족한 후보가 표시됩니다.",
                                            )
                                            .size(11.5)
                                            .color(pal.muted),
                                        );
                                    } else {
                                        for pat in &patterns {
                                            ui.horizontal(|ui| {
                                                let tier_lbl = match pat.tier {
                                                    LearnedTier::ExactText => "[원문]",
                                                    LearnedTier::FineFeature => "[세부]",
                                                    LearnedTier::CoarseFeature => "[일반]",
                                                };
                                                ui.label(
                                                    RichText::new(tier_lbl)
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(pal.accent),
                                                );
                                                ui.label(
                                                    RichText::new(&pat.condition_label).size(11.5),
                                                );
                                                ui.label("→");
                                                ui.label(
                                                    RichText::new(&pat.learned_gauge)
                                                        .strong()
                                                        .size(11.5)
                                                        .color(pal.gauge_color(Some(
                                                            pat.learned_gauge.as_str(),
                                                        ))),
                                                );
                                                ui.label(
                                                    RichText::new(format!(
                                                        "({}/{}건 · {:.0}%)",
                                                        pat.support,
                                                        pat.total_votes,
                                                        pat.confidence * 100.0
                                                    ))
                                                    .size(10.5)
                                                    .color(pal.muted),
                                                );
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if ui
                                                            .small_button("×")
                                                            .on_hover_text("이 패턴 학습 데이터 삭제")
                                                            .clicked()
                                                        {
                                                            remove_pattern_key =
                                                                Some(pat.pattern_key.clone());
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                    }
                                });
                        });

                    if cfg_changed {
                        self.save_learning_store();
                        if self.session.is_some() {
                            let cur_rules = self.rules_path.clone();
                            self.reload_rules_from_path(cur_rules);
                        }
                    } else if let Some(key) = remove_pattern_key {
                        let removed = self.learning_store.remove_pattern(&key);
                        self.save_learning_store();
                        self.status_message = format!("학습 패턴 데이터 {removed}건을 삭제했습니다.");
                        if self.session.is_some() {
                            let cur_rules = self.rules_path.clone();
                            self.reload_rules_from_path(cur_rules);
                        }
                    } else if clear_learning {
                        self.learning_store.clear();

                        self.save_learning_store();
                        self.status_message = "자가 학습 데이터를 모두 초기화했습니다.".to_owned();
                        if self.session.is_some() {
                            let cur_rules = self.rules_path.clone();
                            self.reload_rules_from_path(cur_rules);
                        }
                    } else if let Some((target_kind, new_gauge)) = promote_suggestion {
                        if let Some(existing) = self
                            .rule_editor_draft
                            .kind_rules
                            .iter_mut()
                            .find(|kr| kr.kind == target_kind)
                        {
                            existing.gauge = new_gauge;
                        } else {
                            self.rule_editor_draft.kind_rules.push(KindRuleConfig {
                                kind: target_kind,
                                gauge: new_gauge,
                                requires_review: matches!(
                                    target_kind,
                                    Kind::GdtFrame | Kind::Thread
                                ),
                                note: Some("자가 학습 제안으로 YAML 반영".to_owned()),
                            });
                        }
                        self.approval_review=None;
                        self.rule_editor_dirty=true;
                        self.rule_editor_error=None;
                        self.settings_tab=SettingsTab::Rules;
                    } else if apply_learning_now && self.session.is_some() {
                        let cur_rules = self.rules_path.clone();
                        self.reload_rules_from_path(cur_rules);
                    }
                }
                SettingsTab::Shortcuts => {
                    let shortcut_gauges = self.configured_gauge_list();
                    let mut record_target: Option<String> = None;
                    let mut clear_target: Option<String> = None;
                    let mut reset_shortcuts = false;
                    ui.label(RichText::new("계측기 단축키 설정").strong().size(13.0));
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
                        .spacing([12.0, 5.0])
                        .show(ui, |ui| {
                            for g in &shortcut_gauges {
                                ui.label(RichText::new(g).strong().size(12.5));
                                let recording =
                                    self.recording_shortcut_gauge.as_deref() == Some(g.as_str());
                                let bound = self.gauge_shortcuts.get(g).copied();
                                let btn_label = if recording {
                                    "키 입력... (Esc 취소)".to_owned()
                                } else if let Some(ch) = bound {
                                    format!("[ {ch} ]")
                                } else {
                                    "미지정".to_owned()
                                };
                                let btn = Button::new(
                                    RichText::new(btn_label)
                                        .monospace()
                                        .size(12.0)
                                        .color(if recording { pal.accent_text } else { pal.text }),
                                )
                                .fill(if recording {
                                    pal.accent
                                } else {
                                    pal.surface_subtle
                                })
                                .min_size(Vec2::new(140.0, 22.0));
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
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("기본값 복원").clicked() {
                            reset_shortcuts = true;
                        }
                        ui.label(
                            RichText::new("저장 파일: gauge_shortcuts.json")
                                .size(11.0)
                                .color(pal.muted),
                        );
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
                            self.status_message =
                                "계측기 단축키를 기본값으로 복원했습니다.".to_owned();
                        }
                    }
                }
                SettingsTab::Display => {
                    ui.label(RichText::new("도면 표시 · 마킹 옵션").strong().size(13.0));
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
                    let mut outline_only = self.badge_outline_only;
                    if ui
                        .checkbox(
                            &mut outline_only,
                            "계측기 배지 배경 없이 테두리만 표시 (화면·저장·인쇄 공통)",
                        )
                        .changed()
                    {
                        self.set_badge_outline_only(outline_only);
                    }
                    ui.checkbox(&mut self.spotlight_selected, "선택 영역 집중 강조 (H)");
                    ui.checkbox(&mut self.show_text_with_gauge, "배지에 원문 함께 표시 (T)");
                    ui.checkbox(
                        &mut self.show_loupe_preview,
                        "우측 편집기에 확대 미리보기 표시",
                    );
                    ui.checkbox(
                        &mut self.allow_overwrite,
                        "내보내기 시 기존 파일 덮어쓰기 허용",
                    );
                    ui.separator();
                    ui.label(
                        RichText::new("마우스 휠 줌 감도 (1~50% / 칸)")
                            .strong()
                            .size(12.0),
                    );
                    ui.add(
                        Slider::new(&mut self.wheel_zoom_step_pct, 1.0..=MAX_WHEEL_ZOOM_STEP_PCT)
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
                    self.wheel_zoom_step_pct =
                        self.wheel_zoom_step_pct.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "시작 기본값: {:.0}% (저장 파일: gui_settings.json)",
                            self.default_wheel_zoom_step_pct
                        ))
                        .size(11.5)
                        .color(pal.muted),
                    );
                    ui.horizontal(|ui| {
                        let cur = self.wheel_zoom_step_pct;
                        if ui
                            .button(format!("현재 값({cur:.0}%)을 기본값으로 저장"))
                            .clicked()
                        {
                            self.save_wheel_default_step_pct(cur);
                        }
                        let differs =
                            (self.wheel_zoom_step_pct - self.default_wheel_zoom_step_pct).abs()
                                > 0.05;
                        if ui.add_enabled(differs, Button::new("기본값 적용")).clicked() {
                            self.wheel_zoom_step_pct = self.default_wheel_zoom_step_pct;
                        }
                        if ui.button("초기값 복원 (25%)").clicked() {
                            self.save_wheel_default_step_pct(DEFAULT_WHEEL_ZOOM_STEP_PCT);
                        }
                    });
                    ui.separator();
                    ui.label(
                        RichText::new("선택 시 자동 확대 배율 (계측기·도면 주변 시야)")
                            .strong()
                            .size(12.0),
                    );
                    ui.checkbox(&mut self.auto_zoom_on_select, "우측 목록 선택 시 자동 확대 적용");
                    let prev_focus_pct = self.focus_zoom_pct;
                    ui.add_enabled(
                        self.auto_zoom_on_select,
                        Slider::new(
                            &mut self.focus_zoom_pct,
                            MIN_FOCUS_ZOOM_PCT..=MAX_FOCUS_ZOOM_PCT,
                        )
                        .step_by(5.0)
                        .fixed_decimals(0)
                        .suffix("%"),
                    );
                    ui.label(
                        RichText::new("← 주변 도면 넓게 표시  |  치수·계측기 크게 확대 →")
                            .size(11.0)
                            .color(pal.muted),
                    );
                    ui.horizontal_wrapped(|ui| {
                        for (label, preset) in FOCUS_ZOOM_PRESETS {
                            let active = (self.focus_zoom_pct - preset).abs() < 0.5;
                            let btn = Button::new(
                                RichText::new(format!("{label} {preset:.0}%"))
                                    .size(11.5)
                                    .color(if active { pal.accent_text } else { pal.text }),
                            )
                            .fill(if active {
                                pal.accent
                            } else {
                                pal.surface_subtle
                            });
                            if ui.add_enabled(self.auto_zoom_on_select, btn).clicked() {
                                self.focus_zoom_pct = preset;
                            }
                        }
                    });
                    self.focus_zoom_pct = self
                        .focus_zoom_pct
                        .clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT);
                    if (self.focus_zoom_pct - prev_focus_pct).abs() > 0.1 {
                        self.loupe_cache = None;
                        if self.auto_zoom_on_select
                            && self.session.as_ref().and_then(|s| s.selected_item()).is_some()
                        {
                            self.focus_selected_item();
                        }
                    }
                    ui.add_space(6.0);
                    let auto_state = if self.auto_zoom_on_select {
                        "켜짐"
                    } else {
                        "꺼짐"
                    };
                    ui.label(
                        RichText::new(format!(
                            "시작 기본값: {:.0}% · 자동 확대 {auto_state} (저장 파일: gui_settings.json)",
                            self.default_focus_zoom_pct
                        ))
                        .size(11.5)
                        .color(pal.muted),
                    );
                    ui.horizontal(|ui| {
                        let cur_pct = self.focus_zoom_pct;
                        let cur_auto = self.auto_zoom_on_select;
                        if ui
                            .button(format!("현재 값({cur_pct:.0}%)을 기본값으로 저장"))
                            .clicked()
                        {
                            self.save_focus_zoom_defaults(cur_pct, cur_auto);
                        }
                        let differs =
                            (self.focus_zoom_pct - self.default_focus_zoom_pct).abs() > 0.5;
                        if ui.add_enabled(differs, Button::new("기본값 적용")).clicked() {
                            self.focus_zoom_pct = self.default_focus_zoom_pct;
                            self.loupe_cache = None;
                            if self.auto_zoom_on_select
                                && self.session.as_ref().and_then(|s| s.selected_item()).is_some()
                            {
                                self.focus_selected_item();
                            }
                        }
                        if ui.button("초기값 복원 (150%)").clicked() {
                            self.save_focus_zoom_defaults(DEFAULT_FOCUS_ZOOM_PCT, true);
                        }
                    });
                    ui.separator();
                    ui.label(
                        RichText::new("화면·내보내기 마킹 크기 (배지 · 지시선 · 테두리)")
                            .strong()
                            .size(12.0),
                    );
                    let mut m_pct = self.marking_scale * 100.0;
                    ui.add(
                        Slider::new(
                            &mut m_pct,
                            (MIN_MARKING_SCALE * 100.0)..=(MAX_MARKING_SCALE * 100.0),
                        )
                        .step_by(5.0)
                        .fixed_decimals(0)
                        .suffix("%"),
                    );
                    self.marking_scale =
                        (m_pct / 100.0).clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE);
                    ui.horizontal_wrapped(|ui| {
                        for preset in MARKING_SCALE_PRESETS {
                            let active = (self.marking_scale - preset).abs() < 0.01;
                            let btn = Button::new(
                                RichText::new(format!("{:.0}%", preset * 100.0))
                                    .size(11.5)
                                    .color(if active { pal.accent_text } else { pal.text }),
                            )
                            .fill(if active {
                                pal.accent
                            } else {
                                pal.surface_subtle
                            });
                            if ui.add(btn).clicked() {
                                self.marking_scale = preset;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let cur_ms = self.marking_scale;
                        if ui
                            .button(format!(
                                "현재 크기({:.0}%)를 기본값으로 저장",
                                cur_ms * 100.0
                            ))
                            .clicked()
                        {
                            self.save_marking_scale_default(cur_ms);
                        }
                        if ui.button("초기값 복원 (100%)").clicked() {
                            self.save_marking_scale_default(DEFAULT_MARKING_SCALE);
                        }
                    });
                    ui.separator();
                    ui.label(
                        RichText::new("인쇄 계측기 표시 크기 (기본 200%, 50~500%)")
                            .strong()
                            .size(12.0),
                    );
                    let mut p_pct = self.print_marking_scale * 100.0;
                    ui.add(
                        Slider::new(
                            &mut p_pct,
                            (MIN_PRINT_MARKING_SCALE * 100.0)..=(MAX_PRINT_MARKING_SCALE * 100.0),
                        )
                        .step_by(10.0)
                        .fixed_decimals(0)
                        .suffix("%"),
                    );
                    self.print_marking_scale =
                        (p_pct / 100.0).clamp(MIN_PRINT_MARKING_SCALE, MAX_PRINT_MARKING_SCALE);
                    ui.horizontal_wrapped(|ui| {
                        for preset in PRINT_MARKING_SCALE_PRESETS {
                            let active = (self.print_marking_scale - preset).abs() < 0.01;
                            let btn = Button::new(
                                RichText::new(format!("{:.0}%", preset * 100.0))
                                    .size(11.5)
                                    .color(if active { pal.accent_text } else { pal.text }),
                            )
                            .fill(if active {
                                pal.accent
                            } else {
                                pal.surface_subtle
                            });
                            if ui.add(btn).clicked() {
                                self.print_marking_scale = preset;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let cur_ps = self.print_marking_scale;
                        if ui
                            .button(format!(
                                "인쇄 크기({:.0}%) 기본값 저장",
                                cur_ps * 100.0
                            ))
                            .clicked()
                        {
                            self.save_print_marking_scale_default(cur_ps);
                        }
                        if ui.button("초기값 복원 (200%)").clicked() {
                            self.save_print_marking_scale_default(DEFAULT_PRINT_MARKING_SCALE);
                        }
                    });
                }
                SettingsTab::Logs => {
                    ui.label(RichText::new("진단 로그 (logs/)").strong().size(13.0));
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
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("로그 폴더 열기").clicked() {
                            open_log_dir = true;
                        }
                        if ui.button("새로고침").clicked() {
                            refresh_logs = true;
                        }
                    });
                    ui.add_space(6.0);
                    Frame::NONE
                        .fill(pal.canvas_bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::ZERO)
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
                    ui.separator();
                    ui.label(RichText::new("한글 폰트 · 폐쇄망 보안").strong().size(13.0));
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
                }
            });

        if pick_rules {
            self.pick_and_load_rules();
        } else if save_rules {
            self.review_rule_draft();
        } else if approve_rules {
            self.approve_rule_draft();
        } else if revert_rules {
            self.approval_review = None;
            self.rule_editor_dirty = false;
            self.rule_editor_error = None;
            self.refresh_settings_cache();
        } else if reset_rules_default {
            self.approval_review = None;
            self.rule_editor_draft = RuleConfig::default_preset();
            self.rule_editor_dirty = true;
            self.rule_editor_error = None;
        } else if open_log_dir {
            if let Err(err) = open_directory_in_explorer(&self.log_dir) {
                self.set_error(err);
            }
        } else if refresh_logs {
            self.recent_log_lines = logger::read_recent_lines(40);
        }
    }

    fn render_drawing_canvas(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        self.hover_canvas_coords = None;

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.canvas_bg))
            .show(ui, |ui| {
                let avail_rect = ui.available_rect_before_wrap();
                self.canvas_avail_size = avail_rect.size();

                if self.session.is_none() {
                    let painter = ui.painter();
                    painter.rect_filled(avail_rect, 0.0, pal.canvas_bg);
                    let center = avail_rect.center();
                    let box_rect = Rect::from_center_size(
                        center,
                        Vec2::new(
                            (avail_rect.width() - 64.0).clamp(420.0, 740.0),
                            (avail_rect.height() - 48.0).clamp(300.0, 405.0),
                        ),
                    );
                    painter.rect_filled(box_rect, CornerRadius::same(6), pal.card_bg);
                    painter.rect_stroke(
                        box_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, pal.border),
                        StrokeKind::Outside,
                    );
                    let mut open_clicked = false;
                    let mut open_json_clicked = false;
                    let mut open_help_clicked = false;
                    let mut child_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(box_rect.shrink(20.0))
                            .layout(Layout::top_down(Align::Center)),
                    );
                    if let Some(load) = self.pending_load.as_ref() {
                        child_ui.add_space(48.0);
                        child_ui.spinner();
                        child_ui.add_space(8.0);
                        child_ui.label(
                            RichText::new(format!("도면 불러오는 중: {}", load.target_name))
                                .strong()
                                .size(16.0),
                        );
                        child_ui.add_space(6.0);
                        child_ui.label(
                            RichText::new(
                                "고해상도 TIFF · 다중 페이지 PDF는 디코딩에 수 초 걸릴 수 있습니다.",
                            )
                            .size(12.0)
                            .color(pal.muted),
                        );
                    } else {
                        child_ui.label(
                            RichText::new("MetroMark AI")
                                .strong()
                                .size(22.0)
                                .color(pal.text),
                        );
                        child_ui.add_space(2.0);
                        child_ui.label(
                            RichText::new(
                                "사내 오프라인 도면 치수 인식 · 계측기 자동 마킹 워크스테이션",
                            )
                            .size(12.5)
                            .color(pal.muted),
                        );
                        child_ui.add_space(14.0);

                        child_ui.columns(4, |cols| {
                            for (idx, (step_num, step_title, step_desc)) in [
                                ("1", "도면 열기", "TIFF · PDF · 이미지\n드래그 또는 Ctrl+O"),
                                ("2", "자동 마킹", "상단 '마킹 시작'\n또는 F5 실행"),
                                ("3", "검토 · 수정", "N키 순차 대조\n클릭 수정 · Enter 확정"),
                                ("4", "저장 · 인쇄", "Ctrl+S 내보내기\nCtrl+P 2배 인쇄"),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                Frame::NONE
                                    .fill(pal.surface_subtle)
                                    .stroke(Stroke::new(1.0, pal.border))
                                    .corner_radius(CornerRadius::same(5))
                                    .inner_margin(Margin::symmetric(8, 10))
                                    .show(&mut cols[idx], |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.vertical_centered(|ui| {
                                            Frame::NONE
                                                .fill(pal.accent)
                                                .corner_radius(CornerRadius::same(10))
                                                .inner_margin(Margin::symmetric(7, 2))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(step_num)
                                                            .strong()
                                                            .size(11.0)
                                                            .color(pal.accent_text),
                                                    );
                                                });
                                            ui.add_space(6.0);
                                            ui.label(
                                                RichText::new(step_title)
                                                    .strong()
                                                    .size(12.5)
                                                    .color(pal.text),
                                            );
                                            ui.add_space(3.0);
                                            ui.label(
                                                RichText::new(step_desc)
                                                    .size(11.0)
                                                    .color(pal.muted),
                                            );
                                        });
                                    });
                            }
                        });

                        child_ui.add_space(14.0);
                        child_ui.horizontal(|ui| {
                            let avail_w = ui.available_width();
                            let row_w = 156.0 + 168.0 + 164.0 + 16.0;
                            if avail_w > row_w {
                                ui.add_space((avail_w - row_w) * 0.5);
                            }
                            let btn = Button::new(
                                RichText::new("도면 열기 (Ctrl+O)")
                                    .strong()
                                    .color(pal.accent_text),
                            )
                            .fill(pal.accent);
                            if ui
                                .add_sized(Vec2::new(156.0, 30.0), btn)
                                .on_hover_text("새 도면 파일을 열어 계측기 마킹을 시작합니다")
                                .clicked()
                            {
                                open_clicked = true;
                            }
                            if ui
                                .add_sized(
                                    Vec2::new(168.0, 30.0),
                                    Button::new("검토 결과(.json) 열기"),
                                )
                                .on_hover_text(
                                    "이전 작업에서 저장한 results.json 검토 상태를 이어서 엽니다",
                                )
                                .clicked()
                            {
                                open_json_clicked = true;
                            }
                            let guide_btn = Button::new(
                                RichText::new("? 처음 사용 가이드 (F1)")
                                    .strong()
                                    .color(pal.accent),
                            )
                            .fill(pal.accent_bg)
                            .stroke(Stroke::new(1.0, pal.accent));
                            if ui
                                .add_sized(Vec2::new(164.0, 30.0), guide_btn)
                                .on_hover_text(
                                    "기능 설명, 계측기 기준, 단축키가 정리된 사용 설명서를 엽니다",
                                )
                                .clicked()
                            {
                                open_help_clicked = true;
                            }
                        });

                        child_ui.add_space(12.0);
                        Frame::NONE
                            .fill(pal.surface_subtle)
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(&mut child_ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(
                                            "지원 형식: TIFF · 다중 페이지 PDF(암호 포함) · PNG · JPG · WebP · EXR · results.json (드래그 지원)",
                                        )
                                        .size(11.0)
                                        .color(pal.muted),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "핵심 팁: Alt+드래그 수동 마킹 추가 · Ctrl+드래그 다중 선택 · O(마킹) / 테두리 / T(원문) / H(집중)",
                                        )
                                        .size(11.0)
                                        .color(pal.text),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(ADVISORY_NOTICE)
                                            .size(10.5)
                                            .color(pal.review),
                                    );
                                });
                            });
                    }
                    if open_clicked {
                        self.pick_and_open_drawing(ui.ctx());
                    } else if open_json_clicked {
                        self.pick_and_open_json(ui.ctx());
                    } else if open_help_clicked {
                        self.open_help_modal(HelpTab::QuickStart);
                    }
                    return;
                }

                let (response, painter) =
                    ui.allocate_painter(avail_rect.size(), Sense::click_and_drag());
                painter.rect_filled(avail_rect, 0.0, pal.canvas_bg);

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
                    && self.exclusion_drag.is_none()
                    && self.numbering_drag.is_none()
                    && response.dragged()
                {
                    let allow_pan = if self.right_panel_tab == RightPanelTab::Numbering {
                        !shift_down
                    } else if self.show_exclusion_zones {
                        let origin = ui.input(|i| i.pointer.press_origin());
                        origin.is_none_or(|orig| {
                            self.user_exclusions.get(&page_idx).is_none_or(|list| {
                                !list.iter().any(|z| {
                                    let srect = Rect::from_min_max(
                                        Pos2::new(
                                            img_rect_hint_x(avail_rect.center().x + self.pan.x, img_dims.0, self.zoom, z.x0),
                                            img_rect_hint_y(avail_rect.center().y + self.pan.y, img_dims.1, self.zoom, z.y0),
                                        ),
                                        Pos2::new(
                                            img_rect_hint_x(avail_rect.center().x + self.pan.x, img_dims.0, self.zoom, z.x1),
                                            img_rect_hint_y(avail_rect.center().y + self.pan.y, img_dims.1, self.zoom, z.y1),
                                        ),
                                    );
                                    hit_test_exclusion_handle(orig, srect, 9.0).is_some()
                                })
                            })
                        })
                    } else {
                        true
                    };
                    if allow_pan {
                        self.pan += response.drag_delta();
                    }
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
                        f64::from(self.wheel_zoom_step_pct.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT)),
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
                let cur_zoom = self.zoom;
                let to_screen = |x: f32, y: f32| {
                    Pos2::new(
                        img_rect.min.x + x * cur_zoom,
                        img_rect.min.y + y * cur_zoom,
                    )
                };

                struct PreparedOverlay {
                    item_idx: usize,
                    item_id: usize,
                    reveal: f32,
                    badge_rect: Rect,
                    leader_pts: Vec<Pos2>,
                    galley: Arc<egui::Galley>,
                    color: Color32,
                }

                let mut active_visible_ids: Option<HashSet<usize>> = None;
                let mut active_prepared: Vec<PreparedOverlay> = Vec::new();
                let mut hit_entries: Vec<(usize, Rect, Rect)> = Vec::new();
                let numbering_mode = self.right_panel_tab == RightPanelTab::Numbering;
                let has_active_arrivals = self.item_arrivals.keys().any(|&(p, _)| p == page_idx);
                let mut using_cached_layout = false;

                if numbering_mode {
                    let img_pos_from_screen = |pos: Pos2| {
                        (
                            (pos.x - img_rect.min.x) / self.zoom,
                            (pos.y - img_rect.min.y) / self.zoom,
                        )
                    };
                    let mut items_snapshot = self
                        .numbering_pages
                        .get(&page_idx)
                        .cloned()
                        .unwrap_or_default();
                    let val_report = verify_numbering(&items_snapshot, self.numbering_start_num);
                    let dup_set: HashSet<u32> = val_report.duplicates.iter().copied().collect();
                    let img_font_px = numbering_image_font_px(self.numbering_font_size, img_dims.1);
                    let screen_font_px = (img_font_px * self.zoom).clamp(9.0, 120.0);

                    let mut num_hit_rects: Vec<(usize, Rect)> =
                        Vec::with_capacity(items_snapshot.len());
                    for item in &items_snapshot {
                        let is_dup = item.number.is_some_and(|n| dup_set.contains(&n));
                        let eff_rgb = resolve_numbering_color(
                            item,
                            &self.numbering_groups,
                            self.numbering_color,
                        );
                        let item_text_color =
                            Color32::from_rgb(eff_rgb[0], eff_rgb[1], eff_rgb[2]);
                        let item_border_rgb = if self.numbering_border_match_text {
                            eff_rgb
                        } else {
                            self.numbering_border_color
                        };
                        let item_border_color = Color32::from_rgb(
                            item_border_rgb[0],
                            item_border_rgb[1],
                            item_border_rgb[2],
                        );
                        let label = item.number.map(|n| n.to_string());
                        let galley = label.as_ref().map(|txt| {
                            painter.layout_no_wrap(
                                txt.clone(),
                                FontId::proportional(screen_font_px),
                                if is_dup {
                                    Color32::from_rgb(255, 235, 59)
                                } else {
                                    item_text_color
                                },
                            )
                        });
                        let text_size = galley
                            .as_ref()
                            .map_or(Vec2::new(screen_font_px, screen_font_px), |g| g.size());
                        let border_w = (screen_font_px * 0.06).clamp(1.0, 3.0);
                        let circle_r = ((text_size.x.max(text_size.y) * 0.5)
                            + screen_font_px * 0.30)
                            .max(screen_font_px * 0.72);
                        let draw_rect = match item.style {
                            NumberingStyle::BoxedTransparent => {
                                let pad_x = (screen_font_px * 0.28).max(4.0);
                                let pad_y = (screen_font_px * 0.16).max(3.0);
                                let min_w = (text_size.x + pad_x * 2.0).max(screen_font_px * 1.15);
                                let min_h = (text_size.y + pad_y * 2.0).max(screen_font_px * 1.05);
                                let mut r = if let Some((rx0, ry0, rx1, ry1)) = item.box_rect {
                                    Rect::from_min_max(to_screen(rx0, ry0), to_screen(rx1, ry1))
                                } else {
                                    Rect::from_center_size(
                                        to_screen(item.x, item.y),
                                        Vec2::new(min_w, min_h),
                                    )
                                };
                                if r.width() < min_w || r.height() < min_h {
                                    r = Rect::from_center_size(
                                        r.center(),
                                        Vec2::new(r.width().max(min_w), r.height().max(min_h)),
                                    );
                                }
                                r
                            }
                            NumberingStyle::CircleTransparent => Rect::from_center_size(
                                to_screen(item.x, item.y),
                                Vec2::splat(circle_r * 2.0),
                            ),
                            NumberingStyle::PlainNoBackground => Rect::from_center_size(
                                to_screen(item.x, item.y),
                                text_size + Vec2::new(6.0, 4.0),
                            ),
                        };
                        num_hit_rects.push((item.id, draw_rect));

                        if let Some((ax, ay)) = item.anchor {
                            let a_pt = to_screen(ax, ay);
                            if item.style == NumberingStyle::BoxedTransparent
                                && !draw_rect.contains(a_pt)
                            {
                                let edge_pt = Pos2::new(
                                    a_pt.x.clamp(draw_rect.min.x, draw_rect.max.x),
                                    a_pt.y.clamp(draw_rect.min.y, draw_rect.max.y),
                                );
                                painter.line_segment(
                                    [a_pt, edge_pt],
                                    Stroke::new(1.2, Color32::from_rgb(30, 30, 30)),
                                );
                            } else if item.style == NumberingStyle::CircleTransparent {
                                let center = draw_rect.center();
                                let diff = a_pt - center;
                                let dist = diff.length();
                                if dist > circle_r + 1.0 {
                                    let edge_pt = center + diff / dist * circle_r;
                                    painter.line_segment(
                                        [a_pt, edge_pt],
                                        Stroke::new(1.2, Color32::from_rgb(30, 30, 30)),
                                    );
                                }
                            }
                        }
                        match item.style {
                            NumberingStyle::BoxedTransparent => {
                                if is_dup {
                                    painter.rect_filled(
                                        draw_rect,
                                        CornerRadius::ZERO,
                                        Color32::from_rgb(220, 38, 38),
                                    );
                                }
                                painter.rect_stroke(
                                    draw_rect,
                                    CornerRadius::ZERO,
                                    Stroke::new(border_w, item_border_color),
                                    StrokeKind::Outside,
                                );
                            }
                            NumberingStyle::CircleTransparent => {
                                if is_dup {
                                    painter.circle_filled(
                                        draw_rect.center(),
                                        circle_r,
                                        Color32::from_rgb(220, 38, 38),
                                    );
                                }
                                painter.circle_stroke(
                                    draw_rect.center(),
                                    circle_r,
                                    Stroke::new(border_w, item_border_color),
                                );
                            }
                            NumberingStyle::PlainNoBackground => {
                                if is_dup {
                                    painter.rect_filled(
                                        draw_rect,
                                        CornerRadius::ZERO,
                                        Color32::from_rgb(220, 38, 38),
                                    );
                                }
                            }
                        }
                        if let Some(g) = galley {
                            let pos = draw_rect.center() - g.size() * 0.5;
                            let fg = if is_dup {
                                Color32::from_rgb(255, 235, 59)
                            } else {
                                item_text_color
                            };
                            painter.galley(pos, g, fg);
                        }
                        if self.checked_numbering_ids.contains(&item.id) {
                            painter.rect_stroke(
                                draw_rect.expand(4.5),
                                CornerRadius::same(2),
                                Stroke::new(1.2, pal.accent),
                                StrokeKind::Outside,
                            );
                        }
                        if self.selected_numbering_id == Some(item.id) {
                            painter.rect_stroke(
                                draw_rect.expand(2.5),
                                CornerRadius::same(2),
                                Stroke::new(1.8, pal.selected),
                                StrokeKind::Outside,
                            );
                        }
                    }

                    // Shift+Click: place a new number with selected border style & optional group
                    if shift_down
                        && response.clicked()
                        && let Some(pos) = response.interact_pointer_pos()
                        && img_rect.contains(pos)
                    {
                        let (ix, iy) = img_pos_from_screen(pos);
                        self.push_numbering_undo(page_idx);
                        let id = self.next_numbering_id;
                        self.next_numbering_id += 1;
                        let assigned = self.numbering_next_num.max(1);
                        self.numbering_next_num = assigned.saturating_add(1);
                        let group = if self.numbering_assign_group_on_create {
                            self.numbering_active_group.clone()
                        } else {
                            None
                        };
                        items_snapshot.push(NumberingItem {
                            id,
                            x: ix,
                            y: iy,
                            box_rect: None,
                            anchor: None,
                            number: Some(assigned),
                            style: self.numbering_create_style,
                            custom_color: None,
                            group,
                        });
                        self.numbering_pages.insert(page_idx, items_snapshot);
                        self.selected_numbering_id = Some(id);
                        self.status_message = format!(
                            "넘버링 #{assigned} 생성 (다음: {})",
                            self.numbering_next_num
                        );
                    } else if response.drag_started_by(egui::PointerButton::Primary)
                        && !shift_down
                        && let Some(origin) = ui
                            .input(|i| i.pointer.press_origin())
                            .or_else(|| response.interact_pointer_pos())
                        && let Some((hit_id, _)) = num_hit_rects
                            .iter()
                            .rev()
                            .find(|(_, r)| r.expand(4.0).contains(origin))
                            .copied()
                        && let Some(it) = items_snapshot.iter().find(|x| x.id == hit_id)
                    {
                        self.push_numbering_undo(page_idx);
                        self.selected_numbering_id = Some(hit_id);
                        self.numbering_drag = Some((hit_id, (it.x, it.y), it.box_rect, origin));
                    } else if response.clicked()
                        && !shift_down
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        let hit_id = num_hit_rects
                            .iter()
                            .rev()
                            .find(|(_, r)| r.expand(4.0).contains(pos))
                            .map(|(id, _)| *id);
                        if ctrl_down {
                            if let Some(id) = hit_id
                                && !self.checked_numbering_ids.insert(id)
                            {
                                self.checked_numbering_ids.remove(&id);
                            }
                        } else {
                            self.selected_numbering_id = hit_id;
                            if let Some(id) = hit_id
                                && let Some(it) = items_snapshot.iter().find(|x| x.id == id)
                            {
                                let (bw, bh) =
                                    it.box_rect.map_or((80.0, 50.0), |(x0, y0, x1, y1)| {
                                        ((x1 - x0).abs(), (y1 - y0).abs())
                                    });
                                self.focus_image_point(
                                    it.x,
                                    it.y,
                                    bw,
                                    bh,
                                    self.auto_zoom_on_select,
                                );
                                ui.ctx().request_repaint();
                            }
                        }
                    }

                    if let Some((drag_id, orig_xy, orig_box, start_scr)) = self.numbering_drag {
                        if ui.input(|i| i.pointer.primary_down()) {
                            if let Some(cur) = ui.input(|i| i.pointer.latest_pos()) {
                                let d = (cur - start_scr) / self.zoom;
                                if let Some(list) = self.numbering_pages.get_mut(&page_idx)
                                    && let Some(it) = list.iter_mut().find(|x| x.id == drag_id)
                                {
                                    it.x = (orig_xy.0 + d.x).clamp(0.0, img_dims.0);
                                    it.y = (orig_xy.1 + d.y).clamp(0.0, img_dims.1);
                                    if let Some((bx0, by0, bx1, by1)) = orig_box {
                                        it.box_rect = Some((
                                            (bx0 + d.x).clamp(0.0, img_dims.0),
                                            (by0 + d.y).clamp(0.0, img_dims.1),
                                            (bx1 + d.x).clamp(0.0, img_dims.0),
                                            (by1 + d.y).clamp(0.0, img_dims.1),
                                        ));
                                    }
                                }
                            }
                        } else {
                            self.numbering_drag = None;
                        }
                    }

                    // Bottom-right zoom/coordinate HUD
                    let hud_text = match self.hover_canvas_coords {
                        Some((cx, cy)) => format!("넘버링 · {:.0}% · {cx}, {cy} px", self.zoom * 100.0),
                        None => format!("넘버링 · {:.0}%", self.zoom * 100.0),
                    };
                    let hud_galley = painter.layout_no_wrap(
                        hud_text,
                        FontId::monospace(11.0),
                        Color32::WHITE,
                    );
                    let hud_rect = Rect::from_min_size(
                        Pos2::new(
                            avail_rect.max.x - hud_galley.size().x - 24.0,
                            avail_rect.max.y - hud_galley.size().y - 18.0,
                        ),
                        hud_galley.size() + Vec2::new(14.0, 8.0),
                    );
                    painter.rect_filled(
                        hud_rect,
                        CornerRadius::same(4),
                        Color32::from_rgba_unmultiplied(15, 23, 42, 200),
                    );
                    painter.galley(hud_rect.min + Vec2::new(7.0, 4.0), hud_galley, Color32::WHITE);
                    return;
                }

                // Draw & interact with user-defined exclusion rectangles (4-1, 4-2)
                if self.show_exclusion_zones {
                    let excl_list = self
                        .user_exclusions
                        .get(&page_idx)
                        .cloned()
                        .unwrap_or_default();
                    let hover_pos = response.hover_pos();
                    let mut hovered_excl: Option<(usize, RectDragHandle)> = None;
                    if let Some(hp) = hover_pos
                        && self.exclusion_drag.is_none()
                    {
                        for z in excl_list.iter().rev() {
                            let srect =
                                Rect::from_min_max(to_screen(z.x0, z.y0), to_screen(z.x1, z.y1));
                            if let Some(handle) = hit_test_exclusion_handle(hp, srect, 9.0) {
                                hovered_excl = Some((z.id, handle));
                                break;
                            }
                        }
                    }
                    if let Some((_, handle)) = hovered_excl {
                        let icon = match handle {
                            RectDragHandle::Left | RectDragHandle::Right => {
                                egui::CursorIcon::ResizeHorizontal
                            }
                            RectDragHandle::Top | RectDragHandle::Bottom => {
                                egui::CursorIcon::ResizeVertical
                            }
                            RectDragHandle::TopLeft | RectDragHandle::BottomRight => {
                                egui::CursorIcon::ResizeNwSe
                            }
                            RectDragHandle::TopRight | RectDragHandle::BottomLeft => {
                                egui::CursorIcon::ResizeNeSw
                            }
                            RectDragHandle::Move => egui::CursorIcon::Grab,
                        };
                        ui.ctx().set_cursor_icon(icon);
                    }
                    if self.exclusion_drag.is_none()
                        && !ctrl_down
                        && !alt_down
                        && !shift_down
                        && response.drag_started_by(egui::PointerButton::Primary)
                        && let Some(origin) = ui
                            .input(|i| i.pointer.press_origin())
                            .or_else(|| response.interact_pointer_pos())
                    {
                        for z in excl_list.iter().rev() {
                            let srect =
                                Rect::from_min_max(to_screen(z.x0, z.y0), to_screen(z.x1, z.y1));
                            if let Some(handle) = hit_test_exclusion_handle(origin, srect, 9.0) {
                                self.selected_exclusion_id = Some(z.id);
                                self.exclusion_drag = Some((z.id, handle, z.as_tuple(), origin));
                                self.canvas_badge_menu = None;
                                break;
                            }
                        }
                    }
                    if let Some((drag_id, handle, orig_box, start_scr)) = self.exclusion_drag {
                        if ui.input(|i| i.pointer.primary_down()) {
                            if let Some(cur) = ui.input(|i| i.pointer.latest_pos()) {
                                let delta_img = (cur - start_scr) / self.zoom;
                                let next_box = apply_exclusion_drag(
                                    orig_box,
                                    handle,
                                    delta_img,
                                    img_dims,
                                    16.0,
                                );
                                if let Some(list) = self.user_exclusions.get_mut(&page_idx)
                                    && let Some(z) = list.iter_mut().find(|r| r.id == drag_id)
                                {
                                    z.x0 = next_box.0;
                                    z.y0 = next_box.1;
                                    z.x1 = next_box.2;
                                    z.y1 = next_box.3;
                                }
                            }
                        } else {
                            self.exclusion_drag = None;
                        }
                    }
                    for z in &excl_list {
                        let srect =
                            Rect::from_min_max(to_screen(z.x0, z.y0), to_screen(z.x1, z.y1));
                        let is_sel = self.selected_exclusion_id == Some(z.id);
                        let is_hov = hovered_excl.is_some_and(|(id, _)| id == z.id);
                        paint_exclusion_rect(
                            &painter,
                            srect,
                            &format!("미인식 #{}", z.id),
                            is_sel,
                            is_hov,
                        );
                    }
                }

                if let Some(session) = self.session.as_ref()
                    && let Some(page) = session.document.pages.get(page_idx)
                {
                    let img_origin_vec = img_rect.min.to_vec2();
                    if has_active_arrivals {
                        self.badge_layout_cache = None;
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
                                if !self.is_gauge_visible(it.gauge.as_deref()) {
                                    return None;
                                }
                                live_reveal_progress(&self.item_arrivals, page_idx, it.id, now)?;
                                finite_bbox(&it.polygon).map(|(x0, y0, x1, y1)| {
                                    Rect::from_min_max(to_screen(x0, y0), to_screen(x1, y1))
                                        .expand(4.0)
                                })
                            })
                            .collect();

                        let ms = self.marking_scale.clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE);
                        let font_size = (13.0 * self.zoom.clamp(0.7, 1.3) * ms).clamp(9.0, 38.0);
                        let badge_pad = Vec2::new(10.0 * ms, 4.0 * ms);
                        let layout_bounds = img_rect.expand(56.0);
                        let mut placed_badges: Vec<Rect> = Vec::with_capacity(page.items.len());
                        let mut placed_leaders: Vec<(Pos2, Pos2)> =
                            Vec::with_capacity(page.items.len() * 2);
                        let mut deferred_dimmed = Vec::new();

                        let outline_only = self.badge_outline_only;
                        let badge_text_color = |gauge_color: Color32, reveal: f32| {
                            let base = if outline_only {
                                gauge_color
                            } else {
                                Color32::WHITE
                            };
                            let ease = 1.0 - (1.0 - reveal.clamp(0.0, 1.0)).powi(3);
                            let alpha = ((255.0 * ease).round().clamp(0.0, 255.0)) as u8;
                            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha)
                        };

                        for (idx, item) in page.items.iter().enumerate() {
                            if !self.is_gauge_visible(item.gauge.as_deref()) {
                                continue;
                            }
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
                            let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon)
                            else {
                                continue;
                            };
                            let screen_box = Rect::from_min_max(
                                to_screen(min_x, min_y),
                                to_screen(max_x, max_y),
                            );
                            let color = pal.gauge_color(item.gauge.as_deref());
                            let label = format_overlay_label(item, self.show_text_with_gauge);
                            let galley = painter.layout_no_wrap(
                                label,
                                FontId::proportional(font_size),
                                badge_text_color(color, reveal),
                            );
                            let badge_size = galley.size() + badge_pad;
                            let layout = compute_badge_layout(
                                screen_box,
                                badge_size,
                                layout_bounds,
                                idx,
                                &dim_obstacles,
                                &placed_badges,
                                &placed_leaders,
                            );
                            let br = layout.badge_rect;
                            let anc = layout.leader_pts.first().copied().unwrap_or(screen_box.center());
                            self.last_placed_badges.insert(
                                (page_idx, item.id),
                                (
                                    (
                                        (br.min.x - img_rect.min.x) / self.zoom,
                                        (br.min.y - img_rect.min.y) / self.zoom,
                                        (br.max.x - img_rect.min.x) / self.zoom,
                                        (br.max.y - img_rect.min.y) / self.zoom,
                                    ),
                                    (
                                        (anc.x - img_rect.min.x) / self.zoom,
                                        (anc.y - img_rect.min.y) / self.zoom,
                                    ),
                                ),
                            );
                            placed_badges.push(layout.badge_rect);
                            for seg in layout.leader_pts.windows(2) {
                                placed_leaders.push((seg[0], seg[1]));
                            }
                            hit_entries.push((item.id, screen_box, layout.badge_rect));
                            active_prepared.push(PreparedOverlay {
                                item_idx: idx,
                                item_id: item.id,
                                reveal,
                                badge_rect: layout.badge_rect,
                                leader_pts: layout.leader_pts,
                                galley,
                                color,
                            });
                        }
                        for (idx, item, reveal) in deferred_dimmed {
                            if let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) {
                                let screen_box = Rect::from_min_max(
                                    to_screen(min_x, min_y),
                                    to_screen(max_x, max_y),
                                );
                                let color = pal.gauge_color(item.gauge.as_deref());
                                let label = format_overlay_label(item, self.show_text_with_gauge);
                                let galley = painter.layout_no_wrap(
                                    label,
                                    FontId::proportional(font_size),
                                    badge_text_color(color, reveal),
                                );
                                let badge_size = galley.size() + badge_pad;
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
                                active_prepared.push(PreparedOverlay {
                                    item_idx: idx,
                                    item_id: item.id,
                                    reveal,
                                    badge_rect: layout.badge_rect,
                                    leader_pts: layout.leader_pts,
                                    galley,
                                    color,
                                });
                            }
                        }
                        active_visible_ids = Some(visible_ids);
                    } else {
                        let revision = session.revision();
                        let zoom_bits = cur_zoom.to_bits();
                        let marking_scale_bits = self.marking_scale.to_bits();
                        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
                        let mut hidden_sorted: Vec<Option<String>> =
                            self.hidden_gauges.iter().cloned().collect();
                        hidden_sorted.sort();
                        let selected_sorted = session.selected_ids_sorted();

                        let cache_hit = self.badge_layout_cache.as_ref().is_some_and(|cached| {
                            if cached.key.page_idx != page_idx
                                || cached.key.revision != revision
                                || cached.key.zoom_bits != zoom_bits
                                || cached.key.marking_scale_bits != marking_scale_bits
                                || cached.key.ppp_bits != ppp_bits
                                || cached.key.theme_mode != self.theme_mode
                                || cached.key.show_overlay != self.show_overlay
                                || cached.key.show_text_with_gauge != self.show_text_with_gauge
                                || cached.key.badge_outline_only != self.badge_outline_only
                                || cached.key.filter != session.filter
                                || cached.key.search_query != self.search_query
                                || cached.key.hidden_gauges != hidden_sorted
                            {
                                return false;
                            }
                            let mut extra_sel = cached.key.extra_selected_ids.iter().copied();
                            for &id in &selected_sorted {
                                    if (!self.show_overlay || !cached.visible_ids.contains(&id))
                                        && extra_sel.next() != Some(id)
                                    {
                                        return false;
                                    }
                            }
                            extra_sel.next().is_none()
                        });

                        if !cache_hit {
                            let initial_selected_set: HashSet<usize> =
                                selected_sorted.iter().copied().collect();
                            let visible_ids: HashSet<usize> = session
                                .visible_items_filtered(page_idx, &self.search_query)
                                .into_iter()
                                .map(|it| it.id)
                                .collect();
                            let extra_selected_ids: Vec<usize> = selected_sorted
                                .iter()
                                .copied()
                                .filter(|id| !self.show_overlay || !visible_ids.contains(id))
                                .collect();

                            let to_rel = |x: f32, y: f32| Pos2::new(x * cur_zoom, y * cur_zoom);
                            let dim_obstacles: Vec<Option<Rect>> = page
                                .items
                                .iter()
                                .map(|it| {
                                    if !self.is_gauge_visible(it.gauge.as_deref()) {
                                        return None;
                                    }
                                    finite_bbox(&it.polygon).map(|(x0, y0, x1, y1)| {
                                        Rect::from_min_max(to_rel(x0, y0), to_rel(x1, y1))
                                            .expand(4.0)
                                    })
                                })
                                .collect();

                            let ms = self.marking_scale.clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE);
                            let font_size =
                                (13.0 * cur_zoom.clamp(0.7, 1.3) * ms).clamp(9.0, 38.0);
                            let badge_pad = Vec2::new(10.0 * ms, 4.0 * ms);
                            let layout_bounds = Rect::from_min_size(Pos2::ZERO, draw_size).expand(56.0);
                            let mut placed_badges: Vec<Rect> = Vec::with_capacity(page.items.len());
                            let mut placed_leaders: Vec<(Pos2, Pos2)> =
                                Vec::with_capacity(page.items.len() * 2);
                            let mut deferred_dimmed = Vec::new();
                            let mut cached_entries = Vec::with_capacity(page.items.len());

                            let outline_only = self.badge_outline_only;
                            let badge_text_color = |gauge_color: Color32| {
                                if outline_only {
                                    gauge_color
                                } else {
                                    Color32::WHITE
                                }
                            };

                            for (idx, item) in page.items.iter().enumerate() {
                                if !self.is_gauge_visible(item.gauge.as_deref()) {
                                    continue;
                                }
                                let is_selected = initial_selected_set.contains(&item.id);
                                let is_dimmed = !visible_ids.contains(&item.id);
                                if !self.show_overlay && !is_selected {
                                    continue;
                                }
                                if is_dimmed {
                                    if is_selected {
                                        deferred_dimmed.push((idx, item));
                                    }
                                    continue;
                                }
                                let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon)
                                else {
                                    continue;
                                };
                                let rel_box = Rect::from_min_max(
                                    to_rel(min_x, min_y),
                                    to_rel(max_x, max_y),
                                );
                                let color = pal.gauge_color(item.gauge.as_deref());
                                let label = format_overlay_label(item, self.show_text_with_gauge);
                                let galley = painter.layout_no_wrap(
                                    label,
                                    FontId::proportional(font_size),
                                    badge_text_color(color),
                                );
                                let badge_size = galley.size() + badge_pad;
                                let layout = compute_badge_layout(
                                    rel_box,
                                    badge_size,
                                    layout_bounds,
                                    idx,
                                    &dim_obstacles,
                                    &placed_badges,
                                    &placed_leaders,
                                );
                                let br = layout.badge_rect;
                                let anc = layout.leader_pts.first().copied().unwrap_or(rel_box.center());
                                self.last_placed_badges.insert(
                                    (page_idx, item.id),
                                    (
                                        (
                                            br.min.x / cur_zoom,
                                            br.min.y / cur_zoom,
                                            br.max.x / cur_zoom,
                                            br.max.y / cur_zoom,
                                        ),
                                        (anc.x / cur_zoom, anc.y / cur_zoom),
                                    ),
                                );
                                placed_badges.push(layout.badge_rect);
                                for seg in layout.leader_pts.windows(2) {
                                    placed_leaders.push((seg[0], seg[1]));
                                }
                                cached_entries.push(CachedOverlayEntry {
                                    item_idx: idx,
                                    item_id: item.id,
                                    rel_screen_box: rel_box,
                                    rel_badge_rect: layout.badge_rect,
                                    rel_leader_pts: layout.leader_pts,
                                    galley,
                                    color,
                                });
                            }
                            for (idx, item) in deferred_dimmed {
                                if let Some((min_x, min_y, max_x, max_y)) =
                                    finite_bbox(&item.polygon)
                                {
                                    let rel_box = Rect::from_min_max(
                                        to_rel(min_x, min_y),
                                        to_rel(max_x, max_y),
                                    );
                                    let color = pal.gauge_color(item.gauge.as_deref());
                                    let label =
                                        format_overlay_label(item, self.show_text_with_gauge);
                                    let galley = painter.layout_no_wrap(
                                        label,
                                        FontId::proportional(font_size),
                                        badge_text_color(color),
                                    );
                                    let badge_size = galley.size() + badge_pad;
                                    let layout = compute_badge_layout(
                                        rel_box,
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
                                    cached_entries.push(CachedOverlayEntry {
                                        item_idx: idx,
                                        item_id: item.id,
                                        rel_screen_box: rel_box,
                                        rel_badge_rect: layout.badge_rect,
                                        rel_leader_pts: layout.leader_pts,
                                        galley,
                                        color,
                                    });
                                }
                            }

                            self.badge_layout_cache = Some(CachedCanvasLayout {
                                key: CanvasLayoutKey {
                                    page_idx,
                                    revision,
                                    zoom_bits,
                                    marking_scale_bits,
                                    ppp_bits,
                                    theme_mode: self.theme_mode,
                                    show_overlay: self.show_overlay,
                                    show_text_with_gauge: self.show_text_with_gauge,
                                    badge_outline_only: self.badge_outline_only,
                                    filter: session.filter,
                                    search_query: self.search_query.clone(),
                                    hidden_gauges: hidden_sorted,
                                    extra_selected_ids,
                                },
                                visible_ids,
                                entries: cached_entries,
                            });
                        }

                        if let Some(cached) = self.badge_layout_cache.as_ref() {
                            hit_entries.reserve(cached.entries.len());
                            for entry in &cached.entries {
                                hit_entries.push((
                                    entry.item_id,
                                    entry.rel_screen_box.translate(img_origin_vec),
                                    entry.rel_badge_rect.translate(img_origin_vec),
                                ));
                            }
                            using_cached_layout = true;
                        }
                    }
                }

                // Handle Alt+Drag manual marking, Ctrl+Drag marquee, and click / right-click badge dropdown.
                let mut skip_badge_menu_this_frame = false;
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
                            let rules = RuleEngine::from_approved_file(&self.rules_path).ok();
                            let engine_ref: Option<&dyn OcrEngine> = self
                                .cached_engine
                                .as_ref()
                                .filter(|(dir, _)| dir == &self.assets_dir)
                                .map(|(_, engine)| engine.as_ref() as &dyn OcrEngine);
                            let gen_override = self.general_tolerance_override;
                            if let Some(session) = self.session.as_mut()
                                && let Some(outcome) = session.add_manual_item_from_bbox_with_learning(
                                    page_idx,
                                    img_bbox,
                                    rules.as_ref(),
                                    engine_ref,
                                    gen_override,
                                    Some(&self.learning_store),
                                )
                            {
                                self.show_overlay = true;
                                self.hidden_gauges.remove(&outcome.assigned_gauge);
                                if self.pending_marking.is_none() {
                                    self.scan_hud = None;
                                }
                                self.draft_key = None;
                                self.loupe_cache = None;
                                self.scroll_list_to_selected = true;
                                self.right_panel_tab = RightPanelTab::Dimensions;
                                self.canvas_badge_menu = None;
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
                            self.right_panel_tab = RightPanelTab::Dimensions;
                            self.status_message = if count > 0 {
                                format!("영역 드래그로 마킹 {count}건 선택")
                            } else {
                                "선택 영역 안에 마킹이 없습니다.".to_owned()
                            };
                        } else {
                            let hit_id = hit_test_screen_markings(cur, &hit_entries).or_else(|| {
                                let ix = (cur.x - img_rect.min.x) / self.zoom;
                                let iy = (cur.y - img_rect.min.y) / self.zoom;
                                self.session
                                    .as_ref()?
                                    .hit_test_item(page_idx, ix, iy)
                                    .filter(|&id| self.is_item_gauge_visible(page_idx, id))
                            });
                            if let Some(hit_id) = hit_id
                                && let Some(session) = self.session.as_mut()
                            {
                                session.toggle_item_selection(hit_id);
                                self.draft_key = None;
                                self.scroll_list_to_selected = true;
                                self.right_panel_tab = RightPanelTab::Dimensions;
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
                        self.session
                            .as_ref()?
                            .hit_test_item(page_idx, ix, iy)
                            .filter(|&id| self.is_item_gauge_visible(page_idx, id))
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
                            let (prev_zoom, prev_pan) = (self.zoom, self.pan);
                            self.focus_item_by_id(page_idx, hit_id, self.auto_zoom_on_select);
                            if (self.zoom - prev_zoom).abs() > 1e-4
                                || (self.pan - prev_pan).length() > 0.5
                            {
                                skip_badge_menu_this_frame = true;
                                ui.ctx().request_repaint();
                            }
                        }
                        self.draft_key = None;
                        self.scroll_list_to_selected = true;
                        self.right_panel_tab = RightPanelTab::Dimensions;
                        if !self.show_overlay {
                            ui.ctx().request_repaint();
                        }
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
                        self.session
                            .as_ref()?
                            .hit_test_item(page_idx, ix, iy)
                            .filter(|&id| self.is_item_gauge_visible(page_idx, id))
                    });
                    if let Some(hit_id) = hit_id {
                        if let Some(session) = self.session.as_mut()
                            && !session.is_item_selected(hit_id)
                        {
                            session.select_single_item(Some(hit_id));
                        }
                        self.canvas_badge_menu = Some((page_idx, hit_id));
                        let (prev_zoom, prev_pan) = (self.zoom, self.pan);
                        self.focus_item_by_id(page_idx, hit_id, self.auto_zoom_on_select);
                        if (self.zoom - prev_zoom).abs() > 1e-4
                            || (self.pan - prev_pan).length() > 0.5
                        {
                            skip_badge_menu_this_frame = true;
                            ui.ctx().request_repaint();
                        }
                        self.draft_key = None;
                        self.scroll_list_to_selected = true;
                        self.right_panel_tab = RightPanelTab::Dimensions;
                        if !self.show_overlay {
                            ui.ctx().request_repaint();
                        }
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
                                self.session
                                    .as_ref()?
                                    .hit_test_item(page_idx, ix, iy)
                                    .filter(|&id| self.is_item_gauge_visible(page_idx, id))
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
                    let img_origin_vec = img_rect.min.to_vec2();
                    let cached_opt = if using_cached_layout {
                        self.badge_layout_cache
                            .as_ref()
                            .filter(|c| c.key.page_idx == page_idx)
                    } else {
                        None
                    };
                    let selected_ids_now: HashSet<usize> = session
                        .selected_ids_sorted()
                        .into_iter()
                        .chain(marquee_preview_set.iter().copied())
                        .collect();
                    let fallback_visible_ids;
                    let visible_ids: &HashSet<usize> = if let Some(cached) = cached_opt {
                        &cached.visible_ids
                    } else if let Some(ref vis) = active_visible_ids {
                        vis
                    } else {
                        fallback_visible_ids = session
                            .visible_items_filtered(page_idx, &self.search_query)
                            .into_iter()
                            .map(|it| it.id)
                            .collect();
                        &fallback_visible_ids
                    };

                    if self.spotlight_selected
                        && self.show_overlay
                        && self.marquee_drag.is_none()
                        && self.add_marking_drag.is_none()
                        && selected_ids_now.len() == 1
                        && let Some(sel_item) = session.selected_item()
                        && self.is_gauge_visible(sel_item.gauge.as_deref())
                        && live_reveal_progress(&self.item_arrivals, page_idx, sel_item.id, now)
                            .is_some()
                        && let Some((bx0, by0, bx1, by1)) = finite_bbox(&sel_item.polygon)
                    {
                        let mut focus_screen =
                            Rect::from_min_max(to_screen(bx0, by0), to_screen(bx1, by1));
                        if let Some(cached) = cached_opt {
                            if let Some(placed) =
                                cached.entries.iter().find(|p| p.item_id == sel_item.id)
                            {
                                focus_screen = focus_screen
                                    .union(placed.rel_badge_rect.translate(img_origin_vec));
                            }
                        } else if let Some(placed) =
                            active_prepared.iter().find(|p| p.item_id == sel_item.id)
                        {
                            focus_screen = focus_screen.union(placed.badge_rect);
                        }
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
                    if self.show_overlay {
                        for pass_dimmed in [true, false] {
                            for item in &page.items {
                                if !gauge_is_visible(&self.hidden_gauges, item.gauge.as_deref()) {
                                    continue;
                                }
                                let Some(reveal) =
                                    live_reveal_progress(&self.item_arrivals, page_idx, item.id, now)
                                else {
                                    continue;
                                };
                                let is_selected = selected_ids_now.contains(&item.id);
                                let is_hovered = effective_hovered_id == Some(item.id);
                                let is_dimmed = !visible_ids.contains(&item.id);
                                if !is_selected && !is_hovered && is_dimmed == pass_dimmed {
                                    paint_item_polygon(
                                        &painter,
                                        item,
                                        false,
                                        false,
                                        is_dimmed,
                                        self.badge_outline_only,
                                        reveal,
                                        self.marking_scale,
                                        pal,
                                        &to_screen,
                                    );
                                }
                            }
                        }
                    }

                    if let Some(cached) = cached_opt {
                        let mut pts_buf = [Pos2::ZERO; 3];
                        let translate_pts = |src: &[Pos2], dst: &mut [Pos2; 3]| -> usize {
                            let n = src.len().min(3);
                            for (dst_pt, &src_pt) in dst.iter_mut().zip(src.iter()).take(n) {
                                *dst_pt = src_pt + img_origin_vec;
                            }
                            n
                        };
                        // Layer 2: Normal CAD leader lines underneath ALL badges.
                        for entry in cached.entries.iter().filter(|e| {
                            !selected_ids_now.contains(&e.item_id)
                                && effective_hovered_id != Some(e.item_id)
                        }) {
                            let n = translate_pts(&entry.rel_leader_pts, &mut pts_buf);
                            paint_item_leader(
                                &painter,
                                &pts_buf[..n],
                                entry.color,
                                false,
                                false,
                                1.0,
                                self.marking_scale,
                            );
                        }
                        // Layer 3: Normal pill badges cleanly above all leaders.
                        for entry in cached.entries.iter().filter(|e| {
                            !selected_ids_now.contains(&e.item_id)
                                && effective_hovered_id != Some(e.item_id)
                        }) {
                            paint_item_badge(
                                &painter,
                                entry.rel_badge_rect.translate(img_origin_vec),
                                Arc::clone(&entry.galley),
                                entry.color,
                                false,
                                self.badge_outline_only,
                                1.0,
                                self.marking_scale,
                                pal,
                            );
                        }
                        // Layer 4: Hovered, then Selected items (polygon + leader + badge) crisp on top.
                        for pass_selected in [false, true] {
                            for entry in cached.entries.iter().filter(|e| {
                                let is_sel = selected_ids_now.contains(&e.item_id);
                                let is_hov = effective_hovered_id == Some(e.item_id);
                                if pass_selected {
                                    is_sel
                                } else {
                                    is_hov && !is_sel
                                }
                            }) {
                                let Some(item) = page.items.get(entry.item_idx) else {
                                    continue;
                                };
                                let is_sel = selected_ids_now.contains(&entry.item_id);
                                let is_hov = effective_hovered_id == Some(entry.item_id);
                                paint_item_polygon(
                                    &painter,
                                    item,
                                    is_sel,
                                    is_hov,
                                    false,
                                    self.badge_outline_only,
                                    1.0,
                                    self.marking_scale,
                                    pal,
                                    &to_screen,
                                );
                                let n = translate_pts(&entry.rel_leader_pts, &mut pts_buf);
                                paint_item_leader(
                                    &painter,
                                    &pts_buf[..n],
                                    entry.color,
                                    is_sel,
                                    is_hov,
                                    1.0,
                                    self.marking_scale,
                                );
                                paint_item_badge(
                                    &painter,
                                    entry.rel_badge_rect.translate(img_origin_vec),
                                    Arc::clone(&entry.galley),
                                    entry.color,
                                    is_sel,
                                    self.badge_outline_only,
                                    1.0,
                                    self.marking_scale,
                                    pal,
                                );
                            }
                        }
                    } else {
                        // Layer 2: Normal CAD leader lines underneath ALL badges.
                        for entry in active_prepared.iter().filter(|e| {
                            !selected_ids_now.contains(&e.item_id)
                                && effective_hovered_id != Some(e.item_id)
                        }) {
                            paint_item_leader(
                                &painter,
                                &entry.leader_pts,
                                entry.color,
                                false,
                                false,
                                entry.reveal,
                                self.marking_scale,
                            );
                        }
                        // Layer 3: Normal pill badges cleanly above all leaders.
                        for entry in active_prepared.iter().filter(|e| {
                            !selected_ids_now.contains(&e.item_id)
                                && effective_hovered_id != Some(e.item_id)
                        }) {
                            paint_item_badge(
                                &painter,
                                entry.badge_rect,
                                Arc::clone(&entry.galley),
                                entry.color,
                                false,
                                self.badge_outline_only,
                                entry.reveal,
                                self.marking_scale,
                                pal,
                            );
                        }
                        // Layer 4: Hovered, then Selected items (polygon + leader + badge) crisp on top.
                        for pass_selected in [false, true] {
                            for entry in active_prepared.iter().filter(|e| {
                                let is_sel = selected_ids_now.contains(&e.item_id);
                                let is_hov = effective_hovered_id == Some(e.item_id);
                                if pass_selected {
                                    is_sel
                                } else {
                                    is_hov && !is_sel
                                }
                            }) {
                                let Some(item) = page.items.get(entry.item_idx) else {
                                    continue;
                                };
                                let is_sel = selected_ids_now.contains(&entry.item_id);
                                let is_hov = effective_hovered_id == Some(entry.item_id);
                                paint_item_polygon(
                                    &painter,
                                    item,
                                    is_sel,
                                    is_hov,
                                    false,
                                    self.badge_outline_only,
                                    entry.reveal,
                                    self.marking_scale,
                                    pal,
                                    &to_screen,
                                );
                                paint_item_leader(
                                    &painter,
                                    &entry.leader_pts,
                                    entry.color,
                                    is_sel,
                                    is_hov,
                                    entry.reveal,
                                    self.marking_scale,
                                );
                                paint_item_badge(
                                    &painter,
                                    entry.badge_rect,
                                    Arc::clone(&entry.galley),
                                    entry.color,
                                    is_sel,
                                    self.badge_outline_only,
                                    entry.reveal,
                                    self.marking_scale,
                                    pal,
                                );
                            }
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
                if !skip_badge_menu_this_frame
                    && let Some((menu_page, anchor_id)) = self.canvas_badge_menu
                {
                    let selected_count = self.session.as_ref().map_or(0, |s| s.selected_count());
                    let anchor_selected = self
                        .session
                        .as_ref()
                        .is_some_and(|s| s.is_item_selected(anchor_id));
                    let anchor_badge = hit_entries
                        .iter()
                        .find(|(id, _, _)| *id == anchor_id)
                        .map(|(_, _, badge_rect)| *badge_rect);

                    if menu_page != page_idx
                        || self.is_busy()
                        || self.scan_hud.is_some()
                        || selected_count == 0
                        || !anchor_selected
                        || anchor_badge.is_none()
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
                                let changed = session.set_items_status(
                                    page_idx,
                                    &ids,
                                    InspectionStatus::Confirmed,
                                );
                                self.status_message = if ids.len() > 1 {
                                    format!("선택 {changed}건 확정 완료")
                                } else {
                                    format!("항목 #{anchor_id} 확정 완료")
                                };
                            }
                            self.canvas_badge_menu = None;
                        } else if do_delete {
                            self.canvas_badge_menu = None;
                            self.delete_selected_immediately();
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

                // Helpful non-blocking banner when a drawing is loaded but not yet marked
                let is_unmarked_ready = !self.is_busy()
                    && self
                        .session
                        .as_ref()
                        .is_some_and(|s| !s.is_marked && s.has_clean_base_images);
                if is_unmarked_ready && self.right_panel_tab != RightPanelTab::Numbering {
                    let mut quick_start_marking = false;
                    let mut quick_open_help = false;
                    let banner_w = (avail_rect.width() - 40.0).clamp(320.0, 580.0);
                    let banner_pos =
                        Pos2::new(avail_rect.center().x - banner_w * 0.5, avail_rect.min.y + 12.0);
                    Area::new(Id::unique("unmarked_guide_banner"))
                        .order(Order::Foreground)
                        .fixed_pos(banner_pos)
                        .show(ui.ctx(), |ui| {
                            Frame::NONE
                                .fill(pal.card_bg)
                                .stroke(Stroke::new(1.5, pal.accent))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(12, 7))
                                .show(ui, |ui| {
                                    ui.set_max_width(banner_w);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(
                                                "2단계 준비 완료 — 우측 공통공차·제외영역 확인 후 마킹을 시작하세요",
                                            )
                                            .size(11.5)
                                            .color(pal.text),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui
                                                .small_button("? 가이드")
                                                .on_hover_text(
                                                    "처음 사용 가이드 및 기능 설명 열기 (F1)",
                                                )
                                                .clicked()
                                            {
                                                quick_open_help = true;
                                            }
                                            let start_btn = Button::new(
                                                RichText::new("마킹 시작 (F5)")
                                                    .strong()
                                                    .size(11.5)
                                                    .color(pal.accent_text),
                                            )
                                            .fill(pal.accent);
                                            if ui.add(start_btn).clicked() {
                                                quick_start_marking = true;
                                            }
                                        });
                                    });
                                });
                        });
                    if quick_start_marking {
                        self.start_marking(ui.ctx());
                    } else if quick_open_help {
                        self.open_help_modal(HelpTab::QuickStart);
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

        if self.show_settings_modal {
            let mut open = self.show_settings_modal;
            egui::Window::new("환경 설정")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(640.0)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    self.render_settings_body(ui, pal);
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("닫기").clicked() {
                            self.show_settings_modal = false;
                        }
                    });
                });
            if !self.show_settings_modal {
                open = false;
            }
            self.show_settings_modal = open;
        }

        if self.show_print_modal {
            let mut open = self.show_print_modal;
            let mut do_print = false;
            let mut do_save_img = false;
            let info = self.session.as_ref().map(|s| {
                let total = s.document.pages.len().max(1);
                let cur = s.current_page_idx + 1;
                let name = file_label(Path::new(&s.document.source_file));
                let dims = s
                    .current_raw_page()
                    .map(|p| p.raw_image.dimensions())
                    .unwrap_or((0, 0));
                (name, cur, total, dims, s.is_marked)
            });
            egui::Window::new("인쇄")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(420.0)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    if let Some((name, cur, total, (w, h), is_marked)) = info {
                        ui.label(
                            RichText::new(format!("문서: {name} ({w} × {h} px)"))
                                .strong()
                                .size(12.5),
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new("인쇄 범위").size(12.0).color(pal.muted));
                        ui.radio_value(
                            &mut self.print_all_pages,
                            false,
                            format!("현재 페이지 ({cur}/{total}쪽)"),
                        );
                        if ui
                            .add_enabled(
                                total > 1,
                                egui::RadioButton::new(
                                    self.print_all_pages,
                                    format!("전체 페이지 (1~{total}쪽)"),
                                ),
                            )
                            .clicked()
                        {
                            self.print_all_pages = true;
                        }
                        ui.add_space(6.0);
                        ui.add_enabled(
                            is_marked,
                            egui::Checkbox::new(
                                &mut self.print_include_markings,
                                "계측기 마킹 및 라벨 포함",
                            ),
                        );
                        ui.add_enabled_ui(is_marked && self.print_include_markings, |ui| {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("인쇄 계측기 표시 크기 (기본 200%, 50~500%)")
                                    .strong()
                                    .size(12.0),
                            );
                            ui.label(
                                RichText::new(
                                    "종이 출력 시 배지가 작게 보이지 않도록 기본 200%로 설정되어 있습니다. 필요에 따라 50~500%로 조절하세요.",
                                )
                                .size(11.0)
                                .color(pal.muted),
                            );
                            let mut print_pct = self.print_marking_scale * 100.0;
                            ui.add(
                                Slider::new(
                                    &mut print_pct,
                                    (MIN_PRINT_MARKING_SCALE * 100.0)
                                        ..=(MAX_PRINT_MARKING_SCALE * 100.0),
                                )
                                .step_by(10.0)
                                .fixed_decimals(0)
                                .suffix("%"),
                            );
                            self.print_marking_scale = (print_pct / 100.0)
                                .clamp(MIN_PRINT_MARKING_SCALE, MAX_PRINT_MARKING_SCALE);
                            ui.horizontal_wrapped(|ui| {
                                for preset in PRINT_MARKING_SCALE_PRESETS {
                                    let active =
                                        (self.print_marking_scale - preset).abs() < 0.01;
                                    let btn = Button::new(
                                        RichText::new(format!("{:.0}%", preset * 100.0))
                                            .size(11.5)
                                            .color(if active {
                                                pal.accent_text
                                            } else {
                                                pal.text
                                            }),
                                    )
                                    .fill(if active {
                                        pal.accent
                                    } else {
                                        pal.surface_subtle
                                    });
                                    if ui.add(btn).clicked() {
                                        self.print_marking_scale = preset;
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                let cur_ps = self.print_marking_scale;
                                if ui
                                    .button(format!(
                                        "현재 크기({:.0}%) 기본값 저장",
                                        cur_ps * 100.0
                                    ))
                                    .clicked()
                                {
                                    self.save_print_marking_scale_default(cur_ps);
                                }
                                if ui.button("기본 복원 (200%)").clicked() {
                                    self.save_print_marking_scale_default(
                                        DEFAULT_PRINT_MARKING_SCALE,
                                    );
                                }
                            });
                            let mut outline_only = self.badge_outline_only;
                            if ui
                                .checkbox(
                                    &mut outline_only,
                                    "계측기 배경 없이 테두리만 표시",
                                )
                                .on_hover_text(
                                    "도면선 가림을 줄이기 위해 배지 배경을 투명하게 두고 색상 테두리와 글자만 인쇄합니다",
                                )
                                .changed()
                            {
                                self.set_badge_outline_only(outline_only);
                            }
                        });
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Windows 사진 인쇄 마법사(대화상자)로 전달하거나 고해상도 PNG로 저장합니다.",
                            )
                            .size(11.0)
                            .color(pal.muted),
                        );
                        ui.separator();
                        ui.horizontal(|ui| {
                            let print_btn = Button::new(
                                RichText::new("인쇄 대화상자 열기")
                                    .strong()
                                    .color(pal.accent_text),
                            )
                            .fill(pal.accent);
                            if ui.add(print_btn).clicked() {
                                do_print = true;
                            }
                            if ui.button("인쇄용 이미지 저장...").clicked() {
                                do_save_img = true;
                            }
                            if ui.button("취소").clicked() {
                                self.show_print_modal = false;
                            }
                        });
                    } else {
                        ui.label("열려 있는 도면이 없습니다.");
                    }
                });
            if !self.show_print_modal {
                open = false;
            }
            self.show_print_modal = open;
            if do_print {
                self.execute_system_print(ctx);
            } else if do_save_img {
                self.save_print_image_to_disk();
            }
        }

        if self.show_about_modal {
            let mut open = self.show_about_modal;
            egui::Window::new("MetroMark AI 정보")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(400.0)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!("MetroMark AI v{VERSION}"))
                            .strong()
                            .size(15.0),
                    );
                    ui.label(
                        RichText::new("도면 치수 인식 및 계측기 선정 지원 워크스테이션")
                            .size(12.5)
                            .color(pal.muted),
                    );
                    ui.separator();
                    let run_mode_line = if cfg!(feature = "online-update") {
                        "• 실행 모드: 로컬 처리 · GitHub Releases 온라인 업데이트 확인 활성"
                    } else {
                        "• 실행 모드: 오프라인 전용 (외부 네트워크 호출 없음)"
                    };
                    ui.label(run_mode_line);
                    ui.label("• 지원 입력: TIFF, 다중 페이지 PDF(암호 포함), PNG/JPG/WebP/EXR");
                    ui.label("• 출력 형식: 오버레이 PNG, UTF-8 BOM CSV, results.json, 인쇄");
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(ADVISORY_NOTICE)
                            .strong()
                            .size(11.5)
                            .color(pal.review),
                    );
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("닫기").clicked() {
                            self.show_about_modal = false;
                        }
                    });
                });
            if !self.show_about_modal {
                open = false;
            }
            self.show_about_modal = open;
        }

        if self.show_help_modal {
            let mut open = self.show_help_modal;
            let mut close_clicked = false;
            egui::Window::new("MetroMark AI 사용 가이드 · 도움말")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(680.0)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "MetroMark AI v{VERSION} · 사내 오프라인 도면 계측기 워크스테이션"
                        ))
                        .strong()
                        .size(13.5),
                    );
                    ui.label(
                        RichText::new(
                            "처음 사용하는 작업자도 순서대로 따라 하며 기능과 단축키를 익힐 수 있는 안내서입니다.",
                        )
                        .size(11.5)
                        .color(pal.muted),
                    );
                    ui.add_space(6.0);
                    ui.columns(4, |cols| {
                        for (idx, tab) in HelpTab::all().into_iter().enumerate() {
                            let active = self.help_tab == tab;
                            let btn = Button::new(RichText::new(tab.title()).strong().size(12.0).color(
                                if active {
                                    pal.accent
                                } else {
                                    pal.text
                                },
                            ))
                            .fill(if active {
                                pal.accent_bg
                            } else {
                                pal.surface_subtle
                            })
                            .stroke(Stroke::new(
                                if active { 1.5 } else { 1.0 },
                                if active { pal.accent } else { pal.border },
                            ))
                            .min_size(Vec2::new(cols[idx].available_width(), 28.0));
                            if cols[idx].add(btn).clicked() {
                                self.help_tab = tab;
                            }
                        }
                    });
                    ui.separator();

                    ScrollArea::vertical()
                        .id_salt("help_modal_scroll")
                        .max_height(420.0)
                        .show(ui, |ui| match self.help_tab {
                            HelpTab::QuickStart => self.render_help_quick_start(ui, pal),
                            HelpTab::Features => self.render_help_features(ui, pal),
                            HelpTab::GaugesAndStatus => self.render_help_gauges(ui, pal),
                            HelpTab::Shortcuts => self.render_help_shortcuts(ui, pal),
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(ADVISORY_NOTICE)
                                .strong()
                                .size(11.0)
                                .color(pal.review),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("닫기 (Esc)").clicked() {
                                close_clicked = true;
                            }
                        });
                    });
                });
            if close_clicked || !self.show_help_modal {
                open = false;
            }
            self.show_help_modal = open;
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

        if self.post_save_numbering_modal {
            let mut open = true;
            let mut choice: Option<bool> = None;
            egui::Window::new("내보내기 완료 · 검사 및 넘버링")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("치수 계측기 저장이 완료되었습니다.");
                    ui.horizontal(|ui| {
                        let check = ui.button("Ocr-Check로 결과 검사").clicked();
                        let measure = ui.button("측정값 CSV와 대조").clicked();
                        if check || measure {
                            let csv = measure.then(|| FileDialog::new()
                                .add_filter("페이지,번호,측정값", &["csv"]).pick_file()).flatten();
                            if !measure || csv.is_some() {
                                self.check_report = check_export(&self.exported_json, csv.as_deref())
                                    .unwrap_or_else(|err| format!("검사 미완료 · {err:#}"));
                            }
                        }
                    });
                    if !self.check_report.is_empty() {
                        ScrollArea::both().max_width(580.0).max_height(230.0).show(ui, |ui| {
                            ui.label(&self.check_report);
                        });
                        ui.label("검사 결과는 참고용이며 확정 상태를 변경하지 않습니다.");
                    }
                    ui.separator();
                    ui.label(
                        "계측기 마킹 내용을 지우고 투명 배경 · 검은 테두리 칸으로 변환해 넘버링을 진행할까요?",
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("예, 넘버링 진행").strong().color(pal.accent))
                            .clicked()
                        {
                            choice = Some(true);
                        }
                        if ui.button("아니오 (계측기 화면 유지)").clicked() {
                            choice = Some(false);
                        }
                    });
                });
            if !open || choice == Some(false) {
                self.post_save_numbering_modal = false;
            } else if choice == Some(true) {
                self.post_save_numbering_modal = false;
                self.convert_gauge_boxes_to_cleared_numbering();
            }
        }

        self.update.render_modal(ctx, pal);
    }

    fn render_help_quick_start(&self, ui: &mut Ui, pal: Palette) {
        for (step, title, action, tip) in [
            (
                "STEP 1",
                "도면 파일 열기",
                "상단 '열기(Ctrl+O)'를 누르거나 TIFF · 다중 페이지 PDF · PNG · JPG · EXR 파일을 창으로 끌어다 놓으세요. 이전 작업 파일(results.json)도 바로 이어 열 수 있습니다.",
                "팁: PDF에 암호가 걸려 있으면 암호 입력 창이 자동으로 열립니다.",
            ),
            (
                "STEP 2",
                "공통공차 · 제외 영역 확인 후 자동 마킹 (F5)",
                "우측 패널 상단에서 도면 표제란의 '공통공차(예: ±0.5)'를 확인하고, 표제란/주기란 등 OCR에서 뺄 영역이 있으면 '미인식 마킹 영역'을 지정한 뒤 '마킹 시작(F5)'을 누르세요.",
                "팁: 사내 PC 오프라인 엔진만 사용하므로 도면이 외부로 전송되지 않습니다.",
            ),
            (
                "STEP 3",
                "검토 필요 항목 대조 · 수정 · 확정 (N / Enter)",
                "'다음 검토(N)' 버튼을 누르면 확인이 필요한 치수로 도면이 자동 확대됩니다. 우측 확대 미리보기(루페)와 원문(ocr_source)을 보며 계측기를 고른 뒤 Enter로 확정하세요.",
                "팁: 빠진 치수는 Alt+드래그로 즉시 추가하고, 불필요한 마킹은 Del 키로 팝업 없이 지울 수 있습니다.",
            ),
            (
                "STEP 4",
                "내보내기(Ctrl+S) · 인쇄(Ctrl+P) · 넘버링",
                "'내보내기'로 오버레이 PNG · CSV 검사표 · results.json을 저장하고, '인쇄'에서 2배(200%) 배지 크기와 테두리 전용 모드로 출력하세요. 저장 후 '넘버링' 탭에서 검사 순번을 매길 수 있습니다.",
                "팁: 넘버링 탭에서는 Shift+클릭으로 배경 없는 순번을 찍고 그룹 색상·테두리를 일괄 적용합니다.",
            ),
        ] {
            Frame::NONE
                .fill(pal.surface_subtle)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        Frame::NONE
                            .fill(pal.accent)
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(step)
                                        .strong()
                                        .size(10.5)
                                        .color(pal.accent_text),
                                );
                            });
                        ui.label(RichText::new(title).strong().size(13.0).color(pal.text));
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new(action).size(11.5).color(pal.text));
                    ui.add_space(2.0);
                    ui.label(RichText::new(tip).size(11.0).color(pal.accent));
                });
            ui.add_space(6.0);
        }

        Frame::NONE
            .fill(pal.card_bg)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("자주 묻는 질문").strong().size(12.5).color(pal.text));
                ui.add_space(4.0);
                for (q, a) in [
                    (
                        "Q. 표제란이나 주기란 글자까지 자꾸 마킹됩니다.",
                        "우측 '미인식 마킹 영역'에서 '표제란(우하)' 또는 '+ 영역 추가'를 누른 뒤 '영역 내 마킹 제거'를 클릭하세요. '기본 위치/크기 저장'을 켜두면 다음 도면에도 자동 적용됩니다.",
                    ),
                    (
                        "Q. AI가 놓친 치수를 수동으로 추가하고 싶습니다.",
                        "도면 위에서 Alt 키를 누른 채 치수 영역을 드래그하면 해당 부분만 즉시 단건 OCR로 판독해 새 마킹을 추가합니다.",
                    ),
                    (
                        "Q. 인쇄했을 때 계측기 글자가 너무 작거나 도면선을 가립니다.",
                        "인쇄(Ctrl+P) 창에서 '인쇄 계측기 표시 크기'(기본 200%, 50~500%)를 키우거나, '계측기 배경 없이 테두리만 표시'(상단 '테두리' 버튼 동일)를 켜고 인쇄하세요.",
                    ),
                ] {
                    ui.label(RichText::new(q).strong().size(11.5).color(pal.text));
                    ui.label(RichText::new(a).size(11.0).color(pal.muted));
                    ui.add_space(4.0);
                }
            });
    }

    fn render_help_features(&self, ui: &mut Ui, pal: Palette) {
        for (section, rows) in [
            (
                "상단 보기 전환 버튼",
                vec![
                    (
                        "마킹 (O)",
                        "도면 위에 표시된 모든 계측기 배지와 지시선을 한 번에 숨기거나 다시 표시해 원도면만 대조할 때 사용합니다.",
                    ),
                    (
                        "테두리",
                        "계측기 배지의 불투명 배경을 빼고 색상 테두리와 글자만 그립니다. 도면선·글자 가림을 줄이며 내보내기 PNG·인쇄에도 동일 적용됩니다.",
                    ),
                    (
                        "원문 (T)",
                        "배지 안에 계측기 이름과 OCR 인식 원문을 나란히 표시합니다(예: M.M | 57±0.02).",
                    ),
                    (
                        "집중 (H)",
                        "현재 선택한 치수와 배지만 밝게 남기고 나머지 영역을 어둡게 눌러 대형 도면에서 위치를 즉시 식별합니다.",
                    ),
                ],
            ),
            (
                "확대 · 감도 · 배지 크기 조절",
                vec![
                    (
                        "휠 (1~50%)",
                        "마우스 휠 한 칸당 확대·축소 비율(기본 25%)을 조절합니다. '설정 → 화면 · 마킹 옵션'에서 기본값으로 저장할 수 있습니다.",
                    ),
                    (
                        "선택확대 (25~400%)",
                        "우측 목록 또는 도면 배지 클릭 시 자동으로 확대되는 목표 배율(기본 150%)과 우측 확대 미리보기 범위를 조절합니다.",
                    ),
                    (
                        "마킹크기 (50~250%)",
                        "화면·PNG 내보내기에 표시되는 배지와 글자, 지시선 크기를 조절합니다. 인쇄 전용 크기는 인쇄 창(기본 200%, 50~500%)에서 별도 조절합니다.",
                    ),
                ],
            ),
            (
                "우측 3개 작업 탭",
                vec![
                    (
                        "치수·계측기 탭",
                        "공통공차 설정, 미인식 마킹 영역 관리, 상태 필터(전체/검토/자동/확정), 표시 계측기 선택, 선택 항목 편집기 및 실시간 확대 미리보기(루페)를 제공합니다.",
                    ),
                    (
                        "넘버링 탭",
                        "저장 후 또는 직접 전환해 확정 칸의 검사 순번을 매깁니다. 좌/상단 순차 생성, Shift+클릭 직접 추가, 그룹 색상·테두리, 중복(빨강)·누락 검증을 지원합니다.",
                    ),
                    (
                        "페이지 탭",
                        "다중 페이지 TIFF/PDF 도면의 각 쪽 썸네일과 페이지별 검토 진행 상태를 확인하고 즉시 전환합니다.",
                    ),
                ],
            ),
            (
                "편집 · 규칙 승인 · 업데이트",
                vec![
                    (
                        "다중 선택 / 즉시 삭제",
                        "Ctrl+드래그(또는 Ctrl+클릭)로 여러 마킹을 골라 계측기를 한 번에 바꾸거나 Delete/Backspace로 즉시 삭제할 수 있습니다. 실수는 Ctrl+Z로 되돌립니다.",
                    ),
                    (
                        "자가 학습 · 규칙 승인",
                        "자가 학습은 기본 OFF입니다. 판정 규칙(YAML) 변경은 '설정 → 판정 규칙 → 품질 승인 검토'에서 전후 비교·사유 기록 후 공식 반영됩니다.",
                    ),
                    (
                        "온라인 업데이트 알림",
                        "온라인 빌드에서 새 GitHub 릴리스가 있으면 상단 메뉴·도구모음에 주황색 알림이 표시됩니다. 기본 방산 빌드는 외부 통신 없이 완전 오프라인으로 동작합니다.",
                    ),
                ],
            ),
        ] {
            Frame::NONE
                .fill(pal.surface_subtle)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(section).strong().size(12.5).color(pal.accent));
                    ui.add_space(4.0);
                    for (name, desc) in rows {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("• {name}:"))
                                    .strong()
                                    .size(11.5)
                                    .color(pal.text),
                            );
                            ui.label(RichText::new(desc).size(11.5).color(pal.muted));
                        });
                    }
                });
            ui.add_space(6.0);
        }
    }

    fn render_help_gauges(&self, ui: &mut Ui, pal: Palette) {
        Frame::NONE
            .fill(pal.surface_subtle)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("검토 상태 색상 안내").strong().size(12.5).color(pal.text));
                ui.add_space(6.0);
                for (label, col, bg, desc) in [
                    (
                        "자동 (Auto)",
                        pal.auto,
                        pal.auto_bg,
                        "치수와 공차가 명확히 판독되어 사내 YAML 규칙에 따라 계측기가 자동 배정된 상태입니다. 확인 후 '확정' 또는 '쪽 확정'으로 마무리하세요.",
                    ),
                    (
                        "검토 필요 (NeedsReview)",
                        pal.review,
                        pal.review_bg,
                        "기하공차 프레임, 나사, 복구/보정 치수(6↔9 등), 또는 인식 신뢰도/픽셀 점검이 필요한 항목입니다. 원도면과 보정 전 OCR(ocr_source)을 꼭 대조해 확인하세요.",
                    ),
                    (
                        "확정 (Confirmed)",
                        pal.confirmed,
                        pal.confirmed_bg,
                        "작업자가 확인·수정을 마쳐 최종 승인한 상태입니다. 규칙 파일을 다시 적용해도 확정·수동 수정 항목은 보존됩니다.",
                    ),
                ] {
                    Frame::NONE
                        .fill(bg)
                        .stroke(Stroke::new(1.0, col))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(label).strong().size(12.0).color(col));
                            ui.label(RichText::new(desc).size(11.0).color(pal.text));
                        });
                    ui.add_space(4.0);
                }
            });

        ui.add_space(8.0);
        Frame::NONE
            .fill(pal.surface_subtle)
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("계측기 6종 기본 판정 안내").strong().size(12.5).color(pal.text));
                ui.label(
                    RichText::new("실제 자동 판정 기준은 현재 불러온 config/gauge_rules.yaml 규칙을 따릅니다.")
                        .size(11.0)
                        .color(pal.muted),
                );
                ui.add_space(6.0);
                for (code, title, desc) in [
                    ("M.M", "마이크로미터 (정밀 ±0.03 이하 등)", "정밀 공차 일반 치수에 우선 추천됩니다."),
                    ("V.C", "버니어 캘리퍼스 (일반 ±0.03~2.0 등)", "표준 길이·폭·지름 등 범용 치수에 추천됩니다."),
                    ("3차원", "3차원 측정기 (기하공차·각도·복합 정밀)", "위치도·직각도·진직도·동심도 등 기하공차 및 보호 치수에서 항상 선택 가능합니다."),
                    ("R.G", "반지름 게이지 (R 치수)", "도면의 R 표기(필렛·라운딩) 치수에 추천됩니다."),
                    ("C.G", "모따기 게이지 (C 치수)", "도면의 C 표기(모따기) 치수에 추천됩니다."),
                    ("줄자", "줄자 (±2.0 초과 대치수)", "자동 배정은 공차 ±2.0 이상 일반 치수로 제한되지만, 작업자가 직접 선택하면 모든 치수에서 수동 지정·확정할 수 있습니다."),
                ] {
                    let g_col = pal.gauge_color(Some(code));
                    let g_bg = pal.gauge_soft_bg(Some(code));
                    ui.horizontal_wrapped(|ui| {
                        Frame::NONE
                            .fill(g_bg)
                            .stroke(Stroke::new(1.0, g_col))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new(code).strong().size(11.5).color(g_col));
                            });
                        ui.label(RichText::new(title).strong().size(11.5).color(pal.text));
                        ui.label(RichText::new(format!("— {desc}")).size(11.0).color(pal.muted));
                    });
                    ui.add_space(3.0);
                }
            });
    }

    fn render_help_shortcuts(&self, ui: &mut Ui, pal: Palette) {
        Grid::new("shortcut_grid")
            .num_columns(2)
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                for (key, desc) in [
                    ("Ctrl + O", "도면(TIFF/PDF/이미지/EXR) 열기"),
                    (
                        "Ctrl + S",
                        "PNG / CSV / JSON 내보내기 (넘버링 탭에서는 넘버링 저장)",
                    ),
                    ("Ctrl + P", "도면 인쇄 창 열기"),
                    ("Ctrl + ,", "환경 설정 열기"),
                    ("F5", "계측기 마킹 시작 / 다시 마킹"),
                    ("F1", "MetroMark AI 사용 가이드 · 도움말 열기"),
                    ("N 또는 Space", "다음 검토 필요(NeedsReview) 항목 이동"),
                    ("Enter", "선택 항목 확정(Confirmed)"),
                    ("↑ / ↓", "우측 목록에서 이전/다음 치수 선택"),
                    ("← / →", "이전/다음 도면 페이지 이동"),
                    ("F", "선택 치수로 도면 중심 확대"),
                    ("H", "선택 치수 집중 강조(주변 어둡게) 전환"),
                    ("T", "도면 배지에 인식 원문 함께 표시 전환"),
                    ("O", "도면 위 마킹/배지 표시 전환"),
                    ("클릭 / Ctrl+클릭", "도면 마킹 선택 / 다중 토글"),
                    ("Ctrl + 드래그", "도면 영역 다중 선택 (+Shift 추가)"),
                    ("Alt + 드래그", "도면 영역 지정해 수동 마킹 추가 (단건 OCR)"),
                    (
                        "Shift + 클릭 (넘버링)",
                        "배경 없는 순수 숫자 넘버링 즉시 추가",
                    ),
                    (
                        "Delete / Backspace",
                        "선택된 마킹 또는 넘버링 즉시 삭제 (팝업 없음)",
                    ),
                    ("Ctrl + Z", "마지막 마킹/넘버링 삭제·수정 되돌리기"),
                    (
                        "마우스 휠 / 드래그 / 0",
                        "줌(1~50% 조절, 기본 25%) / 팬 / 화면 맞춤",
                    ),
                ] {
                    ui.label(RichText::new(key).strong().monospace().color(pal.accent));
                    ui.label(desc);
                    ui.end_row();
                }
                let gauge_hint: Vec<String> = self
                    .configured_gauge_list()
                    .into_iter()
                    .filter_map(|g| self.gauge_shortcuts.get(&g).map(|ch| format!("{ch}={g}")))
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
    }
}

impl eframe::App for FastOcrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_background_jobs(ui.ctx());
        self.handle_shortcuts_and_drops(ui.ctx());
        self.sync_window_title(ui.ctx());
        self.render_top_menu_bar(ui);
        self.render_top_toolbar(ui);
        self.render_bottom_status_bar(ui);
        if self.show_right_panel {
            self.render_right_dimension_panel(ui);
        }
        self.render_drawing_canvas(ui);
        self.render_overlays_and_modals(ui.ctx());
    }
}

fn render_status_filter_tab(
    ui: &mut Ui,
    label: &str,
    value: usize,
    color: Color32,
    active: bool,
    pal: Palette,
    on_click: impl FnOnce(),
) {
    let resp = ui.add(
        Button::new(
            RichText::new(format!("{label} {value}"))
                .strong()
                .size(11.5)
                .color(if active { color } else { pal.muted }),
        )
        .fill(if active {
            pal.surface_subtle
        } else {
            Color32::TRANSPARENT
        })
        .stroke(Stroke::NONE)
        .min_size(Vec2::new(ui.available_width(), 22.0)),
    );
    if active {
        let r = resp.rect;
        ui.painter().line_segment(
            [Pos2::new(r.min.x, r.max.y), Pos2::new(r.max.x, r.max.y)],
            Stroke::new(2.0, color),
        );
    }
    if resp.clicked() {
        on_click();
    }
}

type PrintPageInput = (Arc<image::RgbImage>, Option<Vec<AnnotationItem>>);

fn collect_print_page_inputs(
    session: &ReviewSession,
    all_pages: bool,
    with_markings: bool,
) -> Result<Vec<PrintPageInput>, String> {
    if session.raw_pages.is_empty() {
        return Err("인쇄할 페이지가 없습니다.".to_owned());
    }
    let indices: Vec<usize> = if all_pages {
        (0..session.raw_pages.len()).collect()
    } else {
        vec![
            session
                .current_page_idx
                .min(session.raw_pages.len().saturating_sub(1)),
        ]
    };
    let mut inputs = Vec::with_capacity(indices.len());
    for pidx in indices {
        let raw = session
            .raw_pages
            .get(pidx)
            .ok_or_else(|| format!("페이지 {} 이미지를 찾을 수 없습니다.", pidx + 1))?;
        let items = if with_markings {
            let page_ann = session
                .document
                .pages
                .get(pidx)
                .ok_or_else(|| format!("페이지 {} 주석 정보를 찾을 수 없습니다.", pidx + 1))?;
            Some(page_ann.items.clone())
        } else {
            None
        };
        inputs.push((Arc::clone(&raw.raw_image), items));
    }
    Ok(inputs)
}

fn render_print_input(
    (raw_image, items): &PrintPageInput,
    font: Option<&FontFace>,
    marking_scale: f32,
    badge_outline_only: bool,
) -> Result<image::RgbImage, String> {
    if let Some(items) = items {
        let face = font.ok_or_else(|| "인쇄 라벨용 폰트가 준비되지 않았습니다.".to_owned())?;
        Ok(render_page_overlay(
            raw_image,
            items,
            face,
            &RenderOptions {
                badge_scale: marking_scale,
                badge_outline_only,
                ..RenderOptions::default()
            },
        ))
    } else {
        Ok((**raw_image).clone())
    }
}

fn render_page_for_print(
    session: &ReviewSession,
    page_idx: usize,
    font: Option<&FontFace>,
    include_markings: bool,
    marking_scale: f32,
    badge_outline_only: bool,
) -> Result<image::RgbImage, String> {
    let raw = session
        .raw_pages
        .get(page_idx)
        .ok_or_else(|| format!("페이지 {} 이미지를 찾을 수 없습니다.", page_idx + 1))?;
    if include_markings && session.is_marked {
        let page_ann = session
            .document
            .pages
            .get(page_idx)
            .ok_or_else(|| format!("페이지 {} 주석 정보를 찾을 수 없습니다.", page_idx + 1))?;
        let face = font.ok_or_else(|| "인쇄 라벨용 폰트가 준비되지 않았습니다.".to_owned())?;
        Ok(render_page_overlay(
            &raw.raw_image,
            &page_ann.items,
            face,
            &RenderOptions {
                badge_scale: marking_scale,
                badge_outline_only,
                ..RenderOptions::default()
            },
        ))
    } else {
        Ok((*raw.raw_image).clone())
    }
}

fn write_print_job_pages_from_inputs(
    inputs: &[PrintPageInput],
    font: Option<&FontFace>,
    marking_scale: f32,
    badge_outline_only: bool,
    out_dir: &Path,
) -> Result<(Vec<PathBuf>, PathBuf), String> {
    if inputs.is_empty() {
        return Err("인쇄할 페이지가 없습니다.".to_owned());
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("임시 인쇄 폴더 생성 실패: {e}"))?;
    if let Ok(entries) = fs::read_dir(out_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && name.starts_with("fastocr-print-page")
                && name.ends_with(".png")
            {
                let _ = fs::remove_file(p);
            }
        }
    }
    let mut paths = Vec::with_capacity(inputs.len());
    for (idx, input) in inputs.iter().enumerate() {
        let filename = if inputs.len() == 1 {
            "fastocr-print-page.png".to_owned()
        } else {
            format!("fastocr-print-page-{:03}.png", idx + 1)
        };
        let path = out_dir.join(filename);
        let img = render_print_input(input, font, marking_scale, badge_outline_only)?;
        img.save_with_format(&path, ImageFormat::Png)
            .map_err(|e| format!("PNG 저장 실패: {e}"))?;
        paths.push(path);
    }
    let list_file = out_dir.join("fastocr-print-list.txt");
    let list_body = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&list_file, list_body.as_bytes())
        .map_err(|e| format!("인쇄 목록 파일 쓰기 실패: {e}"))?;
    Ok((paths, list_file))
}

#[cfg(test)]
fn write_print_job_pages(
    session: &ReviewSession,
    font: Option<&FontFace>,
    all_pages: bool,
    include_markings: bool,
    marking_scale: f32,
    badge_outline_only: bool,
    out_dir: &Path,
) -> Result<(Vec<PathBuf>, PathBuf), String> {
    let inputs =
        collect_print_page_inputs(session, all_pages, include_markings && session.is_marked)?;
    write_print_job_pages_from_inputs(&inputs, font, marking_scale, badge_outline_only, out_dir)
}

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn check_export(json: &Path, measurements: Option<&Path>) -> anyhow::Result<String> {
    // Only the pinned portable companion may run without an explicit file choice.
    let validator = if let Some(sha) = option_env!("FASTOCR_VALIDATOR_SHA256") {
        let exe = std::env::current_exe()?.with_file_name("metromark_validator.exe");
        anyhow::ensure!(
            fastocr_update::sha256_file(&exe)? == sha,
            "Ocr-Check 파일 무결성 오류"
        );
        exe
    } else {
        FileDialog::new()
            .set_title("직접 빌드하거나 신뢰하는 Ocr-Check 실행 파일 선택")
            .add_filter("metromark_validator.exe", &["exe"])
            .pick_file()
            .ok_or_else(|| anyhow::anyhow!("검증기 선택 취소"))?
    };
    run_validator(&validator, json, measurements)
}

fn run_validator(exe: &Path, json: &Path, measurements: Option<&Path>) -> anyhow::Result<String> {
    let mut cmd = Command::new(exe);
    cmd.arg(json.canonicalize()?);
    if let Some(csv) = measurements {
        cmd.arg("--measurements").arg(csv.canonicalize()?);
    }
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let result = cmd.output()?;
    let report = String::from_utf8(result.stdout)?;
    match result.status.code() {
        Some(0 | 1) if !report.trim().is_empty() => Ok(report),
        _ => anyhow::bail!(
            "Ocr-Check 실행 오류 ({}) {}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        ),
    }
}

#[test]
#[ignore = "requires a local Ocr-Check build and its example files"]
fn blood_validator_contract() -> anyhow::Result<()> {
    let exe = PathBuf::from(
        std::env::var_os("FASTOCR_TEST_VALIDATOR")
            .ok_or_else(|| anyhow::anyhow!("FASTOCR_TEST_VALIDATOR"))?,
    );
    let examples = exe.with_file_name("examples");
    let valid = examples.join("valid_results.json");
    assert!(run_validator(&exe, &valid, None)?.contains("ERROR 0건"));
    assert!(
        run_validator(&exe, &valid, Some(&examples.join("measurements_ng.csv")))?
            .contains("ERROR 3건")
    );
    assert!(
        run_validator(&exe, &examples.join("invalid_results.json"), None)?.contains("ERROR 14건")
    );
    Ok(())
}

#[cfg(any(target_os = "windows", test))]
fn build_windows_print_ps_script() -> &'static str {
    r#"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$listPath = $env:FASTOCR_PRINT_LIST
if ([string]::IsNullOrWhiteSpace($listPath) -or -not (Test-Path -LiteralPath $listPath)) {
    [Console]::Error.WriteLine('Missing FASTOCR_PRINT_LIST')
    exit 1
}
$paths = @(
    Get-Content -LiteralPath $listPath -Encoding UTF8 |
        Where-Object { -not [string]::IsNullOrWhiteSpace($_) } |
        ForEach-Object { $_.Trim() }
)
if ($paths.Count -eq 0) {
    [Console]::Error.WriteLine('Empty FASTOCR_PRINT_LIST')
    exit 1
}
$errors = New-Object System.Collections.Generic.List[string]
try {
    $vec = New-Object -ComObject WIA.Vector
    foreach ($p in $paths) { $vec.Add($p) }
    $dlg = New-Object -ComObject WIA.CommonDialog
    $dlg.ShowPhotoPrintingWizard($vec)
    exit 0
} catch {
    $errors.Add("WIA: $($_.Exception.Message)")
}
try {
    $shell = New-Object -ComObject Shell.Application
    $first = $paths[0]
    $folder = $shell.Namespace((Split-Path -LiteralPath $first -Parent))
    $item = if ($folder) { $folder.ParseName((Split-Path -LiteralPath $first -Leaf)) } else { $null }
    if (-not $item) { throw "Shell item not found: $first" }
    $item.InvokeVerb('print')
    Start-Sleep -Milliseconds 700
    exit 0
} catch {
    $errors.Add("Shell.InvokeVerb: $($_.Exception.Message)")
}
try {
    Start-Process -FilePath $paths[0] -Verb Print -ErrorAction Stop
    exit 0
} catch {
    $errors.Add("Start-Process: $($_.Exception.Message)")
}
[Console]::Error.WriteLine(($errors -join ' | '))
exit 1"#
}

fn spawn_print_job(
    inputs: Vec<PrintPageInput>,
    font: Option<FontFace>,
    marking_scale: f32,
    badge_outline_only: bool,
    out_dir: PathBuf,
    ctx: egui::Context,
) -> Result<Receiver<Result<(), String>>, String> {
    if inputs.is_empty() {
        return Err("인쇄할 페이지 파일이 없습니다.".to_owned());
    }
    #[cfg(target_os = "windows")]
    {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("fastocr-print".to_owned())
            .spawn(move || {
                let outcome = (|| -> Result<(), String> {
                    let (_paths, list_file) = write_print_job_pages_from_inputs(
                        &inputs,
                        font.as_ref(),
                        marking_scale,
                        badge_outline_only,
                        &out_dir,
                    )?;
                    let mut cmd = Command::new("powershell");
                    cmd.args([
                        "-NoProfile",
                        "-STA",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        build_windows_print_ps_script(),
                    ])
                    .env("FASTOCR_PRINT_LIST", &list_file)
                    .creation_flags(CREATE_NO_WINDOW);
                    match cmd.output() {
                        Ok(out) if out.status.success() => Ok(()),
                        Ok(out) => {
                            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                            let detail = if !stderr.is_empty() {
                                stderr
                            } else if !stdout.is_empty() {
                                stdout
                            } else {
                                format!("종료 코드 {:?}", out.status.code())
                            };
                            logger::log_error(&format!("Windows 인쇄 대화상자 실패: {detail}"));
                            Err(format!(
                                "Windows 인쇄 대화상자 열기 실패: {detail} ('인쇄용 이미지 저장...'으로 저장 후 인쇄할 수 있습니다)"
                            ))
                        }
                        Err(err) => {
                            logger::log_error(&format!("PowerShell 인쇄 실행 실패: {err}"));
                            Err(format!("인쇄 대화상자 실행 실패: {err}"))
                        }
                    }
                })();
                let _ = tx.send(outcome);
                ctx.request_repaint();
            })
            .map_err(|err| format!("인쇄 작업 스레드 시작 실패: {err}"))?;
        Ok(rx)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (
            inputs,
            font,
            marking_scale,
            badge_outline_only,
            out_dir,
            ctx,
        );
        Err("이 OS에서는 '인쇄용 이미지 저장'을 사용하세요.".to_owned())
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

fn find_gauge_for_shortcut_char<'a>(
    map: &'a BTreeMap<String, char>,
    text: &str,
) -> Option<&'a str> {
    let ch = parse_shortcut_char(text)?;
    map.iter()
        .find_map(|(gauge, &bound)| (bound == ch).then_some(gauge.as_str()))
}

fn shortcuts_config_path(rules_path: &Path) -> PathBuf {
    let candidate = rules_path.with_file_name("gauge_shortcuts.json");
    if candidate.as_os_str().is_empty() {
        PathBuf::from("gauge_shortcuts.json")
    } else {
        candidate
    }
}

fn gui_settings_path(rules_path: &Path) -> PathBuf {
    let candidate = rules_path.with_file_name("gui_settings.json");
    if candidate.as_os_str().is_empty() {
        PathBuf::from("gui_settings.json")
    } else {
        candidate
    }
}

fn learning_config_path(rules_path: &Path) -> PathBuf {
    let candidate = rules_path.with_file_name("gauge_learning_v2.json");
    if candidate.as_os_str().is_empty() {
        PathBuf::from("gauge_learning_v2.json")
    } else {
        candidate
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn matched_by_korean(matched_by: MatchedBy) -> &'static str {
    match matched_by {
        MatchedBy::KindRule => "유형 우선 규칙",
        MatchedBy::LargeGeneralTolerance => "대형 치수 기준",
        MatchedBy::ToleranceRule => "공차 폭 규칙",
        MatchedBy::PageGeneralToleranceRule => "도면/선택 공통공차",
        MatchedBy::DefaultGeneralToleranceRule => "기본 공통공차",
        MatchedBy::LearnedFeedback => "자가 학습 반영",
        MatchedBy::Unmatched => "미분류",
    }
}

fn gauge_is_visible(hidden: &HashSet<Option<String>>, gauge: Option<&str>) -> bool {
    !hidden.iter().any(|h| h.as_deref() == gauge)
}

fn count_gauges_from_iter<'a>(
    gauges: impl IntoIterator<Item = Option<&'a str>>,
) -> HashMap<Option<String>, usize> {
    let mut counts = HashMap::new();
    for g in gauges {
        *counts.entry(g.map(str::to_owned)).or_insert(0) += 1;
    }
    counts
}

fn img_rect_hint_x(center_x: f32, img_w: f32, zoom: f32, x: f32) -> f32 {
    center_x - img_w * zoom * 0.5 + x * zoom
}

fn img_rect_hint_y(center_y: f32, img_h: f32, zoom: f32, y: f32) -> f32 {
    center_y - img_h * zoom * 0.5 + y * zoom
}

fn compute_focus_view(
    bbox: (f32, f32, f32, f32),
    img_dims: (f32, f32),
    canvas_avail: Vec2,
    focus_zoom_pct: f32,
    auto_zoom: bool,
    current_zoom: f32,
) -> (f32, Vec2) {
    let (min_x, min_y, max_x, max_y) = bbox;
    let img_w = img_dims.0.max(1.0);
    let img_h = img_dims.1.max(1.0);
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;

    let zoom = if auto_zoom {
        let avail_w = canvas_avail.x.max(200.0);
        let avail_h = canvas_avail.y.max(160.0);
        let fit_zoom = (((avail_w - 28.0).max(100.0) / img_w)
            .min((avail_h - 28.0).max(100.0) / img_h))
        .clamp(0.1, 4.0);
        let desired_pct = if focus_zoom_pct.is_finite() {
            focus_zoom_pct.clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT)
        } else {
            DEFAULT_FOCUS_ZOOM_PCT
        };
        let desired_zoom = desired_pct / 100.0;
        let box_w = (max_x - min_x).max(60.0);
        let box_h = (max_y - min_y).max(40.0);
        let box_fit_zoom = ((avail_w * 0.80) / box_w).min((avail_h * 0.80) / box_h);
        desired_zoom
            .min(box_fit_zoom.max(fit_zoom))
            .clamp(fit_zoom, 4.0)
    } else {
        current_zoom.clamp(0.1, 8.0)
    };
    let pan = Vec2::new((img_w * 0.5 - cx) * zoom, (img_h * 0.5 - cy) * zoom);
    (zoom, pan)
}

fn read_gui_settings_map(path: &Path) -> BTreeMap<String, String> {
    let Ok(file) = fs::File::open(path) else {
        return BTreeMap::new();
    };
    let mut bytes = Vec::new();
    if file.take(64 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 64 * 1024 {
        return BTreeMap::new();
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return BTreeMap::new();
    };
    decode_shortcuts_json(&text).unwrap_or_default()
}

fn write_gui_settings_map(path: &Path, entries: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("화면 설정 폴더 생성 실패 ({}): {err}", parent.display()))?;
    }
    let json = encode_shortcuts_json(entries);
    fs::write(path, json.as_bytes())
        .map_err(|err| format!("화면 설정 저장 실패 ({}): {err}", path.display()))
}

fn load_default_wheel_zoom_step_pct_from_map(map: &BTreeMap<String, String>) -> f32 {
    map.get("default_wheel_zoom_step_pct")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map_or(DEFAULT_WHEEL_ZOOM_STEP_PCT, |v| {
            v.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT)
        })
}

#[cfg(test)]
fn load_default_wheel_zoom_step_pct(path: &Path) -> f32 {
    load_default_wheel_zoom_step_pct_from_map(&read_gui_settings_map(path))
}

fn save_default_wheel_zoom_step_pct(path: &Path, step_pct: f32) -> Result<(), String> {
    let clamped = if step_pct.is_finite() {
        step_pct.clamp(1.0, MAX_WHEEL_ZOOM_STEP_PCT)
    } else {
        DEFAULT_WHEEL_ZOOM_STEP_PCT
    };
    let mut entries = read_gui_settings_map(path);
    entries.insert(
        "default_wheel_zoom_step_pct".to_owned(),
        format!("{:.0}", clamped.round()),
    );
    write_gui_settings_map(path, &entries)
}

fn load_focus_zoom_settings_from_map(map: &BTreeMap<String, String>) -> (f32, bool) {
    let pct = map
        .get("default_focus_zoom_pct")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(DEFAULT_FOCUS_ZOOM_PCT, |v| {
            v.clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT)
        });
    let auto_zoom = map
        .get("auto_zoom_on_select")
        .map(|s| s.trim().to_ascii_lowercase())
        .is_none_or(|s| !matches!(s.as_str(), "false" | "0" | "off"));
    (pct, auto_zoom)
}

#[cfg(test)]
fn load_focus_zoom_settings(path: &Path) -> (f32, bool) {
    load_focus_zoom_settings_from_map(&read_gui_settings_map(path))
}

fn save_focus_zoom_settings(path: &Path, pct: f32, auto_zoom: bool) -> Result<(), String> {
    let clamped = if pct.is_finite() {
        pct.clamp(MIN_FOCUS_ZOOM_PCT, MAX_FOCUS_ZOOM_PCT)
    } else {
        DEFAULT_FOCUS_ZOOM_PCT
    };
    let mut entries = read_gui_settings_map(path);
    entries.insert("default_focus_zoom_pct".to_owned(), format!("{clamped:.0}"));
    entries.insert(
        "auto_zoom_on_select".to_owned(),
        if auto_zoom { "true" } else { "false" }.to_owned(),
    );
    write_gui_settings_map(path, &entries)
}

fn load_marking_scale_from_map(map: &BTreeMap<String, String>) -> f32 {
    map.get("marking_scale")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(DEFAULT_MARKING_SCALE, |v| {
            v.clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE)
        })
}

#[cfg(test)]
fn load_marking_scale(path: &Path) -> f32 {
    load_marking_scale_from_map(&read_gui_settings_map(path))
}

fn save_marking_scale(path: &Path, scale: f32) -> Result<(), String> {
    let clamped = if scale.is_finite() {
        scale.clamp(MIN_MARKING_SCALE, MAX_MARKING_SCALE)
    } else {
        DEFAULT_MARKING_SCALE
    };
    let mut entries = read_gui_settings_map(path);
    entries.insert("marking_scale".to_owned(), format!("{clamped:.2}"));
    write_gui_settings_map(path, &entries)
}

fn load_print_marking_scale_from_map(map: &BTreeMap<String, String>) -> f32 {
    map.get("print_marking_scale")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(DEFAULT_PRINT_MARKING_SCALE, |v| {
            v.clamp(MIN_PRINT_MARKING_SCALE, MAX_PRINT_MARKING_SCALE)
        })
}

#[cfg(test)]
fn load_print_marking_scale(path: &Path) -> f32 {
    load_print_marking_scale_from_map(&read_gui_settings_map(path))
}

fn save_print_marking_scale(path: &Path, scale: f32) -> Result<(), String> {
    let clamped = if scale.is_finite() {
        scale.clamp(MIN_PRINT_MARKING_SCALE, MAX_PRINT_MARKING_SCALE)
    } else {
        DEFAULT_PRINT_MARKING_SCALE
    };
    let mut entries = read_gui_settings_map(path);
    entries.insert("print_marking_scale".to_owned(), format!("{clamped:.2}"));
    write_gui_settings_map(path, &entries)
}

fn load_badge_outline_only_from_map(map: &BTreeMap<String, String>) -> bool {
    map.get("badge_outline_only")
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|s| matches!(s.as_str(), "true" | "1" | "on"))
}

#[cfg(test)]
fn load_badge_outline_only(path: &Path) -> bool {
    load_badge_outline_only_from_map(&read_gui_settings_map(path))
}

fn save_badge_outline_only(path: &Path, outline_only: bool) -> Result<(), String> {
    let mut entries = read_gui_settings_map(path);
    entries.insert(
        "badge_outline_only".to_owned(),
        if outline_only { "true" } else { "false" }.to_owned(),
    );
    write_gui_settings_map(path, &entries)
}

fn load_default_exclusion_from_map(
    map: &BTreeMap<String, String>,
) -> (Option<(f32, f32, f32, f32)>, bool) {
    let norm = map.get("default_exclusion_norm").and_then(|s| {
        let parts: Vec<f32> = s
            .split(',')
            .filter_map(|p| p.trim().parse::<f32>().ok())
            .collect();
        if parts.len() == 4 && parts.iter().all(|v| v.is_finite()) {
            Some((
                parts[0].clamp(0.0, 1.0),
                parts[1].clamp(0.0, 1.0),
                parts[2].clamp(0.0, 1.0),
                parts[3].clamp(0.0, 1.0),
            ))
        } else {
            None
        }
    });
    let auto = map
        .get("auto_apply_default_exclusion")
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|s| matches!(s.as_str(), "true" | "1" | "on"));
    (norm, auto)
}

#[cfg(test)]
fn load_default_exclusion(path: &Path) -> (Option<(f32, f32, f32, f32)>, bool) {
    load_default_exclusion_from_map(&read_gui_settings_map(path))
}

fn save_default_exclusion(
    path: &Path,
    norm: Option<(f32, f32, f32, f32)>,
    auto_apply: bool,
) -> Result<(), String> {
    let mut entries = read_gui_settings_map(path);
    match norm {
        Some((x0, y0, x1, y1)) => {
            entries.insert(
                "default_exclusion_norm".to_owned(),
                format!(
                    "{:.4},{:.4},{:.4},{:.4}",
                    x0.clamp(0.0, 1.0),
                    y0.clamp(0.0, 1.0),
                    x1.clamp(0.0, 1.0),
                    y1.clamp(0.0, 1.0)
                ),
            );
        }
        None => {
            entries.remove("default_exclusion_norm");
        }
    }
    entries.insert(
        "auto_apply_default_exclusion".to_owned(),
        if auto_apply { "true" } else { "false" }.to_owned(),
    );
    write_gui_settings_map(path, &entries)
}

fn load_numbering_style_from_map(map: &BTreeMap<String, String>) -> (f32, [u8; 3]) {
    let font_size = map
        .get("numbering_font_size")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(DEFAULT_NUMBERING_FONT_SIZE, |v| v.clamp(8.0, 72.0));
    let color = map
        .get("numbering_color")
        .and_then(|s| {
            let parts: Vec<u8> = s
                .split(',')
                .filter_map(|p| p.trim().parse::<u8>().ok())
                .collect();
            (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
        })
        .unwrap_or(DEFAULT_NUMBERING_COLOR);
    (font_size, color)
}

#[cfg(test)]
fn load_numbering_style(path: &Path) -> (f32, [u8; 3]) {
    load_numbering_style_from_map(&read_gui_settings_map(path))
}

fn save_numbering_style(path: &Path, font_size: f32, color: [u8; 3]) -> Result<(), String> {
    let clamped = if font_size.is_finite() {
        font_size.clamp(8.0, 72.0)
    } else {
        DEFAULT_NUMBERING_FONT_SIZE
    };
    let mut entries = read_gui_settings_map(path);
    entries.insert("numbering_font_size".to_owned(), format!("{clamped:.0}"));
    entries.insert(
        "numbering_color".to_owned(),
        format!("{},{},{}", color[0], color[1], color[2]),
    );
    write_gui_settings_map(path, &entries)
}

fn render_gauge_input_with_presets(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    gauge: &mut String,
    presets: &[String],
) -> bool {
    let mut changed = false;
    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if ui
                .add(TextEdit::singleline(gauge).desired_width(74.0))
                .changed()
            {
                changed = true;
            }
            ui.menu_button("▼", |ui| {
                for preset in presets {
                    if ui.button(preset).clicked() {
                        *gauge = preset.clone();
                        changed = true;
                    }
                }
            });
        });
    });
    changed
}

fn render_tolerance_rule_table(
    ui: &mut Ui,
    id_salt: &'static str,
    title: &str,
    subtitle: &str,
    rules: &mut Vec<ToleranceRuleConfig>,
    presets: &[String],
    pal: Palette,
) -> bool {
    let mut changed = false;
    Frame::NONE
        .fill(pal.surface_subtle)
        .stroke(Stroke::new(1.0, pal.border))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().size(12.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("+ 구간 추가").clicked() {
                        let prev_limit = rules.iter().filter_map(|r| r.max_plus_minus).next_back();
                        let next_limit = match prev_limit {
                            Some(v) if v < 1.0 => (v * 2.0 * 1000.0).round() / 1000.0,
                            Some(v) => v + 0.5,
                            None => 0.03,
                        };
                        let insert_at = rules
                            .iter()
                            .position(|r| r.max_plus_minus.is_none())
                            .unwrap_or(rules.len());
                        rules.insert(
                            insert_at,
                            ToleranceRuleConfig {
                                max_plus_minus: Some(next_limit),
                                exclusive: false,
                                gauge: "V.C".to_owned(),
                                requires_review: false,
                                note: None,
                            },
                        );
                        if !rules.iter().any(|r| r.max_plus_minus.is_none()) {
                            rules.push(ToleranceRuleConfig {
                                max_plus_minus: None,
                                exclusive: false,
                                gauge: "V.C".to_owned(),
                                requires_review: false,
                                note: None,
                            });
                        }
                        changed = true;
                    }
                });
            });
            ui.label(RichText::new(subtitle).size(11.0).color(pal.muted));
            ui.add_space(4.0);

            let mut remove_idx: Option<usize> = None;
            let total = rules.len();
            for (idx, tr) in rules.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if let Some(limit) = tr.max_plus_minus.as_mut() {
                        ui.label(RichText::new("±").size(11.5).color(pal.muted));
                        if ui
                            .add(
                                DragValue::new(limit)
                                    .range(0.001..=100.0)
                                    .speed(0.01)
                                    .fixed_decimals(3)
                                    .suffix(" mm"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        let cmp_label = if tr.exclusive {
                            "미만 (<)"
                        } else {
                            "이하 (≤)"
                        };
                        if ui.small_button(cmp_label).clicked() {
                            tr.exclusive = !tr.exclusive;
                            changed = true;
                        }
                    } else {
                        ui.label(
                            RichText::new("그 외 (상한 없음)")
                                .size(11.5)
                                .color(pal.muted),
                        );
                    }
                    ui.label("→");
                    if render_gauge_input_with_presets(ui, (id_salt, idx), &mut tr.gauge, presets) {
                        changed = true;
                    }
                    if ui.checkbox(&mut tr.requires_review, "검토").changed() {
                        changed = true;
                    }
                    if tr.max_plus_minus.is_some()
                        && total > 1
                        && ui.small_button("×").on_hover_text("이 구간 삭제").clicked()
                    {
                        remove_idx = Some(idx);
                    }
                });
            }
            if let Some(idx) = remove_idx {
                rules.remove(idx);
                changed = true;
            }
        });
    changed
}

fn format_rule_error_korean(err: &RuleError) -> String {
    match err {
        RuleError::Quality(msg) => msg.clone(),
        RuleError::EmptyGauge => {
            "계측기 이름이 비어 있거나 대형 치수 계측기가 지정되지 않았습니다.".to_owned()
        }
        RuleError::EmptyToleranceRules => "공차 구간 규칙이 최소 1개 이상 필요합니다.".to_owned(),
        RuleError::InvalidThreshold(_) => {
            "공차 또는 대형 치수 기준(mm)은 0보다 큰 유한한 숫자여야 합니다.".to_owned()
        }
        RuleError::InvalidToleranceOrder => {
            "공차 구간 상한(mm)은 위에서 아래로 오름차순이어야 하며 마지막은 '그 외'여야 합니다."
                .to_owned()
        }
        RuleError::DuplicateKind(k) => format!("유형 규칙이 중복되었습니다: {k:?}"),
        RuleError::UnsupportedRuleKind(k) => format!("지원하지 않는 치수 유형입니다: {k:?}"),
        RuleError::UnsupportedVersion(v) => format!("지원하지 않는 규칙 버전입니다: {v}"),
        RuleError::Parse(msg) => format!("YAML 형식 오류: {msg}"),
        RuleError::Io(io_err) => format!("파일 저장/읽기 오류: {io_err}"),
        RuleError::TooLarge(max) => format!("YAML 파일 크기가 제한({max}B)을 초과했습니다."),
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
        assert_eq!(find_gauge_for_shortcut_char(&map, "3"), Some("3차원"));
        assert_eq!(find_gauge_for_shortcut_char(&map, "v"), Some("V.C"));
        assert_eq!(find_gauge_for_shortcut_char(&map, "r"), Some("R.G"));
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
        assert_eq!(step_zoom_pct(1.0, 1, 25.0), 1.25);
        assert_eq!(step_zoom_pct(1.0, 1, 50.0), 1.5);
        assert_eq!(step_zoom_pct(1.0, 1, 0.0), 1.01);
        assert_eq!(step_zoom_pct(1.0, 1, f64::NAN), 1.01);
    }

    #[test]
    fn default_wheel_zoom_is_25_pct_and_persists_custom_default() {
        assert_eq!(DEFAULT_WHEEL_ZOOM_STEP_PCT, 25.0);
        let dir = std::env::temp_dir().join(format!("fastocr-guiset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gui_settings.json");

        assert_eq!(load_default_wheel_zoom_step_pct(&path), 25.0);
        save_default_wheel_zoom_step_pct(&path, 15.0).unwrap();
        assert_eq!(load_default_wheel_zoom_step_pct(&path), 15.0);
        save_default_wheel_zoom_step_pct(&path, 99.0).unwrap();
        assert_eq!(load_default_wheel_zoom_step_pct(&path), 50.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn focus_view_scales_monotonically_with_pct_and_respects_auto_zoom() {
        let bbox = (2000.0, 1500.0, 2240.0, 1590.0);
        let img = (9921.0, 7015.0);
        let avail = Vec2::new(1200.0, 900.0);

        let (z_wide, _) = compute_focus_view(bbox, img, avail, 50.0, true, 0.2);
        let (z_mid, _) = compute_focus_view(bbox, img, avail, 100.0, true, 0.2);
        let (z_default, _) = compute_focus_view(bbox, img, avail, 150.0, true, 0.2);
        let (z_close, _) = compute_focus_view(bbox, img, avail, 250.0, true, 0.2);
        assert!(z_wide < z_mid && z_mid < z_default && z_default < z_close);

        let (z_keep, pan_keep) = compute_focus_view(bbox, img, avail, 150.0, false, 0.75);
        assert!((z_keep - 0.75).abs() < 1e-5);
        let cx = (bbox.0 + bbox.2) * 0.5;
        let cy = (bbox.1 + bbox.3) * 0.5;
        assert!((pan_keep.x - (img.0 * 0.5 - cx) * 0.75).abs() < 1e-3);
        assert!((pan_keep.y - (img.1 * 0.5 - cy) * 0.75).abs() < 1e-3);
    }

    #[test]
    fn gui_settings_persist_focus_marking_exclusion_and_numbering_style() {
        let dir = std::env::temp_dir().join(format!("fastocr-focusset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gui_settings.json");

        assert_eq!(
            load_focus_zoom_settings(&path),
            (DEFAULT_FOCUS_ZOOM_PCT, true)
        );
        save_default_wheel_zoom_step_pct(&path, 10.0).unwrap();
        save_focus_zoom_settings(&path, 200.0, false).unwrap();
        save_marking_scale(&path, 1.5).unwrap();
        save_default_exclusion(&path, Some((0.6, 0.7, 0.95, 0.95)), true).unwrap();
        save_numbering_style(&path, 32.0, [255, 0, 0]).unwrap();

        assert_eq!(load_default_wheel_zoom_step_pct(&path), 10.0);
        assert_eq!(load_focus_zoom_settings(&path), (200.0, false));
        assert!((load_marking_scale(&path) - 1.5).abs() < 1e-4);
        assert_eq!(
            load_default_exclusion(&path),
            (Some((0.6, 0.7, 0.95, 0.95)), true)
        );
        assert_eq!(load_numbering_style(&path), (32.0, [255, 0, 0]));

        save_focus_zoom_settings(&path, 999.0, true).unwrap();
        assert_eq!(load_focus_zoom_settings(&path), (MAX_FOCUS_ZOOM_PCT, true));
        save_focus_zoom_settings(&path, 5.0, true).unwrap();
        assert_eq!(load_focus_zoom_settings(&path), (MIN_FOCUS_ZOOM_PCT, true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gauge_visibility_filter_shows_only_checked_gauges() {
        let mut hidden = HashSet::new();
        assert!(gauge_is_visible(&hidden, Some("V.C")));
        assert!(gauge_is_visible(&hidden, None));

        hidden.insert(Some("V.C".to_owned()));
        assert!(!gauge_is_visible(&hidden, Some("V.C")));
        assert!(gauge_is_visible(&hidden, Some("M.M")));
        assert!(gauge_is_visible(&hidden, None));

        hidden.insert(None);
        assert!(!gauge_is_visible(&hidden, None));
        assert!(gauge_is_visible(&hidden, Some("3차원")));
    }

    #[test]
    fn gauge_counts_track_live_changes_and_unassigned_items() {
        let counts = count_gauges_from_iter([
            Some("V.C"),
            Some("V.C"),
            Some("M.M"),
            None,
            Some("줄자"),
            Some("M.M"),
        ]);
        assert_eq!(counts.get(&Some("V.C".to_owned())), Some(&2));
        assert_eq!(counts.get(&Some("M.M".to_owned())), Some(&2));
        assert_eq!(counts.get(&Some("줄자".to_owned())), Some(&1));
        assert_eq!(counts.get(&None), Some(&1));
        assert_eq!(counts.get(&Some("R.G".to_owned())), None);

        // Simulating live reassignment from V.C -> 3차원 and deletion of None
        let updated = count_gauges_from_iter([
            Some("V.C"),
            Some("3차원"),
            Some("M.M"),
            Some("줄자"),
            Some("M.M"),
        ]);
        assert_eq!(updated.get(&Some("V.C".to_owned())), Some(&1));
        assert_eq!(updated.get(&Some("3차원".to_owned())), Some(&1));
        assert_eq!(updated.get(&None), None);
    }

    #[test]
    fn learning_config_path_and_matched_by_label_work() {
        assert_eq!(
            learning_config_path(Path::new("config/gauge_rules.yaml")),
            PathBuf::from("config/gauge_learning_v2.json")
        );
        assert_eq!(
            matched_by_korean(MatchedBy::LearnedFeedback),
            "자가 학습 반영"
        );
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

    #[test]
    fn write_print_job_pages_creates_single_and_multipage_pngs_and_cleans_stale_files() {
        use tiff::encoder::{TiffEncoder, colortype};

        let dir = std::env::temp_dir().join(format!("fastocr-print-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let tiff_path = dir.join("doc.tif");
        {
            let file = fs::File::create(&tiff_path).unwrap();
            let mut enc = TiffEncoder::new(file).unwrap();
            let p1 = vec![245u8; 320 * 240 * 3];
            let p2 = vec![235u8; 320 * 240 * 3];
            enc.write_image::<colortype::RGB8>(320, 240, &p1).unwrap();
            enc.write_image::<colortype::RGB8>(320, 240, &p2).unwrap();
        }
        let rules_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("config/gauge_rules.yaml");
        let rules = RuleEngine::from_approved_file(&rules_path).unwrap();
        let session =
            ReviewSession::open_unmarked_with_password(&tiff_path, rules_path, &rules, None)
                .unwrap();

        let out_dir = dir.join("print_out");
        let (multi, multi_list) =
            write_print_job_pages(&session, None, true, false, 2.0, true, &out_dir).unwrap();
        assert_eq!(multi.len(), 2);
        assert!(multi[0].ends_with("fastocr-print-page-001.png"));
        assert!(multi[1].ends_with("fastocr-print-page-002.png"));
        assert!(multi[0].is_file() && multi[1].is_file());
        let list_text = fs::read_to_string(&multi_list).unwrap();
        assert_eq!(list_text.lines().count(), 2);

        // Single-page export should remove stale multi-page files.
        let (single, single_list) =
            write_print_job_pages(&session, None, false, false, 2.0, false, &out_dir).unwrap();
        assert_eq!(single.len(), 1);
        assert!(single[0].ends_with("fastocr-print-page.png"));
        assert!(single[0].is_file());
        assert!(!out_dir.join("fastocr-print-page-001.png").exists());
        assert!(!out_dir.join("fastocr-print-page-002.png").exists());
        assert_eq!(fs::read_to_string(&single_list).unwrap().lines().count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn print_marking_scale_defaults_to_200_pct_and_persists_with_outline_option() {
        assert_eq!(DEFAULT_PRINT_MARKING_SCALE, 2.0);
        let dir = std::env::temp_dir().join(format!("fastocr-printset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gui_settings.json");

        assert!((load_print_marking_scale(&path) - 2.0).abs() < 1e-4);
        assert!(!load_badge_outline_only(&path));

        save_print_marking_scale(&path, 3.0).unwrap();
        save_badge_outline_only(&path, true).unwrap();
        assert!((load_print_marking_scale(&path) - 3.0).abs() < 1e-4);
        assert!(load_badge_outline_only(&path));

        save_print_marking_scale(&path, 0.1).unwrap();
        assert!((load_print_marking_scale(&path) - MIN_PRINT_MARKING_SCALE).abs() < 1e-4);
        save_print_marking_scale(&path, 9.0).unwrap();
        assert!((load_print_marking_scale(&path) - MAX_PRINT_MARKING_SCALE).abs() < 1e-4);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_print_script_avoids_invalid_literalpath_and_uses_wia_primary() {
        let script = build_windows_print_ps_script();
        assert!(
            !script.contains("Start-Process -LiteralPath"),
            "Start-Process does not support -LiteralPath"
        );
        assert!(script.contains("ShowPhotoPrintingWizard"));
        assert!(script.contains("InvokeVerb('print')"));
        assert!(script.contains("Start-Process -FilePath"));
    }

    #[test]
    fn help_tabs_cover_beginner_guide_and_default_by_state() {
        let tabs = HelpTab::all();
        assert_eq!(tabs.len(), 4);
        assert_eq!(tabs[0], HelpTab::QuickStart);
        assert_eq!(tabs[1], HelpTab::Features);
        assert_eq!(tabs[2], HelpTab::GaugesAndStatus);
        assert_eq!(tabs[3], HelpTab::Shortcuts);
        for t in tabs {
            assert!(!t.title().is_empty());
        }
        assert_eq!(
            default_help_tab_for_state(false, false),
            HelpTab::QuickStart
        );
        assert_eq!(default_help_tab_for_state(true, false), HelpTab::QuickStart);
        assert_eq!(default_help_tab_for_state(true, true), HelpTab::Features);
    }

    #[test]
    fn workflow_step_hint_guides_each_stage() {
        assert!(
            workflow_step_hint(false, false, 0, 0, RightPanelTab::Dimensions).contains("1단계")
        );
        assert!(workflow_step_hint(true, false, 0, 0, RightPanelTab::Dimensions).contains("2단계"));
        assert!(workflow_step_hint(true, true, 3, 10, RightPanelTab::Dimensions).contains("3단계"));
        assert!(workflow_step_hint(true, true, 0, 10, RightPanelTab::Dimensions).contains("4단계"));
        assert!(
            workflow_step_hint(true, true, 0, 0, RightPanelTab::Dimensions).contains("Alt+드래그")
        );
        assert!(workflow_step_hint(true, true, 0, 10, RightPanelTab::Numbering).contains("넘버링"));
    }
}
