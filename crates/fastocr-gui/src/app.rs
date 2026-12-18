//! Commercial-grade CAD inspection workbench UI built on eframe/egui.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

use eframe::{
    CreationContext,
    egui::{
        self, Align, Align2, Area, Button, Color32, ColorImage, CornerRadius, FontData,
        FontDefinitions, FontFamily, FontId, Frame, Grid, Id, Key, Layout, Margin, Modifiers,
        Order, Pos2, ProgressBar, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit,
        TextureHandle, TextureOptions, Ui, Vec2, ViewportCommand,
    },
};
use fastocr_ocr::{OarEngine, REQUIRED_ASSET_FILES};
use fastocr_parse::{Kind, Tolerance};
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, FontFace, InspectionStatus, font::read_font_bytes,
    read_system_malgun_bytes,
};
use fastocr_rules::RuleEngine;
use image::RgbImage;
use rfd::FileDialog;

use crate::{
    args::GuiArgs,
    session::{ReviewSession, StatusFilter, finite_bbox, format_reason_korean},
    theme::{Palette, ThemeMode, apply_theme},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

enum OcrEvent {
    PageProgress(usize),
    PasswordNeeded { path: PathBuf, wrong_password: bool },
    Finished(Box<Result<(ReviewSession, Arc<OarEngine>), String>>),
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

pub struct FastOcrApp {
    rules_path: PathBuf,
    assets_dir: PathBuf,
    font_path: Option<PathBuf>,
    render_font: Option<FontFace>,
    theme_mode: ThemeMode,
    session: Option<ReviewSession>,
    cached_engine: Option<(PathBuf, Arc<OarEngine>)>,
    pending_ocr: Option<Receiver<OcrEvent>>,
    ocr_progress_page: usize,
    ocr_target_name: String,
    main_texture: Option<(usize, TextureHandle)>,
    thumb_textures: Vec<Option<TextureHandle>>,
    canvas_avail_size: Vec2,
    zoom: f32,
    pan: Vec2,
    fit_next_frame: bool,
    show_overlay: bool,
    allow_overwrite: bool,
    search_query: String,
    custom_gauge_draft: String,
    note_draft: String,
    draft_key: Option<(usize, usize)>,
    status_message: String,
    last_error: Option<String>,
    show_help_modal: bool,
    confirm_close_modal: bool,
    pdf_password_modal: Option<PdfPasswordPrompt>,
    pdf_password_draft: String,
    allow_close_unsaved: bool,
    pending_export_and_close: bool,
}

impl FastOcrApp {
    pub fn new(cc: &CreationContext<'_>, args: GuiArgs) -> Self {
        let mut status_notes = Vec::new();
        let (render_font, font_error) = load_runtime_fonts(&cc.egui_ctx, args.font_path.as_deref());
        if let Some(err) = font_error {
            status_notes.push(err);
        }

        let theme_mode = ThemeMode::Light;
        apply_theme(&cc.egui_ctx, theme_mode);

        let mut app = Self {
            rules_path: args.rules_path,
            assets_dir: args.assets_dir,
            font_path: args.font_path,
            render_font,
            theme_mode,
            session: None,
            cached_engine: None,
            pending_ocr: None,
            ocr_progress_page: 0,
            ocr_target_name: String::new(),
            main_texture: None,
            thumb_textures: Vec::new(),
            canvas_avail_size: Vec2::new(900.0, 700.0),
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_next_frame: true,
            show_overlay: true,
            allow_overwrite: true,
            search_query: String::new(),
            custom_gauge_draft: String::new(),
            note_draft: String::new(),
            draft_key: None,
            status_message: if status_notes.is_empty() {
                "도면(TIFF/PDF/이미지) 또는 검토 결과(results.json)를 열어 작업을 시작하세요."
                    .to_owned()
            } else {
                status_notes.join(" | ")
            },
            last_error: None,
            show_help_modal: false,
            confirm_close_modal: false,
            pdf_password_modal: None,
            pdf_password_draft: String::new(),
            allow_close_unsaved: false,
            pending_export_and_close: false,
        };

        if let Some(open_path) = args.open_path {
            app.open_any_path(&cc.egui_ctx, open_path);
        }

        app
    }

    fn palette(&self) -> Palette {
        Palette::for_mode(self.theme_mode)
    }

    fn open_any_path(&mut self, ctx: &egui::Context, path: PathBuf) {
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
                self.start_tiff_ocr(ctx, path);
            }
        }
    }

    fn pick_and_open_tiff(&mut self, ctx: &egui::Context) {
        if self.pending_ocr.is_some() {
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
            self.start_tiff_ocr(ctx, path);
        }
    }

    fn pick_and_open_json(&mut self, ctx: &egui::Context) {
        if self.pending_ocr.is_some() {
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
            let missing = OarEngine::missing_assets(&self.assets_dir);
            if missing.is_empty() {
                self.last_error = None;
                self.status_message = format!(
                    "오프라인 OCR 모델 폴더 확인 완료: {}",
                    self.assets_dir.display()
                );
            } else {
                self.set_error(format!(
                    "모델 폴더에 필수 자산 {}개 누락: {}",
                    missing.len(),
                    missing.join(", ")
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

    fn start_tiff_ocr(&mut self, ctx: &egui::Context, tiff_path: PathBuf) {
        self.start_ocr_with_password(ctx, tiff_path, None);
    }

    fn start_ocr_with_password(
        &mut self,
        ctx: &egui::Context,
        tiff_path: PathBuf,
        pdf_password: Option<String>,
    ) {
        if self.pending_ocr.is_some() {
            self.set_error("이미 OCR 분석이 진행 중입니다.".to_owned());
            return;
        }
        let rules_path = self.rules_path.clone();
        let assets_dir = self.assets_dir.clone();
        let reusable_engine = self
            .cached_engine
            .as_ref()
            .filter(|(dir, _)| dir == &assets_dir)
            .map(|(_, engine)| Arc::clone(engine));
        let ctx_clone = ctx.clone();
        let target_for_pw = tiff_path.clone();

        let (tx, rx) = mpsc::channel();
        self.pending_ocr = Some(rx);
        self.ocr_progress_page = 0;
        self.ocr_target_name = file_label(&tiff_path);
        self.last_error = None;
        self.status_message = format!("오프라인 OCR 준비 중: {}", tiff_path.display());

        thread::spawn(move || {
            let outcome = (|| -> anyhow::Result<(ReviewSession, Arc<OarEngine>)> {
                let rules = RuleEngine::from_yaml_file(&rules_path)?;
                let engine = match reusable_engine {
                    Some(existing) => existing,
                    None => Arc::new(OarEngine::load(&assets_dir)?),
                };
                let session = ReviewSession::from_tiff_with_progress_and_password(
                    &tiff_path,
                    rules_path,
                    &rules,
                    engine.as_ref(),
                    pdf_password.as_deref(),
                    |page_num| {
                        let _ = tx.send(OcrEvent::PageProgress(page_num));
                        ctx_clone.request_repaint();
                    },
                )?;
                Ok((session, engine))
            })();
            if let Err(err) = &outcome {
                let pw_status = err.chain().find_map(|cause| match cause
                    .downcast_ref::<fastocr_preprocess::DecodeError>(
                ) {
                    Some(fastocr_preprocess::DecodeError::WrongPassword) => Some(true),
                    Some(fastocr_preprocess::DecodeError::PasswordRequired) => Some(false),
                    _ => None,
                });
                if let Some(wrong_password) = pw_status {
                    let _ = tx.send(OcrEvent::PasswordNeeded {
                        path: target_for_pw,
                        wrong_password,
                    });
                    ctx_clone.request_repaint();
                    return;
                }
            }
            let _ = tx.send(OcrEvent::Finished(Box::new(
                outcome.map_err(|err| format!("{err:#}")),
            )));
            ctx_clone.request_repaint();
        });
    }

    fn poll_pending_ocr(&mut self) {
        let Some(rx) = self.pending_ocr.as_ref() else {
            return;
        };
        let mut finished = None;
        let mut password_prompt = None;
        loop {
            match rx.try_recv() {
                Ok(OcrEvent::PageProgress(page_num)) => {
                    self.ocr_progress_page = page_num;
                    self.status_message = format!(
                        "오프라인 OCR 분석 중: {} ({}쪽 처리 중)",
                        self.ocr_target_name, page_num
                    );
                }
                Ok(OcrEvent::PasswordNeeded {
                    path,
                    wrong_password,
                }) => {
                    password_prompt = Some((path, wrong_password));
                    break;
                }
                Ok(OcrEvent::Finished(result)) => {
                    finished = Some(*result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = Some(Err(
                        "OCR 작업 스레드가 예기치 않게 종료되었습니다.".to_owned()
                    ));
                    break;
                }
            }
        }

        if let Some((path, wrong_password)) = password_prompt {
            self.pending_ocr = None;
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
            self.pending_ocr = None;
            match result {
                Ok((session, engine)) => {
                    self.cached_engine = Some((self.assets_dir.clone(), engine));
                    let counts = session.summary_counts();
                    let msg = format!(
                        "OCR 완료: {} ({}쪽, 전체 {} / Auto {} / 검토필요 {})",
                        file_label(Path::new(&session.document.source_file)),
                        session.document.pages.len(),
                        counts.total,
                        counts.auto,
                        counts.needs_review
                    );
                    self.install_session(session, msg);
                }
                Err(err) => self.set_error(format!("도면 OCR 실패: {err}")),
            }
        }
    }

    fn install_session(&mut self, session: ReviewSession, message: String) {
        let page_len = session.raw_pages.len();
        self.session = Some(session);
        self.main_texture = None;
        self.thumb_textures = vec![None; page_len];
        self.fit_next_frame = true;
        self.draft_key = None;
        self.search_query.clear();
        self.last_error = None;
        self.status_message = message;
    }

    fn reload_rules_from_path(&mut self, new_rules_path: PathBuf) {
        match RuleEngine::from_yaml_file(&new_rules_path) {
            Ok(rules) => {
                self.rules_path = new_rules_path.clone();
                if let Some(session) = self.session.as_mut() {
                    let res = session.reload_rules(new_rules_path.clone(), &rules);
                    self.draft_key = None;
                    self.last_error = None;
                    self.status_message = format!(
                        "규칙 적용 완료 ({}): 자동 갱신 {}건, 확정/수동 유지 {}건",
                        file_label(&new_rules_path),
                        res.updated_items,
                        res.preserved_items
                    );
                } else {
                    self.last_error = None;
                    self.status_message = format!("규칙 로드 완료: {}", new_rules_path.display());
                }
            }
            Err(err) => self.set_error(format!("규칙 YAML 로드 실패: {err:#}")),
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

        if self.zoom < 0.75 {
            let box_w = (max_x - min_x).max(80.0);
            let box_h = (max_y - min_y).max(40.0);
            let target_zoom = ((self.canvas_avail_size.x * 0.35) / box_w)
                .min((self.canvas_avail_size.y * 0.35) / box_h)
                .clamp(0.75, 2.2);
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
            self.fit_next_frame = true;
            self.draft_key = None;
        }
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
            }
            session.selected_item_id = Some(item_id);
            self.draft_key = None;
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
        session.selected_item_id = Some(visible_ids[next_idx]);
        self.draft_key = None;
        self.focus_selected_item();
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        // Handle close request when unsaved changes exist.
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close_unsaved
            && self.session.as_ref().is_some_and(|s| s.dirty)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_close_modal = true;
        }

        // Handle dropped files anywhere on the window.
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

        if self.pending_ocr.is_some()
            || self.show_help_modal
            || self.confirm_close_modal
            || self.pdf_password_modal.is_some()
        {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.show_help_modal = false;
                self.confirm_close_modal = false;
                self.pdf_password_modal = None;
                self.pdf_password_draft.clear();
            }
            return;
        }

        let typing = ctx.egui_wants_keyboard_input();
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
            self.pick_and_open_tiff(ctx);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) && self.session.is_some() {
            self.pick_and_export();
            return;
        }
        if typing {
            return;
        }

        if ctx.input(|i| i.key_pressed(Key::V)) {
            self.show_overlay = !self.show_overlay;
        }
        if ctx.input(|i| i.key_pressed(Key::F)) {
            self.focus_selected_item();
        }
        if ctx.input(|i| i.key_pressed(Key::Num0)) {
            self.fit_next_frame = true;
        }
        if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
            self.zoom = (self.zoom * 1.25).clamp(0.1, 8.0);
        }
        if ctx.input(|i| i.key_pressed(Key::Minus)) {
            self.zoom = (self.zoom * 0.8).clamp(0.1, 8.0);
        }

        if self.session.is_some() {
            if ctx.input(|i| i.key_pressed(Key::N) || i.key_pressed(Key::Space)) {
                self.jump_next_needs_review();
            } else if ctx.input(|i| i.key_pressed(Key::Enter)) {
                if let Some(session) = self.session.as_mut()
                    && let Some(item_id) = session.selected_item_id
                {
                    let page_idx = session.current_page_idx;
                    session.set_item_status(page_idx, item_id, InspectionStatus::Confirmed);
                    self.status_message = format!("항목 #{item_id} 확정 완료");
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

    fn render_top_header(&mut self, ui: &mut Ui) {
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.card_bg)
            .inner_margin(Margin::symmetric(12, 8))
            .stroke(Stroke::new(1.0, pal.border));

        egui::Panel::top("top_header").frame(frame).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Fast-OCR")
                        .strong()
                        .size(17.0)
                        .color(pal.accent),
                );
                if let Some(session) = self.session.as_ref() {
                    let name = file_label(Path::new(&session.document.source_file));
                    let tag_bg = pal.accent_bg;
                    Frame::NONE
                        .fill(tag_bg)
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            let dirty_mark = if session.dirty { " ●" } else { "" };
                            ui.label(
                                RichText::new(format!("{name}{dirty_mark}"))
                                    .strong()
                                    .size(12.5)
                                    .color(pal.accent),
                            );
                        });
                }

                ui.separator();
                let busy = self.pending_ocr.is_some();

                if ui
                    .add_enabled(!busy, Button::new("도면 열기"))
                    .on_hover_text("멀티페이지 TIFF · PDF · 이미지 도면 열기 (Ctrl+O)")
                    .clicked()
                {
                    self.pick_and_open_tiff(ui.ctx());
                }
                if ui
                    .add_enabled(!busy, Button::new("결과 열기"))
                    .on_hover_text("기존 results.json 검토 세션 열기")
                    .clicked()
                {
                    self.pick_and_open_json(ui.ctx());
                }

                ui.separator();

                if ui
                    .button("규칙 YAML")
                    .on_hover_text("계측기 기준서 YAML 파일 변경")
                    .clicked()
                {
                    self.pick_and_load_rules();
                }
                if ui
                    .button("재적용")
                    .on_hover_text("현재 YAML 파일을 다시 읽어 미확정 항목 재평가")
                    .clicked()
                {
                    let current = self.rules_path.clone();
                    self.reload_rules_from_path(current);
                }
                if ui
                    .button("모델 폴더")
                    .on_hover_text("오프라인 OCR 자산(assets) 디렉터리 지정")
                    .clicked()
                {
                    self.pick_assets_dir();
                }

                if self.session.is_some() {
                    ui.separator();
                    if ui.button("-").clicked() {
                        self.zoom = (self.zoom * 0.8).clamp(0.1, 8.0);
                    }
                    ui.label(
                        RichText::new(format!("{:.0}%", self.zoom * 100.0))
                            .monospace()
                            .size(12.5),
                    );
                    if ui.button("+").clicked() {
                        self.zoom = (self.zoom * 1.25).clamp(0.1, 8.0);
                    }
                    if ui.button("맞춤").on_hover_text("화면 맞춤 (0)").clicked() {
                        self.fit_next_frame = true;
                    }
                    ui.checkbox(&mut self.show_overlay, "배지 (V)");
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let has_session = self.session.is_some();
                    let can_export = has_session && !busy;
                    let export_btn = Button::new(
                        RichText::new("내보내기 (Ctrl+S)")
                            .strong()
                            .color(if can_export {
                                pal.accent_text
                            } else {
                                pal.muted
                            }),
                    )
                    .fill(if can_export { pal.accent } else { pal.panel_bg });
                    if ui
                        .add_enabled(can_export, export_btn)
                        .on_hover_text("수정된 오버레이 PNG, CSV, JSON 저장")
                        .clicked()
                    {
                        self.pick_and_export();
                    }

                    if has_session {
                        ui.checkbox(&mut self.allow_overwrite, "덮어쓰기");
                    }

                    if ui.button("단축키").clicked() {
                        self.show_help_modal = true;
                    }

                    let theme_label = match self.theme_mode {
                        ThemeMode::Light => "다크",
                        ThemeMode::Dark => "라이트",
                    };
                    if ui.button(theme_label).clicked() {
                        self.theme_mode = match self.theme_mode {
                            ThemeMode::Light => ThemeMode::Dark,
                            ThemeMode::Dark => ThemeMode::Light,
                        };
                        apply_theme(ui.ctx(), self.theme_mode);
                    }
                });
            });
        });
    }

    fn render_bottom_bar(&self, ui: &mut Ui) {
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.card_bg)
            .inner_margin(Margin::symmetric(12, 6))
            .stroke(Stroke::new(1.0, pal.border));

        egui::Panel::bottom("status_bar")
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if self.pending_ocr.is_some() {
                        ui.spinner();
                    }
                    if let Some(err) = self.last_error.as_deref() {
                        ui.label(RichText::new(err).color(pal.danger).size(12.5));
                    } else {
                        ui.label(RichText::new(&self.status_message).size(12.5));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Fast-OCR v{VERSION} · 오프라인 전용"))
                                .size(12.0)
                                .color(pal.muted),
                        );
                        ui.separator();
                        ui.label(
                            RichText::new(format!("규칙: {}", file_label(&self.rules_path)))
                                .size(12.0)
                                .color(pal.muted),
                        );
                        if self.session.as_ref().is_some_and(|s| s.dirty) {
                            ui.separator();
                            ui.label(
                                RichText::new("저장되지 않은 수정 있음")
                                    .strong()
                                    .size(12.0)
                                    .color(pal.review),
                            );
                        }
                    });
                });
            });
    }

    fn render_filmstrip_panel(&mut self, ui: &mut Ui) {
        let Some(page_len) = self.session.as_ref().map(|s| s.document.pages.len()) else {
            return;
        };
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::same(8))
            .stroke(Stroke::new(1.0, pal.border));

        egui::Panel::left("page_filmstrip")
            .resizable(false)
            .default_size(148.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("페이지 ({page_len})"))
                            .strong()
                            .size(13.0),
                    );
                });
                ui.add_space(4.0);

                // Lazily generate downscaled miniature thumbnails so large multipage TIFFs stay fast.
                if let Some(session) = self.session.as_ref() {
                    if self.thumb_textures.len() != session.raw_pages.len() {
                        self.thumb_textures = vec![None; session.raw_pages.len()];
                    }
                    for (idx, raw_page) in session.raw_pages.iter().enumerate() {
                        if self.thumb_textures[idx].is_none() {
                            let color_img = make_thumbnail(&raw_page.raw_image, 122);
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
                let active_idx = self.session.as_ref().map_or(0, |s| s.current_page_idx);

                ScrollArea::vertical()
                    .id_salt("filmstrip_scroll")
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
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    ui.set_width(118.0);
                                    if let Some(Some(tex)) = self.thumb_textures.get(idx) {
                                        let tsize = tex.resolution_vec2();
                                        let w = 114.0_f32;
                                        let h =
                                            (w * (tsize.y / tsize.x.max(1.0))).clamp(40.0, 96.0);
                                        ui.add(egui::Image::new((tex.id(), Vec2::new(w, h))));
                                    }
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{}쪽", idx + 1))
                                                .strong()
                                                .size(12.5),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if counts.needs_review > 0 {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "검토 {}",
                                                            counts.needs_review
                                                        ))
                                                        .size(11.0)
                                                        .strong()
                                                        .color(pal.review),
                                                    );
                                                } else if counts.total > 0
                                                    && counts.confirmed == counts.total
                                                {
                                                    ui.label(
                                                        RichText::new("확정 완료")
                                                            .size(11.0)
                                                            .strong()
                                                            .color(pal.confirmed),
                                                    );
                                                } else {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}건",
                                                            counts.total
                                                        ))
                                                        .size(11.0)
                                                        .color(pal.muted),
                                                    );
                                                }
                                            },
                                        );
                                    });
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
            });
    }

    fn render_inspector_panel(&mut self, ui: &mut Ui) {
        if self.session.is_none() {
            return;
        }
        let pal = self.palette();
        let frame = Frame::NONE
            .fill(pal.panel_bg)
            .inner_margin(Margin::same(10))
            .stroke(Stroke::new(1.0, pal.border));

        egui::Panel::right("inspector_panel")
            .default_size(420.0)
            .min_size(340.0)
            .frame(frame)
            .show(ui, |ui| {
                let (counts, next_review_available) = match self.session.as_ref() {
                    Some(s) => (s.summary_counts(), s.next_needs_review().is_some()),
                    None => return,
                };

                // 1. KPI Summary Card + Completion Bar
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.columns(4, |cols| {
                            render_kpi_box(&mut cols[0], "전체", counts.total, pal.text, pal.muted);
                            render_kpi_box(
                                &mut cols[1],
                                "검토필요",
                                counts.needs_review,
                                pal.review,
                                pal.muted,
                            );
                            render_kpi_box(&mut cols[2], "Auto", counts.auto, pal.auto, pal.muted);
                            render_kpi_box(
                                &mut cols[3],
                                "확정",
                                counts.confirmed,
                                pal.confirmed,
                                pal.muted,
                            );
                        });
                        ui.add_space(6.0);
                        let ratio = if counts.total > 0 {
                            counts.confirmed as f32 / counts.total as f32
                        } else {
                            0.0
                        };
                        ui.add(
                            ProgressBar::new(ratio)
                                .desired_height(18.0)
                                .fill(pal.confirmed)
                                .corner_radius(CornerRadius::same(6))
                                .text(format!(
                                    "확정 진행률 {:.0}% ({}/{})",
                                    ratio * 100.0,
                                    counts.confirmed,
                                    counts.total
                                )),
                        );
                    });

                ui.add_space(6.0);

                // 2. Search, Filter & Quick Workflow Actions
                if let Some(session) = self.session.as_mut() {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [ui.available_width() - 32.0, 26.0],
                            TextEdit::singleline(&mut self.search_query)
                                .hint_text("원문, 계측기, 메모, #ID 검색..."),
                        );
                        if ui.button("×").on_hover_text("검색 지우기").clicked() {
                            self.search_query.clear();
                        }
                    });

                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(
                            &mut session.filter,
                            StatusFilter::All,
                            format!("전체 ({})", counts.total),
                        );
                        ui.selectable_value(
                            &mut session.filter,
                            StatusFilter::NeedsReview,
                            format!("검토 ({})", counts.needs_review),
                        );
                        ui.selectable_value(
                            &mut session.filter,
                            StatusFilter::Auto,
                            format!("Auto ({})", counts.auto),
                        );
                        ui.selectable_value(
                            &mut session.filter,
                            StatusFilter::Confirmed,
                            format!("확정 ({})", counts.confirmed),
                        );
                    });
                }

                ui.horizontal_wrapped(|ui| {
                    let next_btn = Button::new(RichText::new("다음 검토 항목 (N)").strong().color(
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
                        if ui.button("현재 쪽 Auto 확정").clicked() {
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

                // 3. Scrollable Dimension Cards
                let (page_idx, selected_id, list_rows) = {
                    let Some(session) = self.session.as_ref() else {
                        return;
                    };
                    let pidx = session.current_page_idx;
                    let sel = session.selected_item_id;
                    let rows: Vec<ListRow> = session
                        .visible_items_filtered(pidx, &self.search_query)
                        .into_iter()
                        .map(|it| {
                            let min_conf =
                                match (it.detection_confidence, it.recognition_confidence) {
                                    (Some(d), Some(r)) if d.is_finite() && r.is_finite() => {
                                        Some(d.min(r))
                                    }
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
                    (pidx, sel, rows)
                };

                let mut next_selected = selected_id;
                let list_h = (ui.available_height() * 0.34).clamp(130.0, 210.0);

                ScrollArea::vertical()
                    .id_salt("dimension_list")
                    .max_height(list_h)
                    .show(ui, |ui| {
                        for row in &list_rows {
                            let is_sel = selected_id == Some(row.id);
                            let fg = pal.status_fg(row.status);
                            let bg = if is_sel { pal.accent_bg } else { pal.card_bg };
                            let stroke = if is_sel {
                                Stroke::new(1.8, pal.accent)
                            } else {
                                Stroke::new(1.0, pal.border)
                            };

                            let card_resp = Frame::NONE
                                .fill(bg)
                                .stroke(stroke)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let (bar_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(4.0, 22.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().rect_filled(
                                            bar_rect,
                                            CornerRadius::same(2),
                                            fg,
                                        );

                                        ui.label(
                                            RichText::new(format!("#{}", row.id))
                                                .monospace()
                                                .size(12.0)
                                                .color(pal.muted),
                                        );
                                        ui.label(RichText::new(&row.raw).strong().size(13.5));

                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if let Some(conf) = row.min_conf {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{:.0}%",
                                                            conf * 100.0
                                                        ))
                                                        .size(11.5)
                                                        .color(pal.muted),
                                                    );
                                                }
                                                let gauge_label =
                                                    row.gauge.as_deref().unwrap_or("미할당");
                                                let chip_text = if row.manual {
                                                    format!("{gauge_label} · 수동")
                                                } else {
                                                    gauge_label.to_owned()
                                                };
                                                Frame::NONE
                                                    .fill(pal.status_bg(row.status))
                                                    .corner_radius(CornerRadius::same(4))
                                                    .inner_margin(Margin::symmetric(6, 2))
                                                    .show(ui, |ui| {
                                                        ui.label(
                                                            RichText::new(chip_text)
                                                                .strong()
                                                                .size(12.0)
                                                                .color(fg),
                                                        );
                                                    });
                                            },
                                        );
                                    });
                                })
                                .response;

                            if card_resp.interact(Sense::click()).clicked() {
                                next_selected = Some(row.id);
                            }
                            ui.add_space(3.0);
                        }
                        if list_rows.is_empty() {
                            ui.label(
                                RichText::new("조건에 맞는 치수 항목이 없습니다.").color(pal.muted),
                            );
                        }
                    });

                if next_selected != selected_id
                    && let Some(session) = self.session.as_mut()
                {
                    session.selected_item_id = next_selected;
                    self.draft_key = None;
                    self.focus_selected_item();
                }

                self.sync_drafts();
                ui.add_space(4.0);

                // 4. Selected Item Detail & Quick Editing Workbench
                let Some(session) = self.session.as_mut() else {
                    return;
                };
                let Some(item) = session.selected_item().cloned() else {
                    Frame::NONE
                        .fill(pal.card_bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("도면 또는 목록에서 치수를 선택해 검토하세요.")
                                    .color(pal.muted),
                            );
                        });
                    return;
                };
                let available_gauges = session.available_gauges.clone();
                let item_id = item.id;

                ScrollArea::vertical()
                    .id_salt("selected_editor_scroll")
                    .show(ui, |ui| {
                        Frame::NONE
                            .fill(pal.card_bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("항목 #{item_id} · {}쪽", item.page))
                                            .strong()
                                            .size(14.5),
                                    );
                                    Frame::NONE
                                        .fill(pal.status_bg(item.status))
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(status_korean(item.status))
                                                    .strong()
                                                    .size(11.5)
                                                    .color(pal.status_fg(item.status)),
                                            );
                                        });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.button("자동값 복원").clicked() {
                                            session.reset_item_to_auto(page_idx, item_id);
                                            self.draft_key = None;
                                        }
                                    });
                                });

                                ui.separator();

                                Grid::new("item_props_grid")
                                    .num_columns(4)
                                    .spacing([10.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("원문").color(pal.muted));
                                        ui.label(
                                            RichText::new(
                                                item.raw_text.as_deref().unwrap_or("(없음)"),
                                            )
                                            .strong(),
                                        );
                                        ui.label(RichText::new("유형").color(pal.muted));
                                        ui.label(kind_korean(item.kind));
                                        ui.end_row();

                                        ui.label(RichText::new("공칭값").color(pal.muted));
                                        ui.label(
                                            item.nominal
                                                .map(|n| format!("{n}"))
                                                .unwrap_or_else(|| "-".to_owned()),
                                        );
                                        ui.label(RichText::new("공차").color(pal.muted));
                                        let tol_str = if let Some(tol) = item.tolerance {
                                            format_tolerance(tol)
                                        } else if let Some(hw) = item.applied_tolerance_plus_minus {
                                            format!("±{hw} (일반)")
                                        } else {
                                            "-".to_owned()
                                        };
                                        ui.label(tol_str);
                                        ui.end_row();

                                        ui.label(RichText::new("신뢰도").color(pal.muted));
                                        ui.label(format!(
                                            "{} / {}",
                                            format_conf(item.detection_confidence),
                                            format_conf(item.recognition_confidence)
                                        ));
                                        ui.label(RichText::new("자동추천").color(pal.muted));
                                        ui.label(item.auto_gauge.as_deref().unwrap_or("없음"));
                                        ui.end_row();
                                    });

                                if !item.review_reasons.is_empty() {
                                    ui.add_space(6.0);
                                    Frame::NONE
                                        .fill(pal.review_bg)
                                        .stroke(Stroke::new(1.0, pal.review))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::same(8))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            for reason in &item.review_reasons {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "• {}",
                                                        format_reason_korean(reason)
                                                    ))
                                                    .size(12.5)
                                                    .color(pal.review),
                                                );
                                            }
                                        });
                                }

                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("계측기 선택 (원클릭 변경)")
                                        .strong()
                                        .size(12.5)
                                        .color(pal.muted),
                                );

                                // 1-Click Gauge Chips populated dynamically from YAML rules.
                                let mut clicked_chip: Option<Option<String>> = None;
                                ui.horizontal_wrapped(|ui| {
                                    for g in &available_gauges {
                                        let active = item.gauge.as_deref() == Some(g.as_str());
                                        let btn = Button::new(RichText::new(g).strong().color(
                                            if active { pal.accent_text } else { pal.text },
                                        ))
                                        .fill(if active { pal.accent } else { pal.panel_bg });
                                        if ui.add(btn).clicked() {
                                            clicked_chip = Some(Some(g.clone()));
                                        }
                                    }
                                    let none_active = item.gauge.is_none();
                                    let none_btn = Button::new(RichText::new("(미할당)").color(
                                        if none_active {
                                            pal.accent_text
                                        } else {
                                            pal.muted
                                        },
                                    ))
                                    .fill(if none_active {
                                        pal.accent
                                    } else {
                                        pal.panel_bg
                                    });
                                    if ui.add(none_btn).clicked() {
                                        clicked_chip = Some(None);
                                    }
                                });
                                if let Some(new_gauge) = clicked_chip {
                                    session.set_item_gauge(page_idx, item_id, new_gauge.clone());
                                    self.custom_gauge_draft = new_gauge.unwrap_or_default();
                                }

                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [ui.available_width() - 60.0, 26.0],
                                        TextEdit::singleline(&mut self.custom_gauge_draft)
                                            .hint_text("직접 계측기명 입력..."),
                                    );
                                    if ui.button("적용").clicked() {
                                        let val = self.custom_gauge_draft.clone();
                                        session.set_item_gauge(page_idx, item_id, Some(val));
                                    }
                                });

                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    let conf_active = item.status == InspectionStatus::Confirmed;
                                    let confirm_btn = Button::new(
                                        RichText::new("확정 완료 (Enter)").strong().color(
                                            if conf_active {
                                                Color32::WHITE
                                            } else {
                                                pal.confirmed
                                            },
                                        ),
                                    )
                                    .fill(if conf_active {
                                        pal.confirmed
                                    } else {
                                        pal.confirmed_bg
                                    });
                                    if ui.add(confirm_btn).clicked() {
                                        session.set_item_status(
                                            page_idx,
                                            item_id,
                                            InspectionStatus::Confirmed,
                                        );
                                    }

                                    let rev_active = item.status == InspectionStatus::NeedsReview;
                                    let rev_btn = Button::new(
                                        RichText::new("검토필요").strong().color(if rev_active {
                                            Color32::WHITE
                                        } else {
                                            pal.review
                                        }),
                                    )
                                    .fill(if rev_active {
                                        pal.review
                                    } else {
                                        pal.review_bg
                                    });
                                    if ui.add(rev_btn).clicked() {
                                        session.set_item_status(
                                            page_idx,
                                            item_id,
                                            InspectionStatus::NeedsReview,
                                        );
                                    }

                                    let auto_active = item.status == InspectionStatus::Auto;
                                    let auto_btn = Button::new(
                                        RichText::new("Auto").strong().color(if auto_active {
                                            Color32::WHITE
                                        } else {
                                            pal.auto
                                        }),
                                    )
                                    .fill(if auto_active { pal.auto } else { pal.auto_bg });
                                    if ui.add(auto_btn).clicked() {
                                        session.set_item_status(
                                            page_idx,
                                            item_id,
                                            InspectionStatus::Auto,
                                        );
                                    }
                                });

                                ui.add_space(4.0);
                                let note_resp = ui.add(
                                    TextEdit::singleline(&mut self.note_draft)
                                        .hint_text("검사자 메모 입력...")
                                        .desired_width(f32::INFINITY),
                                );
                                if note_resp.changed() {
                                    session.set_item_note(
                                        page_idx,
                                        item_id,
                                        Some(self.note_draft.clone()),
                                    );
                                }
                            });
                    });
            });
    }

    fn render_welcome_view(&mut self, ui: &mut Ui, avail_rect: Rect) {
        let pal = self.palette();
        let missing_assets = OarEngine::missing_assets(&self.assets_dir);
        let rules_preview = RuleEngine::from_yaml_file(&self.rules_path)
            .map(|r| r.configured_gauges())
            .map_err(|e| e.to_string());

        let mut open_tiff_clicked = false;
        let mut open_json_clicked = false;
        let mut pick_assets_clicked = false;
        let mut pick_rules_clicked = false;

        let area_w = (avail_rect.width() - 48.0).clamp(480.0, 720.0);
        Area::new(Id::unique("welcome_dashboard"))
            .order(Order::Middle)
            .fixed_pos(Pos2::new(
                (avail_rect.center().x - area_w * 0.5 - 28.0).max(avail_rect.min.x + 16.0),
                (avail_rect.center().y - 235.0).max(avail_rect.min.y + 16.0),
            ))
            .show(ui.ctx(), |ui| {
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(28))
                    .show(ui, |ui| {
                        ui.set_width(area_w);

                        ui.horizontal(|ui| {
                            Frame::NONE
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("CAD · OCR")
                                            .strong()
                                            .size(13.0)
                                            .color(pal.accent_text),
                                    );
                                });
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Fast-OCR 도면 계측기 검토 워크벤치")
                                    .strong()
                                    .size(22.0),
                            );
                        });

                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "TIFF · PDF · PNG · JPG · BMP · WebP 도면에서 치수를 판독하고 계측기(V.C, M.M, R.G, C.G, 줄자, 3차원)를 확인·수정해 PNG/CSV로 저장합니다.",
                            )
                            .color(pal.muted),
                        );

                        ui.add_space(16.0);

                        Frame::NONE
                            .fill(pal.panel_bg)
                            .stroke(Stroke::new(1.5, pal.accent))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(22))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(
                                            "여기에 TIFF / PDF / 이미지 도면 또는 results.json 파일을 끌어다 놓으세요",
                                        )
                                        .strong()
                                        .size(15.0),
                                    );
                                    ui.add_space(12.0);
                                    ui.horizontal(|ui| {
                                        let total_w = ui.available_width();
                                        ui.add_space(((total_w - 360.0) * 0.5).max(0.0));
                                        let primary = Button::new(
                                            RichText::new("  도면 열기 (TIFF/PDF/이미지)  ")
                                                .strong()
                                                .size(14.5)
                                                .color(pal.accent_text),
                                        )
                                        .fill(pal.accent)
                                        .min_size(Vec2::new(170.0, 36.0));
                                        if ui.add(primary).clicked() {
                                            open_tiff_clicked = true;
                                        }
                                        ui.add_space(8.0);
                                        let secondary = Button::new(
                                            RichText::new("  검토 결과 열기 (.json)  ").size(14.0),
                                        )
                                        .min_size(Vec2::new(150.0, 36.0));
                                        if ui.add(secondary).clicked() {
                                            open_json_clicked = true;
                                        }
                                    });
                                });
                            });

                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("오프라인 환경 준비 상태").strong().size(13.0).color(pal.muted),
                        );
                        ui.add_space(6.0);

                        ui.columns(3, |cols| {
                            // Card 1: OCR Models
                            Frame::NONE
                                .fill(pal.panel_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(10))
                                .show(&mut cols[0], |ui| {
                                    ui.set_min_height(88.0);
                                    ui.label(RichText::new("OCR 오프라인 모델").strong());
                                    if missing_assets.is_empty() {
                                        ui.label(
                                            RichText::new(format!(
                                                "준비 완료 ({}/{} 파일)",
                                                REQUIRED_ASSET_FILES.len(),
                                                REQUIRED_ASSET_FILES.len()
                                            ))
                                            .size(12.5)
                                            .color(pal.confirmed),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new(format!(
                                                "누락 {}개 (JSON 열기는 가능)",
                                                missing_assets.len()
                                            ))
                                            .size(12.5)
                                            .color(pal.review),
                                        );
                                    }
                                    if ui.small_button("폴더 변경").clicked() {
                                        pick_assets_clicked = true;
                                    }
                                });

                            // Card 2: YAML Rules
                            Frame::NONE
                                .fill(pal.panel_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(10))
                                .show(&mut cols[1], |ui| {
                                    ui.set_min_height(88.0);
                                    ui.label(RichText::new("계측기 규칙 YAML").strong());
                                    match &rules_preview {
                                        Ok(gauges) => {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} ({}종)",
                                                    file_label(&self.rules_path),
                                                    gauges.len()
                                                ))
                                                .size(12.5)
                                                .color(pal.confirmed),
                                            );
                                        }
                                        Err(_) => {
                                            ui.label(
                                                RichText::new("규칙 파일 확인 필요")
                                                    .size(12.5)
                                                    .color(pal.danger),
                                            );
                                        }
                                    }
                                    if ui.small_button("규칙 선택").clicked() {
                                        pick_rules_clicked = true;
                                    }
                                });

                            // Card 3: System Font & Air-Gap Guarantee
                            Frame::NONE
                                .fill(pal.panel_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(10))
                                .show(&mut cols[2], |ui| {
                                    ui.set_min_height(88.0);
                                    ui.label(RichText::new("한글 폰트 · 보안").strong());
                                    if self.render_font.is_some() {
                                        ui.label(
                                            RichText::new("맑은 고딕 로드 완료")
                                                .size(12.5)
                                                .color(pal.confirmed),
                                        );
                                    } else {
                                        ui.label(
                                            RichText::new("시스템 폰트 확인 필요")
                                                .size(12.5)
                                                .color(pal.review),
                                        );
                                    }
                                    ui.label(
                                        RichText::new("외부 네트워크 통신 없음")
                                            .size(11.5)
                                            .color(pal.muted),
                                    );
                                });
                        });

                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(ADVISORY_NOTICE)
                                .strong()
                                .size(12.5)
                                .color(pal.review),
                        );
                    });
            });

        if open_tiff_clicked {
            self.pick_and_open_tiff(ui.ctx());
        } else if open_json_clicked {
            self.pick_and_open_json(ui.ctx());
        } else if pick_assets_clicked {
            self.pick_assets_dir();
        } else if pick_rules_clicked {
            self.pick_and_load_rules();
        }
    }

    fn render_canvas(&mut self, ui: &mut Ui) {
        let pal = self.palette();

        // Advisory strip right above canvas when a session is active.
        if self.session.is_some() {
            let banner_frame = Frame::NONE
                .fill(pal.review_bg)
                .inner_margin(Margin::symmetric(12, 5))
                .stroke(Stroke::new(1.0, pal.border));
            egui::Panel::top("advisory_strip")
                .frame(banner_frame)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(ADVISORY_NOTICE)
                                .strong()
                                .size(12.5)
                                .color(pal.review),
                        );
                        if self
                            .session
                            .as_ref()
                            .is_some_and(|s| !s.has_clean_base_images)
                        {
                            ui.separator();
                            ui.label(
                                RichText::new("참고: 원본 도면 없이 기존 오버레이 PNG에서 열림")
                                    .size(12.0)
                                    .color(pal.danger),
                            );
                        }
                    });
                });
        }

        let mut switch_delta: Option<isize> = None;

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.canvas_bg))
            .show(ui, |ui| {
                let avail_rect = ui.available_rect_before_wrap();
                self.canvas_avail_size = avail_rect.size();

                let (response, painter) =
                    ui.allocate_painter(avail_rect.size(), Sense::click_and_drag());
                painter.rect_filled(avail_rect, 0.0, pal.canvas_bg);

                if self.session.is_none() {
                    self.render_welcome_view(ui, avail_rect);
                    return;
                }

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
                        let size = [
                            raw_page.raw_image.width() as usize,
                            raw_page.raw_image.height() as usize,
                        ];
                        let color_img = ColorImage::from_rgb(size, raw_page.raw_image.as_raw());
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
                    let scale_x = (avail_rect.width() - 32.0) / img_dims.0;
                    let scale_y = (avail_rect.height() - 64.0) / img_dims.1;
                    self.zoom = scale_x.min(scale_y).clamp(0.1, 4.0);
                    self.pan = Vec2::ZERO;
                    self.fit_next_frame = false;
                }

                if response.double_clicked() {
                    self.fit_next_frame = true;
                } else if response.dragged() {
                    self.pan += response.drag_delta();
                }

                let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                if response.hovered() && scroll_y.abs() > 0.0 {
                    let factor = if scroll_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
                    let old_zoom = self.zoom;
                    self.zoom = (self.zoom * factor).clamp(0.1, 8.0);
                    if let Some(pointer) = response.hover_pos() {
                        let center = avail_rect.center() + self.pan;
                        let rel = (pointer - center) / old_zoom;
                        self.pan -= rel * (self.zoom - old_zoom);
                    }
                }

                let draw_size = Vec2::new(img_dims.0 * self.zoom, img_dims.1 * self.zoom);
                let img_rect = Rect::from_center_size(avail_rect.center() + self.pan, draw_size);

                // Drop subtle paper border under drawing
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

                let hovered_item_id = response.hover_pos().and_then(|pos| {
                    let ix = (pos.x - img_rect.min.x) / self.zoom;
                    let iy = (pos.y - img_rect.min.y) / self.zoom;
                    self.session.as_ref()?.hit_test_item(page_idx, ix, iy)
                });

                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let ix = (pos.x - img_rect.min.x) / self.zoom;
                    let iy = (pos.y - img_rect.min.y) / self.zoom;
                    if let Some(session) = self.session.as_mut()
                        && let Some(hit_id) = session.hit_test_item(page_idx, ix, iy)
                    {
                        session.selected_item_id = Some(hit_id);
                        self.draft_key = None;
                    }
                }

                let mut hovered_tooltip: Option<(String, String, Option<f32>)> = None;
                if let Some(session) = self.session.as_ref()
                    && let Some(page) = session.document.pages.get(page_idx)
                {
                    let to_screen = |x: f32, y: f32| {
                        Pos2::new(
                            img_rect.min.x + x * self.zoom,
                            img_rect.min.y + y * self.zoom,
                        )
                    };
                    for item in &page.items {
                        let selected = session.selected_item_id == Some(item.id);
                        let hovered = hovered_item_id == Some(item.id);
                        if hovered {
                            let conf =
                                match (item.detection_confidence, item.recognition_confidence) {
                                    (Some(d), Some(r)) if d.is_finite() && r.is_finite() => {
                                        Some(d.min(r))
                                    }
                                    _ => None,
                                };
                            hovered_tooltip = Some((
                                item.raw_text
                                    .clone()
                                    .unwrap_or_else(|| "(빈 값)".to_owned()),
                                item.gauge.clone().unwrap_or_else(|| "미할당".to_owned()),
                                conf,
                            ));
                        }
                        if self.show_overlay || selected || hovered {
                            paint_item_overlay(
                                &painter, item, selected, hovered, self.zoom, pal, &to_screen,
                            );
                        }
                    }
                }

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
                        Color32::from_rgba_unmultiplied(15, 23, 42, 230),
                    );
                    painter.galley(
                        tip_rect.min + Vec2::new(7.0, 4.0),
                        tip_galley,
                        Color32::WHITE,
                    );
                }

                // Floating bottom-center HUD pill
                let total_pages = self
                    .session
                    .as_ref()
                    .map_or(1, |s| s.document.pages.len().max(1));
                let cursor_coords = response.hover_pos().map(|pos| {
                    let ix = ((pos.x - img_rect.min.x) / self.zoom).round() as i32;
                    let iy = ((pos.y - img_rect.min.y) / self.zoom).round() as i32;
                    (ix, iy)
                });

                Area::new(Id::unique("canvas_hud"))
                    .order(Order::Middle)
                    .fixed_pos(Pos2::new(
                        (avail_rect.center().x - 165.0).max(avail_rect.min.x + 8.0),
                        (avail_rect.max.y - 44.0).max(avail_rect.min.y + 8.0),
                    ))
                    .show(ui.ctx(), |ui| {
                        Frame::NONE
                            .fill(pal.card_bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(18))
                            .inner_margin(Margin::symmetric(12, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.add_enabled(page_idx > 0, Button::new("◀")).clicked() {
                                        switch_delta = Some(-1);
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} / {}쪽",
                                            page_idx + 1,
                                            total_pages
                                        ))
                                        .strong()
                                        .size(12.5),
                                    );
                                    if ui
                                        .add_enabled(page_idx + 1 < total_pages, Button::new("▶"))
                                        .clicked()
                                    {
                                        switch_delta = Some(1);
                                    }
                                    ui.separator();
                                    ui.label(
                                        RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                            .monospace()
                                            .size(12.0),
                                    );
                                    if ui.small_button("화면 맞춤").clicked() {
                                        self.fit_next_frame = true;
                                    }
                                    if let Some((cx, cy)) = cursor_coords {
                                        ui.separator();
                                        ui.label(
                                            RichText::new(format!("{cx}, {cy} px"))
                                                .monospace()
                                                .size(11.5)
                                                .color(pal.muted),
                                        );
                                    }
                                });
                            });
                    });
            });

        if let Some(delta) = switch_delta
            && let Some(cur) = self.session.as_ref().map(|s| s.current_page_idx)
        {
            let target = (cur as isize + delta).max(0) as usize;
            self.switch_page(target);
        }
    }

    fn render_overlays_and_modals(&mut self, ctx: &egui::Context) {
        let pal = self.palette();

        // Drag & drop hover indicator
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
                                    "파일을 놓아 열기 (TIFF/PDF/이미지, results.json, rules.yaml)",
                                )
                                .strong()
                                .size(17.0)
                                .color(pal.accent),
                            );
                        });
                });
        }

        // Background OCR progress modal
        if self.pending_ocr.is_some() {
            egui::Window::new("오프라인 OCR 분석 중")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(320.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add_space(6.0);
                        let msg = if self.ocr_progress_page == 0 {
                            format!("{} 모델 검증 및 로딩 중...", self.ocr_target_name)
                        } else {
                            format!(
                                "{} — {}쪽 치수 인식 중...",
                                self.ocr_target_name, self.ocr_progress_page
                            )
                        };
                        ui.label(RichText::new(msg).strong());
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("모든 처리는 로컬 CPU/ONNX 런타임에서만 실행됩니다.")
                            .size(12.0)
                            .color(pal.muted),
                    );
                });
        }

        // Shortcuts / Info modal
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
                        RichText::new("폐쇄망 오프라인 전용 도면 치수 OCR 및 계측기 검토 도구")
                            .size(12.5)
                            .color(pal.muted),
                    );
                    ui.separator();
                    Grid::new("shortcut_grid")
                        .num_columns(2)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            for (key, desc) in [
                                ("Ctrl + O", "도면(TIFF/PDF/이미지) 열기"),
                                ("Ctrl + S", "PNG / CSV / JSON 내보내기"),
                                ("N 또는 Space", "다음 검토 필요(NeedsReview) 항목 이동"),
                                ("Enter", "선택 항목 확정(Confirmed)"),
                                ("↑ / ↓", "현재 목록에서 이전/다음 치수 선택"),
                                ("← / →", "이전/다음 도면 페이지 이동"),
                                ("F", "선택 치수로 화면 중심 이동"),
                                ("V", "도면 위 계측기 배지 표시 전환"),
                                ("마우스 휠 / 드래그 / 더블클릭", "줌 / 팬 / 화면 맞춤(0)"),
                            ] {
                                ui.label(RichText::new(key).strong().monospace().color(pal.accent));
                                ui.label(desc);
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

        // Unsaved exit guard modal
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

        // Password-protected PDF modal
        if let Some(prompt) = self.pdf_password_modal.take() {
            let mut action = None; // Some(true) = submit, Some(false) = cancel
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
                        egui::TextEdit::singleline(&mut self.pdf_password_draft)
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
                        self.start_ocr_with_password(ctx, prompt.path, Some(pw));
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
        self.poll_pending_ocr();
        self.handle_shortcuts_and_drops(ui.ctx());
        self.render_top_header(ui);
        self.render_bottom_bar(ui);
        self.render_filmstrip_panel(ui);
        self.render_inspector_panel(ui);
        self.render_canvas(ui);
        self.render_overlays_and_modals(ui.ctx());
    }
}

fn paint_item_overlay(
    painter: &egui::Painter,
    item: &AnnotationItem,
    selected: bool,
    hovered: bool,
    zoom: f32,
    pal: Palette,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    let color = pal.status_fg(item.status);
    let points: Vec<Pos2> = item
        .polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| to_screen(pt.x, pt.y))
        .collect();
    if points.len() >= 2 {
        let width = if selected {
            3.0
        } else if hovered {
            2.4
        } else {
            1.7
        };
        painter.add(egui::Shape::closed_line(points, Stroke::new(width, color)));
    }

    let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
        return;
    };
    let screen_box = Rect::from_min_max(to_screen(min_x, min_y), to_screen(max_x, max_y));
    if selected {
        painter.rect_stroke(
            screen_box.expand(4.0),
            CornerRadius::same(3),
            Stroke::new(2.2, pal.selected),
            StrokeKind::Outside,
        );
    } else if hovered {
        painter.rect_stroke(
            screen_box.expand(3.0),
            CornerRadius::same(3),
            Stroke::new(1.5, pal.accent),
            StrokeKind::Outside,
        );
    }

    let label = match (item.gauge.as_deref(), item.status) {
        (Some(g), InspectionStatus::Auto) => g.to_owned(),
        (Some(g), InspectionStatus::NeedsReview) => format!("{g} (검토)"),
        (Some(g), InspectionStatus::Confirmed) => format!("{g} (확정)"),
        (None, InspectionStatus::Confirmed) => "(확정)".to_owned(),
        (None, InspectionStatus::Auto | InspectionStatus::NeedsReview) => "(검토)".to_owned(),
    };
    let font_size = (14.5 * zoom.clamp(0.65, 1.35)).clamp(11.0, 20.0);
    let galley = painter.layout_no_wrap(label, FontId::proportional(font_size), Color32::WHITE);
    let badge_size = galley.size() + Vec2::new(10.0, 4.0);
    let badge_pos = Pos2::new(
        screen_box.min.x,
        (screen_box.min.y - badge_size.y - 4.0).max(2.0),
    );
    let badge_rect = Rect::from_min_size(badge_pos, badge_size);

    painter.rect_filled(
        badge_rect.expand(1.0),
        CornerRadius::same(3),
        Color32::WHITE,
    );
    painter.rect_filled(badge_rect, CornerRadius::same(2), color);
    painter.galley(badge_rect.min + Vec2::new(5.0, 2.0), galley, Color32::WHITE);
}

fn render_kpi_box(ui: &mut Ui, label: &str, value: usize, color: Color32, muted: Color32) {
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(format!("{value}"))
                .strong()
                .size(18.0)
                .color(color),
        );
        ui.label(RichText::new(label).size(11.5).color(muted));
    });
}

fn make_thumbnail(image: &RgbImage, max_width: u32) -> ColorImage {
    let w = image.width().max(1);
    let h = image.height().max(1);
    let target_w = max_width.min(w).max(1);
    let target_h = ((u64::from(h) * u64::from(target_w)) / u64::from(w)).max(1) as u32;
    let mut rgb = Vec::with_capacity((target_w * target_h * 3) as usize);

    for ty in 0..target_h {
        let sy = ((u64::from(ty) * u64::from(h)) / u64::from(target_h)) as u32;
        for tx in 0..target_w {
            let sx = ((u64::from(tx) * u64::from(w)) / u64::from(target_w)) as u32;
            let px = image.get_pixel(sx.min(w - 1), sy.min(h - 1)).0;
            rgb.extend_from_slice(&px);
        }
    }
    ColorImage::from_rgb([target_w as usize, target_h as usize], &rgb)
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
