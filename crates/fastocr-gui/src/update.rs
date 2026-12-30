//! 인앱 업데이트 확인(GitHub Releases) UI 컨트롤러.
//!
//! - 기본(에어갭) 빌드: `fastocr-update/online-update` feature가 컴파일되지 않으므로 네트워크 코드가
//!   전혀 포함되지 않는다. 우측 상단 버전 표시와 팝업만 "온라인 확인 비활성화" 상태로 동작한다.
//! - `--features online-update` 빌드: 앱 시작 시 백그라운드 스레드에서 GitHub Releases 최신 릴리스를
//!   1회 조회(논블로킹)하고, 새 버전이 있으면 우측 상단에 업데이트 배지를 표시한다. 팝업에서는
//!   릴리스 노트 확인·다시 확인·릴리스 페이지 열기·배포 ZIP 다운로드 및 SHA-256 검증/적용을 제공한다.
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
#[cfg(feature = "online-update")]
use std::{sync::mpsc, thread};

use eframe::egui::{
    self, Align, Align2, Button, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke,
    Ui, Vec2,
};
use fastocr_update::release::{ReleaseInfo, SemVer, UpdateStatus};

use crate::{logger, theme::Palette};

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
    check_rx: Option<Receiver<UpdateStatus>>,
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
        let mut controller = Self {
            version,
            status: UpdateStatus::Idle,
            check_rx: None,
            show_modal: false,
            install_dir,
            job: JobState::Idle,
        };
        controller.start_check();
        controller
    }

    pub fn is_modal_open(&self) -> bool {
        self.show_modal
    }

    pub fn open_modal(&mut self) {
        self.show_modal = true;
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
            self.status = UpdateStatus::Checking;
            match spawn_release_check(self.version) {
                Ok(rx) => self.check_rx = Some(rx),
                Err(err) => {
                    logger::log_info(&format!("업데이트 확인 스레드 시작 실패(무시): {err}"));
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
                Ok(status) => {
                    if matches!(status, UpdateStatus::Unavailable) {
                        logger::log_info("업데이트 확인 실패 — 앱 실행에는 영향 없음");
                    }
                    self.status = status;
                    self.check_rx = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                }
                Err(TryRecvError::Disconnected) => {
                    self.status = UpdateStatus::Unavailable;
                    self.check_rx = None;
                }
            }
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
        if ui
            .small_button(format!("v{}", self.version))
            .on_hover_text("현재 버전 · 클릭하여 업데이트 확인")
            .clicked()
        {
            self.show_modal = true;
        }
        if let Some(release) = self.status.available_release() {
            let badge = Button::new(
                RichText::new(format!("● 업데이트 v{}", release.version))
                    .strong()
                    .size(11.5)
                    .color(pal.accent_text),
            )
            .fill(pal.accent);
            let hover = format!(
                "새 버전 v{}을(를) 사용할 수 있습니다 — 클릭하여 변경 사항 확인",
                release.version
            );
            if ui.add(badge).on_hover_text(hover).clicked() {
                self.show_modal = true;
            }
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
                                .size(13.0),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "오프라인 상태·타임아웃·GitHub API 제한·응답 오류 등으로 확인하지 못했습니다. 앱 사용에는 영향이 없습니다.",
                            )
                            .size(12.0)
                            .color(pal.muted),
                        );
                    }
                    UpdateStatus::UpToDate { current, latest } => {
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
                    UpdateStatus::Available(release) => {
                        Frame::NONE
                            .fill(pal.accent_bg)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("v{}", self.version))
                                            .size(13.0)
                                            .color(pal.muted),
                                    );
                                    ui.label(RichText::new("→").strong().color(pal.muted));
                                    ui.label(
                                        RichText::new(format!("v{}", release.version))
                                            .strong()
                                            .size(17.0)
                                            .color(pal.accent),
                                    );
                                    ui.label(
                                        RichText::new("새 버전")
                                            .strong()
                                            .size(11.5)
                                            .color(pal.accent),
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
                            let can_start = self.install_dir.is_some()
                                && matches!(self.job, JobState::Idle);
                            let btn = Button::new(
                                RichText::new("다운로드 및 업데이트")
                                    .strong()
                                    .color(if can_start {
                                        pal.accent_text
                                    } else {
                                        pal.muted
                                    }),
                            )
                            .fill(if can_start { pal.accent } else { pal.panel_bg });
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
                .map(|report| UpdateApplySummary {
                    version: report.version,
                    updated_files: report.applied.updated_files.len(),
                    preserved_configs: report.applied.preserved_configs,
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
fn spawn_release_check(version: &'static str) -> std::io::Result<Receiver<UpdateStatus>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("fastocr-update-check".to_owned())
        .spawn(move || {
            let status = match fastocr_update::online::fetch_latest_release() {
                Ok(release) => fastocr_update::release::evaluate_latest_release(version, release),
                Err(err) => {
                    logger::log_info(&format!("업데이트 확인 실패(무시): {err}"));
                    UpdateStatus::Unavailable
                }
            };
            let _ = tx.send(status);
        })?;
    Ok(rx)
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
