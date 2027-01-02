//! Fast-OCR production CLI entry point.
use std::process::ExitCode;

use anyhow::{Context, Result};
use fastocr_cli::{
    Command, advisory_notice, format_summary_line, parse_args, run_pipeline_with_password,
    run_update, usage_text,
};
use fastocr_ocr::OarEngine;
use fastocr_render::FontFace;
use fastocr_rules::RuleEngine;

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
    let args = match parse_args(std::env::args_os())? {
        Command::Help => {
            println!("{}", usage_text());
            return Ok(());
        }
        Command::Update(update_args) => {
            println!("{}", run_update(&update_args)?);
            return Ok(());
        }
        #[cfg(feature = "online-update")]
        Command::OnlineUpdate(url) => {
            let req = fastocr_update::online::validate_https_url(&url)?;
            fastocr_update::online::check_online_update(&req)?;
            return Ok(());
        }
        Command::Run(args) => args,
    };

    let rules = RuleEngine::from_approved_file(&args.rules_path).with_context(|| {
        format!(
            "규칙 파일을 읽을 수 없습니다: {}",
            args.rules_path.display()
        )
    })?;
    let font = match &args.font_path {
        Some(path) => FontFace::from_file(path)
            .with_context(|| format!("폰트 파일을 읽을 수 없습니다: {}", path.display()))?,
        None => FontFace::load_system_malgun()
            .context("시스템 맑은 고딕(malgun.ttf)을 로드할 수 없습니다")?,
    };
    let engine = OarEngine::load(&args.assets_dir).with_context(|| {
        format!(
            "오프라인 OCR 자산을 로드할 수 없습니다: {}",
            args.assets_dir.display()
        )
    })?;

    let rules_label = args.rules_path.to_string_lossy().into_owned();
    let summaries = run_pipeline_with_password(
        &engine,
        &rules,
        &font,
        &args.inputs,
        &rules_label,
        &args.output_dir,
        args.force,
        args.pdf_password.as_deref(),
    )?;

    eprintln!(
        "fastocr_backend detection={} orientation={} primary={}",
        engine.detection_backend(),
        engine.orientation_backend(),
        engine.reading_backend()
    );
    for summary in &summaries {
        println!("{}", format_summary_line(summary));
    }
    println!("{}", advisory_notice());

    Ok(())
}
