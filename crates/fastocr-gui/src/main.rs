//! MetroMark AI desktop confirmation and manual override GUI entry point.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::Path, process::ExitCode, sync::Arc};

use anyhow::Result;
use eframe::egui::ViewportBuilder;
use fastocr_gui::{
    app::FastOcrApp,
    args::{parse_gui_args_with_exe_dir, usage_text},
    icon::build_app_icon,
    logger,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            logger::log_error(&format!("앱 종료 오류: {err:#}"));
            eprintln!("오류: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let cwd = std::env::current_dir().ok();
    let default_log_dir = logger::resolve_default_log_dir(exe_dir.as_deref(), cwd.as_deref());
    let mut active_log_dir = logger::init(default_log_dir);
    logger::install_panic_hook();

    let args = parse_gui_args_with_exe_dir(std::env::args_os(), exe_dir.as_deref())?;
    if args.show_help {
        println!("{}", usage_text());
        return Ok(());
    }
    if let Some(custom_log_dir) = &args.log_dir {
        active_log_dir = logger::init(custom_log_dir.clone());
    }

    if std::env::var_os("ORT_DISABLE_TELEMETRY").is_none() {
        // SAFETY: Called once during single-threaded startup before spawning workers or ORT sessions.
        unsafe {
            std::env::set_var("ORT_DISABLE_TELEMETRY", "1");
        }
    }

    logger::log_info(&format!(
        "MetroMark AI v{} session start | exe={} | rules={} | assets={} | logs={} | open={}",
        env!("CARGO_PKG_VERSION"),
        exe_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "unknown".to_owned()),
        args.rules_path.display(),
        args.assets_dir.display(),
        active_log_dir.display(),
        args.open_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_owned()),
    ));

    let title = format!(
        "MetroMark AI v{} — 도면 치수 계측기 검토",
        env!("CARGO_PKG_VERSION")
    );
    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title(title.clone())
            .with_inner_size([1440.0, 900.0])
            .with_maximized(true)
            .with_min_inner_size([1024.0, 660.0])
            .with_icon(Arc::new(build_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        &title,
        native_options,
        Box::new(move |cc| Ok(Box::new(FastOcrApp::new(cc, args)))),
    )
    .map_err(|err| anyhow::anyhow!("GUI 실행 실패: {err}"))?;

    logger::log_info("MetroMark AI session exit");
    Ok(())
}
