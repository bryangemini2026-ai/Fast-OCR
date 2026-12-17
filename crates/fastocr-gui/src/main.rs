//! Fast-OCR desktop confirmation and manual override GUI entry point.
use std::process::ExitCode;

use anyhow::Result;
use eframe::egui::ViewportBuilder;
use fastocr_gui::{
    app::FastOcrApp,
    args::{parse_gui_args, usage_text},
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
    let args = parse_gui_args(std::env::args_os())?;
    if args.show_help {
        println!("{}", usage_text());
        return Ok(());
    }

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([960.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Fast-OCR 도면 계측기 검토",
        native_options,
        Box::new(move |cc| Ok(Box::new(FastOcrApp::new(cc, args)))),
    )
    .map_err(|err| anyhow::anyhow!("GUI 실행 실패: {err}"))?;

    Ok(())
}
