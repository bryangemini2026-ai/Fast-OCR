//! 인앱 업데이트 확인(GitHub Releases) UI 컨트롤러.
//!
//! - 기본(에어갭) 빌드: `fastocr-update/online-update` feature가 컴파일되지 않으므로 네트워크 코드가
//!   전혀 포함되지 않는다. 우측 상단 버전 표시와 팝업만 "온라인 확인 비활성화" 상태로 동작한다.
//! - `--features online-update` 빌드: 앱 시작 시 백그라운드 스레드에서 GitHub Releases 최신 릴리스를
//!   1회 조회(논블로킹)하고, 새 버전이 있으면 우측 상단에 업데이트 배지를 표시한다. 팝업에서는
//!   릴리스 노트 확인·다시 확인·릴리스 페이지 열기·배포 ZIP 다운로드 및 SHA-256 검증/적용을 제공한다.
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
#[cfg(feature = "online-update")]
use std::{sync::mpsc, thread, time::Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, Frame, Layout, Margin, RichText,
    ScrollArea, Stroke, Ui, Vec2,
};
use fastocr_update::release::{ReleaseInfo, SemVer, UpdateStatus};

use crate::{logger, theme::Palette};

/// 업데이트 가능 시 메뉴바·도움말·도구모음 배지에 사용하는 강조 주황색.
pub const UPDATE_ALERT_BG: Color32 = Color32::from_rgb(234, 88, 12);
pub const UPDATE_ALERT_BORDER: Color32 = Color32::from_rgb(194, 65, 12);
pub const UPDATE_ALERT_FG: Color32 = Color32::WHITE;

#[cfg(feature = "online-update")]
const AUTO_RECHECK_INTERVAL: Duration = Duration::from_secs(600);
#[cfg(feature = "online-update")]
const MODAL_RECHECK_MIN_INTERVAL: Duration = Duration::from_secs(10);

/// 백그라운드 업데이트 적용 작업이 UI로 보내는 이벤트.
#[cfg_attr(not(feature = "online-update"), allow(dead_code))]
pub enum UpdateJobEvent {
    Stage(String),
    Finished(Result<UpdateApplySummary, String>),
}

/// 자동 적용 성공 시 UI에 표시할 요약.
#[cfg_attr(not(feature = "online-update"), allow(dead_code))]
pub struct UpdateApplySummary {
    pub version: SemVer,
    pub updated_files: usize,
    pub preserved_configs: Vec<String>,
}

#[cfg_attr(not(feature = "online-update"), allow(dead_code))]
enum JobState {
    Idle,
    Running {
        stage: String,
        rx: Receiver<UpdateJobEvent>,
    },
    Finished {
        ok: bool,
        message: String,
        detail: Vec<String>,
    },
}

/// 우측 상단 버전/배지와 업데이트 팝업의 상태를 관리한다.
pub struct UpdateController {
    version: &'static str,
    status: UpdateStatus,
    check_rx: Option<Receiver<(UpdateStatus, Option<String>)>>,
    #[cfg_attr(not(feature = "online-update"), allow(dead_code))]
    last_check_error: Option<String>,
    #[cfg(feature = "online-update")]
    last_checked_at: Option<Instant>,
    show_modal: bool,
    #[cfg_attr(not(feature = "online-update"), allow(dead_code))]
    install_dir: Option<PathBuf>,
    job: JobState,
}

impl UpdateController {
    pub fn new(version: &'static str) -> Self {
        let install_dir = detect_install_dir();
        if let Some(dir) = install_dir.as_deref() {
            fastocr_update::cleanup_stale_backups(dir);
        }
        #[cfg(feature = "online-update")]
        cleanup_stale_staging_dirs(&update_staging_root());
        let mut controller = Self {
            version,
            status: UpdateStatus::Idle,
            check_rx: None,
            last_check_error: None,
            #[cfg(feature = "online-update")]
            last_checked_at: None,
            show_modal: false,
            install_dir,
            job: JobState::Idle,
        };
        controller.start_check();
        controller
    }

    #[cfg_attr(not(feature = "online-update"), allow(dead_code))]
    fn can_auto_check(&self) -> bool {
        self.check_rx.is_none()
            && !matches!(
                self.job,
                JobState::Running { .. } | JobState::Finished { ok: true, .. }
            )
    }

    #[cfg_attr(not(feature = "online-update"), allow(dead_code))]
    fn can_start_update(&self) -> bool {
        self.install_dir.is_some()
            && !matches!(
                self.job,
                JobState::Running { .. } | JobState::Finished { ok: true, .. }
            )
    }

    pub fn is_modal_open(&self) -> bool {
        self.show_modal
    }

    pub fn open_modal(&mut self) {
        self.show_modal = true;
        #[cfg(feature = "online-update")]
        if self.can_auto_check() {
            let stale_or_failed =
                matches!(self.status, UpdateStatus::Unavailable | UpdateStatus::Idle)
                    || self
                        .last_checked_at
                        .is_none_or(|t| t.elapsed() >= MODAL_RECHECK_MIN_INTERVAL);
            if stale_or_failed {
                self.start_check();
            }
        }
    }

    pub fn close_modal(&mut self) {
        self.show_modal = false;
    }

    pub fn available_release(&self) -> Option<&ReleaseInfo> {
        self.status.available_release()
    }

    fn start_check(&mut self) {
        #[cfg(feature = "online-update")]
        {
            if matches!(self.job, JobState::Finished { ok: false, .. }) {
                self.job = JobState::Idle;
            }
            self.last_check_error = None;
            self.status = UpdateStatus::Checking;
            match spawn_release_check(self.version) {
                Ok(rx) => self.check_rx = Some(rx),
                Err(err) => {
                    logger::log_info(&format!("업데이트 확인 스레드 시작 실패(무시): {err}"));
                    self.last_check_error = Some(err.to_string());
                    self.last_checked_at = Some(Instant::now());
                    self.status = UpdateStatus::Unavailable;
                }
            }
        }
        #[cfg(not(feature = "online-update"))]
        {
            self.status = UpdateStatus::Disabled;
        }
    }

    /// 백그라운드 확인/적용 스레드의 결과를 UI에 반영하고, 진행 중이면 다음 프레임을 예약한다.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.check_rx.as_ref() {
            match rx.try_recv() {
                Ok((status, err)) => {
                    if matches!(status, UpdateStatus::Unavailable) {
                        logger::log_info("업데이트 확인 실패 — 앱 실행에는 영향 없음");
                    }
                    self.last_check_error = err;
                    #[cfg(feature = "online-update")]
                    {
                        self.last_checked_at = Some(Instant::now());
                    }
                    self.status = status;
                    self.check_rx = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                }
                Err(TryRecvError::Disconnected) => {
                    self.last_check_error =
                        Some("업데이트 확인 스레드가 예기치 않게 종료되었습니다.".to_owned());
                    #[cfg(feature = "online-update")]
                    {
                        self.last_checked_at = Some(Instant::now());
                    }
                    self.status = UpdateStatus::Unavailable;
                    self.check_rx = None;
                }
            }
        }
        #[cfg(feature = "online-update")]
        if self.can_auto_check()
            && self
                .last_checked_at
                .is_some_and(|t| t.elapsed() >= AUTO_RECHECK_INTERVAL)
        {
            self.start_check();
        }

        let mut finished: Option<Result<UpdateApplySummary, String>> = None;
        let mut latest_stage: Option<String> = None;
        let mut disconnected = false;
        if let JobState::Running { rx, .. } = &self.job {
            loop {
                match rx.try_recv() {
                    Ok(UpdateJobEvent::Stage(stage)) => latest_stage = Some(stage),
                    Ok(UpdateJobEvent::Finished(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if let Some(stage) = latest_stage
            && let JobState::Running { stage: current, .. } = &mut self.job
        {
            *current = stage;
        }
        if disconnected && finished.is_none() {
            finished = Some(Err(
                "업데이트 작업 스레드가 예기치 않게 종료되었습니다.".to_owned()
            ));
        }
        if let Some(result) = finished {
            self.job = match result {
                Ok(summary) => {
                    logger::log_info(&format!(
                        "업데이트 적용 완료: v{} ({}개 파일 갱신)",
                        summary.version, summary.updated_files
                    ));
                    let mut detail = vec![format!("갱신 파일 {}개", summary.updated_files)];
                    for config in &summary.preserved_configs {
                        detail.push(format!(
                            "기존 설정 보존: {config} (새 템플릿은 {config}.new)"
                        ));
                    }
                    JobState::Finished {
                        ok: true,
                        message: format!(
                            "v{} 업데이트를 적용했습니다. 앱을 완전히 종료한 뒤 다시 실행하면 새 버전이 적용됩니다.",
                            summary.version
                        ),
                        detail,
                    }
                }
                Err(err) => {
                    logger::log_error(&format!("업데이트 적용 실패: {err}"));
                    JobState::Finished {
                        ok: false,
                        message: "업데이트를 적용하지 못했습니다.".to_owned(),
                        detail: vec![err],
                    }
                }
            };
        }
        if matches!(self.job, JobState::Running { .. }) {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    /// 상단 메뉴 바 우측 정렬 영역에 현재 버전과 업데이트 배지를 표시한다.
    pub fn render_menu_bar_controls(&mut self, ui: &mut Ui, pal: Palette) {
        let mut should_open = false;
        match &self.status {
            UpdateStatus::Available(release) => {
                let ver_btn = Button::new(
                    RichText::new(format!("v{}", self.version))
                        .strong()
                        .color(pal.review),
                )
                .fill(pal.review_bg)
                .stroke(Stroke::new(1.0, UPDATE_ALERT_BG));
                if ui
                    .add(ver_btn)
                    .on_hover_text(format!(
                        "새 버전 v{} 업데이트 가능 — 클릭하여 확인",
                        release.version
                    ))
                    .clicked()
                {
                    should_open = true;
                }

                let badge = Button::new(
                    RichText::new(format!("● 업데이트 v{}", release.version))
                        .strong()
                        .size(11.5)
                        .color(UPDATE_ALERT_FG),
                )
                .fill(UPDATE_ALERT_BG)
                .stroke(Stroke::new(1.2, UPDATE_ALERT_BORDER));
                let hover = format!(
                    "새 버전 v{}을(를) 사용할 수 있습니다 — 클릭하여 변경 사항 확인 및 업데이트",
                    release.version
                );
                if ui.add(badge).on_hover_text(hover).clicked() {
                    should_open = true;
                }
            }
            UpdateStatus::UpToDate { current, latest } => {
                let label = RichText::new(format!("v{}", self.version))
                    .strong()
                    .color(pal.confirmed);
                let hover = if is_local_ahead(*current, *latest) {
                    format!("로컬 v{current} (GitHub 공개 최신 v{latest}) · 클릭하여 다시 확인")
                } else {
                    format!("최신 버전 (GitHub v{latest}) · 클릭하여 다시 확인")
                };
                if ui.small_button(label).on_hover_text(hover).clicked() {
                    should_open = true;
                }
            }
            UpdateStatus::Idle | UpdateStatus::Checking => {
                if ui
                    .small_button(format!("v{} 확인중", self.version))
                    .on_hover_text("GitHub Releases 최신 버전을 확인하는 중입니다")
                    .clicked()
                {
                    should_open = true;
                }
            }
            UpdateStatus::Unavailable => {
                let label = RichText::new(format!("v{} !", self.version))
                    .strong()
                    .color(pal.review);
                let tip = match self.last_check_error.as_deref() {
                    Some(err) => format!("업데이트 확인 실패: {err} · 클릭하여 다시 시도"),
                    None => "업데이트 확인 실패 · 클릭하여 다시 시도".to_owned(),
                };
                if ui.small_button(label).on_hover_text(tip).clicked() {
                    should_open = true;
                }
            }
            UpdateStatus::Disabled => {
                if ui
                    .small_button(format!("v{}", self.version))
                    .on_hover_text("현재 버전 · 오프라인 전용 빌드")
                    .clicked()
                {
                    should_open = true;
                }
            }
        }
        if should_open {
            self.open_modal();
        }
    }

    /// 상단 도구 모음 우측에 새 업데이트 알림 버튼을 눈에 띄는 주황색으로 표시한다.
    pub fn render_toolbar_badge(&mut self, ui: &mut Ui) {
        let Some(release) = self.status.available_release() else {
            return;
        };
        let badge = Button::new(
            RichText::new(format!("● 업데이트 v{}", release.version))
                .strong()
                .size(11.5)
                .color(UPDATE_ALERT_FG),
        )
        .fill(UPDATE_ALERT_BG)
        .stroke(Stroke::new(1.2, UPDATE_ALERT_BORDER));
        let hover = format!(
            "새 버전 v{} 업데이트 가능 — 클릭하여 다운로드 및 적용",
            release.version
        );
        if ui.add(badge).on_hover_text(hover).clicked() {
            self.open_modal();
        }
    }

    /// 업데이트 팝업(모달)을 그린다. Esc/닫기 버튼/X로 닫힌다.
    pub fn render_modal(&mut self, ctx: &egui::Context, pal: Palette) {
        if !self.show_modal {
            return;
        }
        let mut open = self.show_modal;
        #[cfg(feature = "online-update")]
        let mut start_recheck = false;
        #[cfg(feature = "online-update")]
        let mut start_download: Option<ReleaseInfo> = None;
        #[cfg(feature = "online-update")]
        let mut open_url: Option<String> = None;

        egui::Window::new("업데이트 확인")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("MetroMark AI v{}", self.version))
                            .strong()
                            .size(15.0),
                    );
                });
                ui.add_space(2.0);
                ui.separator();

                match &self.status {
                    UpdateStatus::Disabled => {
                        ui.label(
                            RichText::new("이 빌드는 오프라인(방산 에어갭) 기본 빌드입니다.")
                                .strong()
                                .size(13.0),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "온라인 업데이트 확인 코드가 컴파일되지 않아 GitHub Releases 조회와 외부 네트워크 호출이 전혀 실행되지 않습니다.",
                            )
                            .size(12.0)
                            .color(pal.muted),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "온라인 확인이 필요하면 cargo feature `online-update`를 켜서 빌드하세요. (현재 v{})",
                                self.version
                            ))
                            .size(11.5)
                            .color(pal.muted),
                        );
                    }
                    UpdateStatus::Idle | UpdateStatus::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("GitHub Releases 최신 버전 확인 중...").strong());
                        });
                    }
                    UpdateStatus::Unavailable => {
                        ui.label(
                            RichText::new("업데이트 정보를 확인할 수 없습니다.")
                                .strong()
                                .size(13.0)
                                .color(pal.review),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "오프라인 상태·타임아웃·GitHub API 제한·응답 오류 등으로 확인하지 못했습니다. 앱 사용에는 영향이 없습니다.",
                            )
                            .size(12.0)
                            .color(pal.muted),
                        );
                        if let Some(detail) = self.last_check_error.as_deref() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!("상세 원인: {detail}"))
                                    .size(11.0)
                                    .color(pal.danger),
                            );
                        }
                    }
                    UpdateStatus::UpToDate { current, latest } => {
                        if is_local_ahead(*current, *latest) {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("v{current}"))
                                        .strong()
                                        .size(15.0)
                                        .color(pal.confirmed),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "(GitHub 공개 최신 v{latest}보다 앞선 빌드)"
                                    ))
                                    .strong()
                                    .size(13.0),
                                );
                            });
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(
                                    "방금 배포한 태그가 있다면 GitHub Actions 릴리스 빌드 완료 후 '다시 확인'으로 반영됩니다.",
                                )
                                .size(11.5)
                                .color(pal.muted),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("v{current}"))
                                        .strong()
                                        .size(15.0)
                                        .color(pal.confirmed),
                                );
                                ui.label(
                                    RichText::new("최신 버전을 사용 중입니다.")
                                        .strong()
                                        .size(13.0),
                                );
                            });
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(format!(
                                    "GitHub 최신 릴리스: v{latest} · 확인 시각 기준",
                                ))
                                .size(11.5)
                                .color(pal.muted),
                            );
                        }
                    }
                    UpdateStatus::Available(release) => {
                        Frame::NONE
                            .fill(pal.review_bg)
                            .stroke(Stroke::new(1.5, UPDATE_ALERT_BG))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("v{}", self.version))
                                            .size(13.0)
                                            .color(pal.muted),
                                    );
                                    ui.label(RichText::new("→").strong().color(UPDATE_ALERT_BG));
                                    ui.label(
                                        RichText::new(format!("v{}", release.version))
                                            .strong()
                                            .size(17.0)
                                            .color(UPDATE_ALERT_BG),
                                    );
                                    ui.label(
                                        RichText::new("새 버전 업데이트 가능")
                                            .strong()
                                            .size(11.5)
                                            .color(UPDATE_ALERT_BG),
                                    );
                                });
                            });
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(release.display_title())
                                .strong()
                                .size(14.0),
                        );
                        let mut meta = Vec::new();
                        if let Some(date) = release.published_date() {
                            meta.push(format!("배포일 {date}"));
                        }
                        meta.push(format!("태그 {}", release.tag));
                        if release.prerelease {
                            meta.push("사전 릴리스".to_owned());
                        }
                        ui.label(RichText::new(meta.join(" · ")).size(11.5).color(pal.muted));
                        ui.add_space(6.0);
                        ui.label(RichText::new("무엇이 바뀌었나요?").strong().size(12.5));
                        let notes = release.release_notes();
                        Frame::NONE
                            .fill(pal.panel_bg)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt("update_release_notes")
                                    .max_height(220.0)
                                    .show(ui, |ui| {
                                        if notes.is_empty {
                                            ui.label(
                                                RichText::new(
                                                    "이 릴리스에는 별도의 변경 사항 설명이 없습니다.",
                                                )
                                                .size(12.0)
                                                .color(pal.muted),
                                            );
                                        } else {
                                            for line in &notes.lines {
                                                if line.is_empty() {
                                                    ui.add_space(4.0);
                                                } else {
                                                    ui.label(RichText::new(line).size(12.5));
                                                }
                                            }
                                        }
                                    });
                            });
                        if let Some(url) = notes.changelog_url.as_deref() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!("전체 변경 내역: {url}"))
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                        }
                        ui.add_space(8.0);
                        #[cfg(feature = "online-update")]
                        {
                            let can_start = self.can_start_update();
                            let btn = Button::new(
                                RichText::new("다운로드 및 업데이트")
                                    .strong()
                                    .color(if can_start {
                                        UPDATE_ALERT_FG
                                    } else {
                                        pal.muted
                                    }),
                            )
                            .fill(if can_start {
                                UPDATE_ALERT_BG
                            } else {
                                pal.panel_bg
                            });
                            if ui
                                .add_enabled(can_start, btn)
                                .on_hover_text(
                                    "배포 ZIP을 내려받아 SHA-256 검증 후 이 설치 폴더에 적용합니다 (기존 config/gauge_rules.yaml 보존)",
                                )
                                .clicked()
                            {
                                start_download = Some(release.as_ref().clone());
                            }
                            if self.install_dir.is_none() {
                                ui.label(
                                    RichText::new(
                                        "배포 번들 폴더에서 실행 중일 때만 자동 적용을 사용할 수 있습니다. 그 밖의 위치라면 '릴리스 페이지 열기'로 압축 파일을 직접 받으세요.",
                                    )
                                    .size(11.0)
                                    .color(pal.muted),
                                );
                            }
                        }
                    }
                }

                match &self.job {
                    JobState::Idle => {}
                    JobState::Running { stage, .. } => {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(stage).strong().size(12.5));
                        });
                    }
                    JobState::Finished {
                        ok,
                        message,
                        detail,
                    } => {
                        ui.add_space(6.0);
                        ui.separator();
                        let color = if *ok { pal.confirmed } else { pal.danger };
                        ui.label(RichText::new(message).strong().size(13.0).color(color));
                        for line in detail {
                            ui.label(RichText::new(line).size(11.5).color(pal.muted));
                        }
                        if *ok {
                            ui.label(
                                RichText::new("기존 config/gauge_rules.yaml 등 설정 파일은 기본적으로 보존됩니다.")
                                    .size(11.0)
                                    .color(pal.muted),
                            );
                        }
                    }
                }

                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    #[cfg(feature = "online-update")]
                    {
                        if ui.button("다시 확인").clicked() {
                            start_recheck = true;
                        }
                        if let Some(release) = self.status.available_release()
                            && ui.button("릴리스 페이지 열기").clicked()
                        {
                            open_url = Some(release.html_url.clone());
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("닫기").clicked() {
                            self.show_modal = false;
                        }
                    });
                });
            });
        if !self.show_modal {
            open = false;
        }
        self.show_modal = open;

        #[cfg(feature = "online-update")]
        {
            if start_recheck {
                self.start_check();
            }
            if let Some(release) = start_download {
                self.start_download(release);
            }
            if let Some(url) = open_url
                && let Err(err) = fastocr_update::online::open_url_in_browser(&url)
            {
                logger::log_error(&format!("릴리스 페이지 열기 실패: {err}"));
                self.job = JobState::Finished {
                    ok: false,
                    message: "기본 브라우저를 열지 못했습니다.".to_owned(),
                    detail: vec![err.to_string()],
                };
            }
        }
    }

    #[cfg(feature = "online-update")]
    fn start_download(&mut self, release: ReleaseInfo) {
        let Some(install_dir) = self.install_dir.clone() else {
            self.job = JobState::Finished {
                ok: false,
                message: "배포 번들 설치 폴더를 찾을 수 없어 자동 적용을 시작하지 못했습니다."
                    .to_owned(),
                detail: Vec::new(),
            };
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.job = JobState::Running {
            stage: "업데이트 준비 중...".to_owned(),
            rx,
        };
        let staging_root = update_staging_root();
        let spawn = thread::Builder::new()
            .name("fastocr-update-apply".to_owned())
            .spawn(move || {
                let mut progress = |stage: &str| {
                    let _ = tx.send(UpdateJobEvent::Stage(stage.to_owned()));
                };
                let result = fastocr_update::online::download_and_apply_release(
                    &release,
                    &staging_root,
                    &install_dir,
                    &mut progress,
                )
                .map(|report| {
                    let _ = std::fs::remove_dir_all(&report.staging_dir);
                    UpdateApplySummary {
                        version: report.version,
                        updated_files: report.applied.updated_files.len(),
                        preserved_configs: report.applied.preserved_configs,
                    }
                })
                .map_err(|err| err.to_string());
                let _ = tx.send(UpdateJobEvent::Finished(result));
            });
        if let Err(err) = spawn {
            self.job = JobState::Finished {
                ok: false,
                message: "업데이트 작업 스레드를 시작하지 못했습니다.".to_owned(),
                detail: vec![err.to_string()],
            };
        }
    }
}

#[cfg(feature = "online-update")]
fn spawn_release_check(
    version: &'static str,
) -> std::io::Result<Receiver<(UpdateStatus, Option<String>)>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("fastocr-update-check".to_owned())
        .spawn(move || {
            let outcome = match fastocr_update::online::fetch_latest_release() {
                Ok(release) => (
                    fastocr_update::release::evaluate_latest_release(version, release),
                    None,
                ),
                Err(err) => {
                    let msg = err.to_string();
                    logger::log_info(&format!("업데이트 확인 실패(무시): {msg}"));
                    (UpdateStatus::Unavailable, Some(msg))
                }
            };
            let _ = tx.send(outcome);
        })?;
    Ok(rx)
}

fn is_local_ahead(current: SemVer, latest: SemVer) -> bool {
    current > latest
}

/// 실행 파일이 배포 번들 폴더(fastocr.exe + SHA256SUMS.txt) 안에 있을 때만 자동 적용을 허용한다.
fn detect_install_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    let has_cli_exe = dir.join("fastocr.exe").is_file();
    let has_manifest = dir.join(fastocr_update::MANIFEST_FILE).is_file();
    if has_cli_exe && has_manifest {
        Some(dir)
    } else {
        None
    }
}

/// 다운로드/압축 해제 임시 폴더. Windows는 `%LOCALAPPDATA%\MetroMark-AI\updates`.
#[cfg_attr(not(feature = "online-update"), allow(dead_code))]
fn update_staging_root() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("MetroMark-AI").join("updates");
    }
    std::env::temp_dir().join("metromark-ai-updates")
}

/// 이전 버전 업데이트 시 남은 임시 스테이징 폴더(`v*`)를 정리한다.
#[cfg_attr(not(feature = "online-update"), allow(dead_code))]
fn cleanup_stale_staging_dirs(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with('v') {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_start_update_and_can_auto_check_allow_retry_after_failure_but_block_after_success() {
        let mut controller = UpdateController {
            version: "0.2.36",
            status: UpdateStatus::Idle,
            check_rx: None,
            last_check_error: None,
            #[cfg(feature = "online-update")]
            last_checked_at: None,
            show_modal: false,
            install_dir: Some(PathBuf::from("C:/bundle")),
            job: JobState::Idle,
        };
        assert!(controller.can_auto_check());
        assert!(controller.can_start_update());

        let (_tx, rx) = std::sync::mpsc::channel();
        controller.job = JobState::Running {
            stage: "downloading".to_owned(),
            rx,
        };
        assert!(!controller.can_auto_check());
        assert!(!controller.can_start_update());

        controller.job = JobState::Finished {
            ok: false,
            message: "network error".to_owned(),
            detail: vec![],
        };
        assert!(controller.can_auto_check());
        assert!(controller.can_start_update());

        controller.job = JobState::Finished {
            ok: true,
            message: "done".to_owned(),
            detail: vec![],
        };
        assert!(!controller.can_auto_check());
        assert!(!controller.can_start_update());
    }

    #[test]
    fn cleanup_stale_staging_dirs_removes_version_dirs_and_keeps_others() {
        let root = std::env::temp_dir().join(format!("fastocr-stage-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let stale = root.join("v0.2.35");
        let keep_dir = root.join("other");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::create_dir_all(&keep_dir).unwrap();
        std::fs::write(stale.join("temp.zip"), b"123").unwrap();
        std::fs::write(root.join("v-note.txt"), b"keep").unwrap();

        cleanup_stale_staging_dirs(&root);
        assert!(!stale.exists());
        assert!(keep_dir.is_dir());
        assert!(root.join("v-note.txt").is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn is_local_ahead_distinguishes_newer_local_build_from_exact_match() {
        assert!(is_local_ahead(SemVer::new(0, 2, 35), SemVer::new(0, 2, 32)));
        assert!(!is_local_ahead(
            SemVer::new(0, 2, 35),
            SemVer::new(0, 2, 35)
        ));
        assert!(!is_local_ahead(
            SemVer::new(0, 2, 32),
            SemVer::new(0, 2, 35)
        ));
    }

    #[test]
    fn update_alert_palette_uses_high_contrast_colors() {
        assert_ne!(UPDATE_ALERT_BG, UPDATE_ALERT_FG);
        assert_ne!(UPDATE_ALERT_BORDER, UPDATE_ALERT_FG);
    }
}
