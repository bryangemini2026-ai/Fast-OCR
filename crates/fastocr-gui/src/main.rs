//! Fast-OCR desktop confirmation and manual override GUI entry point.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::Path, process::ExitCode, sync::Arc};

use anyhow::Result;
use eframe::egui::ViewportBuilder;
use fastocr_gui::{
    app::FastOcrApp,
    args::{parse_gui_args_with_exe_dir, usage_text},
    icon::build_app_icon,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("오류: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let args = parse_gui_args_with_exe_dir(std::env::args_os(), exe_dir.as_deref())?;
    if args.show_help {
        println!("{}", usage_text());
        return Ok(());
    }

    if std::env::var_os("ORT_DISABLE_TELEMETRY").is_none() {
        // SAFETY: Called once during single-threaded startup before spawning workers or ORT sessions.
        unsafe {
            std::env::set_var("ORT_DISABLE_TELEMETRY", "1");
        }
    }

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Fast-OCR — 도면 치수 계측기 검토")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1024.0, 660.0])
            .with_icon(Arc::new(build_app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Fast-OCR — 도면 치수 계측기 검토",
        native_options,
        Box::new(move |cc| Ok(Box::new(FastOcrApp::new(cc, args)))),
    )
    .map_err(|err| anyhow::anyhow!("GUI 실행 실패: {err}"))?;

    Ok(())
}
