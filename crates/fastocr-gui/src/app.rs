//! Interactive desktop confirmation and manual override UI built with eframe/egui.
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

use eframe::{
    CreationContext,
    egui::{
        self, Align2, Color32, ColorImage, ComboBox, CornerRadius, FontData, FontDefinitions,
        FontFamily, FontId, Frame, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind,
        TextureHandle, TextureOptions, Ui, Vec2,
    },
};
use fastocr_ocr::OarEngine;
use fastocr_parse::{Kind, Tolerance};
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, FontFace, InspectionStatus, font::read_font_bytes,
    read_system_malgun_bytes,
};
use fastocr_rules::RuleEngine;
use rfd::FileDialog;

use crate::{
    args::GuiArgs,
    session::{ReviewSession, StatusFilter, finite_bbox},
};

const AUTO_COLOR: Color32 = Color32::from_rgb(0, 114, 178);
const NEEDS_REVIEW_COLOR: Color32 = Color32::from_rgb(213, 94, 0);
const CONFIRMED_COLOR: Color32 = Color32::from_rgb(0, 158, 115);

pub struct FastOcrApp {
    rules_path: PathBuf,
    assets_dir: PathBuf,
    font_path: Option<PathBuf>,
    render_font: Option<FontFace>,
    session: Option<ReviewSession>,
    pending_ocr: Option<Receiver<Result<ReviewSession, String>>>,
    texture: Option<(usize, TextureHandle)>,
    zoom: f32,
    pan: Vec2,
    fit_next_frame: bool,
    show_overlay: bool,
    allow_overwrite: bool,
    custom_gauge_draft: String,
    note_draft: String,
    draft_key: Option<(usize, usize)>,
    status_message: String,
    last_error: Option<String>,
}

impl FastOcrApp {
    pub fn new(cc: &CreationContext<'_>, args: GuiArgs) -> Self {
        let mut status_notes = Vec::new();
        let (render_font, font_error) = load_runtime_fonts(&cc.egui_ctx, args.font_path.as_deref());
        if let Some(err) = font_error {
            status_notes.push(err);
        }

        let mut app = Self {
            rules_path: args.rules_path,
            assets_dir: args.assets_dir,
            font_path: args.font_path,
            render_font,
            session: None,
            pending_ocr: None,
            texture: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_next_frame: true,
            show_overlay: true,
            allow_overwrite: true,
            custom_gauge_draft: String::new(),
            note_draft: String::new(),
            draft_key: None,
            status_message: if status_notes.is_empty() {
                "도면(.tif/.tiff) 또는 기존 results.json 파일을 열어 검토를 시작하세요.".to_owned()
            } else {
                status_notes.join(" | ")
            },
            last_error: None,
        };

        if let Some(open_path) = args.open_path {
            app.open_path(&cc.egui_ctx, open_path);
        }

        app
    }

    fn open_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        let is_json = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));

        if is_json {
            match RuleEngine::from_yaml_file(&self.rules_path)
                .map_err(anyhow::Error::from)
                .and_then(|rules| {
                    ReviewSession::from_results_json(&path, self.rules_path.clone(), &rules)
                }) {
                Ok(session) => {
                    self.install_session(session, format!("JSON 로드 완료: {}", path.display()))
                }
                Err(err) => self.set_error(format!("JSON 열기 실패: {err:#}")),
            }
            return;
        }

        self.start_tiff_ocr(ctx, path);
    }

    fn start_tiff_ocr(&mut self, ctx: &egui::Context, tiff_path: PathBuf) {
        if self.pending_ocr.is_some() {
            self.set_error("이미 OCR 작업이 진행 중입니다.".to_owned());
            return;
        }
        let rules_path = self.rules_path.clone();
        let assets_dir = self.assets_dir.clone();
        let ctx_clone = ctx.clone();
        let display = tiff_path.display().to_string();

        let (tx, rx) = mpsc::channel();
        self.pending_ocr = Some(rx);
        self.last_error = None;
        self.status_message = format!("오프라인 OCR 실행 중: {display}");

        thread::spawn(move || {
            let outcome = (|| -> anyhow::Result<ReviewSession> {
                let rules = RuleEngine::from_yaml_file(&rules_path)?;
                let engine = OarEngine::load(&assets_dir)?;
                ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &engine)
            })();
            let _ = tx.send(outcome.map_err(|err| format!("{err:#}")));
            ctx_clone.request_repaint();
        });
    }

    fn poll_pending_ocr(&mut self) {
        let Some(rx) = self.pending_ocr.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(session)) => {
                self.pending_ocr = None;
                let counts = session.summary_counts();
                let msg = format!(
                    "OCR 완료: {} ({}쪽, 전체 {} / Auto {} / 검토필요 {})",
                    session.document.source_file,
                    session.document.pages.len(),
                    counts.total,
                    counts.auto,
                    counts.needs_review
                );
                self.install_session(session, msg);
            }
            Ok(Err(err)) => {
                self.pending_ocr = None;
                self.set_error(format!("TIFF OCR 실패: {err}"));
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending_ocr = None;
                self.set_error("OCR 작업 스레드가 예기치 않게 종료되었습니다.".to_owned());
            }
        }
    }

    fn install_session(&mut self, session: ReviewSession, message: String) {
        self.session = Some(session);
        self.texture = None;
        self.fit_next_frame = true;
        self.draft_key = None;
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
                        "규칙 재적용 완료 ({}): 자동 갱신 {}건, 확정/수동 유지 {}건",
                        new_rules_path.display(),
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

    fn export_session(&mut self, out_dir: PathBuf) {
        let allow_overwrite = self.allow_overwrite;
        let font = match self.ensure_render_font() {
            Ok(face) => face.clone(),
            Err(msg) => {
                self.set_error(msg);
                return;
            }
        };
        let Some(session) = self.session.as_mut() else {
            return;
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
            }
            Err(err) => self.set_error(format!("내보내기 실패: {err:#}")),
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

    fn render_top_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("top_toolbar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let busy = self.pending_ocr.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new("TIFF 열기"))
                    .clicked()
                    && let Some(path) = FileDialog::new()
                        .add_filter("TIFF 도면", &["tif", "tiff"])
                        .pick_file()
                {
                    self.start_tiff_ocr(ui.ctx(), path);
                }

                if ui
                    .add_enabled(!busy, egui::Button::new("JSON 열기"))
                    .clicked()
                    && let Some(path) = FileDialog::new()
                        .add_filter("Fast-OCR 결과 JSON", &["json"])
                        .pick_file()
                {
                    self.open_path(ui.ctx(), path);
                }

                if ui.button("규칙 YAML 선택").clicked()
                    && let Some(path) = FileDialog::new()
                        .add_filter("YAML 규칙", &["yaml", "yml"])
                        .pick_file()
                {
                    self.reload_rules_from_path(path);
                }

                if ui.button("규칙 재적용").clicked() {
                    let current = self.rules_path.clone();
                    self.reload_rules_from_path(current);
                }

                let has_session = self.session.is_some();
                if ui
                    .add_enabled(has_session && !busy, egui::Button::new("PNG/CSV 내보내기"))
                    .clicked()
                    && let Some(dir) = FileDialog::new().pick_folder()
                {
                    self.export_session(dir);
                }
                ui.checkbox(&mut self.allow_overwrite, "덮어쓰기 허용");

                ui.separator();

                if let Some(session) = self.session.as_mut() {
                    let total_pages = session.document.pages.len();
                    let cur = session.current_page_idx;
                    if ui.add_enabled(cur > 0, egui::Button::new("◀")).clicked() {
                        session.select_page(cur - 1);
                        self.texture = None;
                        self.fit_next_frame = true;
                    }
                    ui.label(format!("{} / {}쪽", cur + 1, total_pages));
                    if ui
                        .add_enabled(cur + 1 < total_pages, egui::Button::new("▶"))
                        .clicked()
                    {
                        session.select_page(cur + 1);
                        self.texture = None;
                        self.fit_next_frame = true;
                    }
                }

                ui.separator();

                if ui.button("-").clicked() {
                    self.zoom = (self.zoom * 0.8).clamp(0.1, 8.0);
                }
                ui.label(format!("{:.0}%", self.zoom * 100.0));
                if ui.button("+").clicked() {
                    self.zoom = (self.zoom * 1.25).clamp(0.1, 8.0);
                }
                if ui.button("100%").clicked() {
                    self.zoom = 1.0;
                    self.pan = Vec2::ZERO;
                }
                if ui.button("화면 맞춤").clicked() {
                    self.fit_next_frame = true;
                }
                ui.checkbox(&mut self.show_overlay, "오버레이 표시");
            });
        });

        egui::Panel::top("advisory_banner").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(ADVISORY_NOTICE)
                        .strong()
                        .color(Color32::from_rgb(180, 75, 0)),
                );
                if let Some(session) = self.session.as_ref() {
                    let counts = session.summary_counts();
                    ui.separator();
                    ui.label(format!(
                        "전체 {} | Auto {} | 검토필요 {} | 확정 {} | 수동수정 {}",
                        counts.total,
                        counts.auto,
                        counts.needs_review,
                        counts.confirmed,
                        counts.manual_overrides
                    ));
                    if !session.has_clean_base_images {
                        ui.separator();
                        ui.label(
                            RichText::new(
                                "주의: 원본 TIFF 없이 기존 오버레이 PNG 위에서 열렸습니다.",
                            )
                            .color(NEEDS_REVIEW_COLOR),
                        );
                    }
                }
            });
        });
    }

    fn render_bottom_bar(&self, ui: &mut Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.pending_ocr.is_some() {
                    ui.spinner();
                }
                if let Some(err) = self.last_error.as_deref() {
                    ui.label(RichText::new(err).color(Color32::from_rgb(190, 40, 40)));
                } else {
                    ui.label(&self.status_message);
                }
                ui.separator();
                ui.label(format!("규칙: {}", self.rules_path.display()));
                if self.session.as_ref().is_some_and(|s| s.dirty) {
                    ui.separator();
                    ui.label(
                        RichText::new("저장되지 않은 변경 있음")
                            .strong()
                            .color(NEEDS_REVIEW_COLOR),
                    );
                }
            });
        });
    }

    fn render_inspector_panel(&mut self, ui: &mut Ui) {
        egui::Panel::right("inspector_panel")
            .default_size(390.0)
            .min_size(310.0)
            .show(ui, |ui| {
                let Some(session) = self.session.as_mut() else {
                    ui.heading("검사 항목");
                    ui.label("열린 도면이 없습니다.");
                    ui.separator();
                    ui.label("지원 입력:");
                    ui.label("• .tif / .tiff 멀티페이지 도면 (오프라인 OCR 실행)");
                    ui.label("• CLI/GUI가 저장한 results.json");
                    return;
                };

                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut session.filter, StatusFilter::All, "전체");
                    ui.selectable_value(&mut session.filter, StatusFilter::NeedsReview, "검토필요");
                    ui.selectable_value(&mut session.filter, StatusFilter::Auto, "Auto");
                    ui.selectable_value(&mut session.filter, StatusFilter::Confirmed, "확정");
                });

                ui.horizontal_wrapped(|ui| {
                    if ui.button("현재 쪽 Auto 확정").clicked() {
                        let count = session.confirm_current_page_auto();
                        self.status_message = format!("현재 페이지 Auto {count}건 확정");
                    }
                    if ui.button("전체 Auto 확정").clicked() {
                        let count = session.confirm_all_auto();
                        self.status_message = format!("전체 페이지 Auto {count}건 확정");
                    }
                });

                ui.separator();
                ui.heading("치수 목록");

                let page_idx = session.current_page_idx;
                let selected_id = session.selected_item_id;
                let list_rows: Vec<(usize, String, Option<String>, InspectionStatus, bool)> =
                    session
                        .visible_items(page_idx)
                        .into_iter()
                        .map(|item| {
                            (
                                item.id,
                                item.raw_text
                                    .clone()
                                    .unwrap_or_else(|| "(빈 값)".to_owned()),
                                item.gauge.clone(),
                                item.status,
                                item.manual_override,
                            )
                        })
                        .collect();

                let mut next_selected = selected_id;
                ScrollArea::vertical()
                    .id_salt("dimension_list")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for (id, raw, gauge, status, manual) in &list_rows {
                            let is_selected = selected_id == Some(*id);
                            let gauge_text = gauge.as_deref().unwrap_or("미할당");
                            let manual_tag = if *manual { " [수동]" } else { "" };
                            let label = format!(
                                "#{id}  {raw}  →  {gauge_text} ({}){manual_tag}",
                                status_korean(*status)
                            );
                            let text = RichText::new(label).color(status_color(*status));
                            if ui.selectable_label(is_selected, text).clicked() {
                                next_selected = Some(*id);
                            }
                        }
                        if list_rows.is_empty() {
                            ui.label("선택한 필터에 해당하는 항목이 없습니다.");
                        }
                    });

                if next_selected != selected_id {
                    session.selected_item_id = next_selected;
                    self.draft_key = None;
                }

                self.sync_drafts();
                let Some(session) = self.session.as_mut() else {
                    return;
                };

                ui.separator();
                ui.heading("선택 항목 검토/수정");

                let Some(item) = session.selected_item().cloned() else {
                    ui.label("도면 또는 목록에서 치수를 선택하세요.");
                    return;
                };
                let available_gauges = session.available_gauges.clone();
                let item_id = item.id;

                ui.label(format!("항목 #{item_id} ({}페이지)", item.page));
                ui.label(format!(
                    "원문: {}",
                    item.raw_text.as_deref().unwrap_or("(없음)")
                ));
                ui.label(format!("유형: {}", kind_korean(item.kind)));
                if let Some(nominal) = item.nominal {
                    ui.label(format!("공칭값: {nominal}"));
                }
                if let Some(tol) = item.tolerance {
                    ui.label(format!("공차: {}", format_tolerance(tol)));
                } else if let Some(hw) = item.applied_tolerance_plus_minus {
                    ui.label(format!("적용 공차: ±{hw} (일반공차)"));
                }
                ui.label(format!(
                    "신뢰도: 검출 {}, 인식 {}",
                    format_conf(item.detection_confidence),
                    format_conf(item.recognition_confidence)
                ));
                ui.label(format!(
                    "자동 추천(참고용): {}",
                    item.auto_gauge.as_deref().unwrap_or("없음")
                ));

                if !item.review_reasons.is_empty() {
                    let reasons: Vec<String> = item
                        .review_reasons
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    ui.label(
                        RichText::new(format!("검토 사유: {}", reasons.join(", ")))
                            .color(NEEDS_REVIEW_COLOR),
                    );
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("계측기:");
                    let current_display = item.gauge.as_deref().unwrap_or("(미할당)");
                    let mut chosen_from_combo: Option<Option<String>> = None;
                    ComboBox::from_id_salt("gauge_selector")
                        .selected_text(current_display)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(item.gauge.is_none(), "(미할당)")
                                .clicked()
                            {
                                chosen_from_combo = Some(None);
                            }
                            for g in &available_gauges {
                                let selected = item.gauge.as_deref() == Some(g.as_str());
                                if ui.selectable_label(selected, g).clicked() {
                                    chosen_from_combo = Some(Some(g.clone()));
                                }
                            }
                        });
                    if let Some(new_gauge) = chosen_from_combo {
                        session.set_item_gauge(page_idx, item_id, new_gauge.clone());
                        self.custom_gauge_draft = new_gauge.unwrap_or_default();
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("직접 입력:");
                    ui.text_edit_singleline(&mut self.custom_gauge_draft);
                    if ui.button("적용").clicked() {
                        let val = self.custom_gauge_draft.clone();
                        session.set_item_gauge(page_idx, item_id, Some(val));
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label("상태:");
                    if ui
                        .selectable_label(
                            item.status == InspectionStatus::Confirmed,
                            RichText::new("확정").color(CONFIRMED_COLOR),
                        )
                        .clicked()
                    {
                        session.set_item_status(page_idx, item_id, InspectionStatus::Confirmed);
                    }
                    if ui
                        .selectable_label(
                            item.status == InspectionStatus::NeedsReview,
                            RichText::new("검토필요").color(NEEDS_REVIEW_COLOR),
                        )
                        .clicked()
                    {
                        session.set_item_status(page_idx, item_id, InspectionStatus::NeedsReview);
                    }
                    if ui
                        .selectable_label(
                            item.status == InspectionStatus::Auto,
                            RichText::new("Auto").color(AUTO_COLOR),
                        )
                        .clicked()
                    {
                        session.set_item_status(page_idx, item_id, InspectionStatus::Auto);
                    }
                    if ui.button("자동값 복원").clicked() {
                        session.reset_item_to_auto(page_idx, item_id);
                        self.draft_key = None;
                    }
                });

                ui.label("검사자 메모:");
                let note_resp = ui.text_edit_singleline(&mut self.note_draft);
                if note_resp.changed() {
                    session.set_item_note(page_idx, item_id, Some(self.note_draft.clone()));
                }
            });
    }

    fn render_canvas(&mut self, ui: &mut Ui) {
        egui::CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(0.0))
            .show(ui, |ui| {
                let avail_rect = ui.available_rect_before_wrap();
                let (response, painter) =
                    ui.allocate_painter(avail_rect.size(), Sense::click_and_drag());
                painter.rect_filled(avail_rect, 0.0, Color32::from_rgb(235, 238, 242));

                let Some(session) = self.session.as_mut() else {
                    painter.text(
                        avail_rect.center(),
                        Align2::CENTER_CENTER,
                        "TIFF 도면 또는 results.json 파일을 여세요",
                        FontId::proportional(20.0),
                        Color32::from_rgb(90, 95, 105),
                    );
                    return;
                };

                let page_idx = session.current_page_idx;
                let Some(raw_page) = session.raw_pages.get(page_idx) else {
                    return;
                };
                let img_w = raw_page.raw_image.width().max(1) as f32;
                let img_h = raw_page.raw_image.height().max(1) as f32;

                if self
                    .texture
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
                    self.texture = Some((page_idx, handle));
                }

                if self.fit_next_frame && avail_rect.width() > 20.0 && avail_rect.height() > 20.0 {
                    let scale_x = (avail_rect.width() - 24.0) / img_w;
                    let scale_y = (avail_rect.height() - 24.0) / img_h;
                    self.zoom = scale_x.min(scale_y).clamp(0.1, 4.0);
                    self.pan = Vec2::ZERO;
                    self.fit_next_frame = false;
                }

                if response.dragged() {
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

                let draw_size = Vec2::new(img_w * self.zoom, img_h * self.zoom);
                let img_rect = Rect::from_center_size(avail_rect.center() + self.pan, draw_size);

                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let img_x = (pos.x - img_rect.min.x) / self.zoom;
                    let img_y = (pos.y - img_rect.min.y) / self.zoom;
                    if let Some(hit_id) = session.hit_test_item(page_idx, img_x, img_y) {
                        session.selected_item_id = Some(hit_id);
                        self.draft_key = None;
                    }
                }

                if let Some((_, texture)) = self.texture.as_ref() {
                    painter.image(
                        texture.id(),
                        img_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }

                if self.show_overlay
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
                        paint_item_overlay(&painter, item, selected, self.zoom, &to_screen);
                    }
                }
            });
    }
}

impl eframe::App for FastOcrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_pending_ocr();
        self.render_top_bar(ui);
        self.render_bottom_bar(ui);
        self.render_inspector_panel(ui);
        self.render_canvas(ui);
    }
}

fn paint_item_overlay(
    painter: &egui::Painter,
    item: &AnnotationItem,
    selected: bool,
    zoom: f32,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
) {
    let color = status_color(item.status);
    let points: Vec<Pos2> = item
        .polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| to_screen(pt.x, pt.y))
        .collect();
    if points.len() >= 2 {
        let stroke = Stroke::new(if selected { 3.0 } else { 1.8 }, color);
        painter.add(egui::Shape::closed_line(points, stroke));
    }

    let Some((min_x, min_y, max_x, max_y)) = finite_bbox(&item.polygon) else {
        return;
    };
    let screen_box = Rect::from_min_max(to_screen(min_x, min_y), to_screen(max_x, max_y));
    if selected {
        painter.rect_stroke(
            screen_box.expand(4.0),
            CornerRadius::same(2),
            Stroke::new(2.0, Color32::from_rgb(245, 190, 0)),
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
    let font_size = (15.0 * zoom.clamp(0.6, 1.35)).clamp(11.0, 20.0);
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

fn load_runtime_fonts(
    ctx: &egui::Context,
    custom_font: Option<&std::path::Path>,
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

fn status_color(status: InspectionStatus) -> Color32 {
    match status {
        InspectionStatus::Auto => AUTO_COLOR,
        InspectionStatus::NeedsReview => NEEDS_REVIEW_COLOR,
        InspectionStatus::Confirmed => CONFIRMED_COLOR,
    }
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
