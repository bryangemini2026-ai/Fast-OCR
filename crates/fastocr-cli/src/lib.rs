//! CLI argument parsing and end-to-end multipage TIFF inspection pipeline.
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fastocr_ocr::OcrEngine;
use fastocr_parse::{ParsedDimension, parse_dimension};
use fastocr_preprocess::pages;
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, DocumentAnnotation, FontFace, InspectionStatus,
    PageAnnotation, Point, RenderOptions, render_page_overlay, write_csv_file,
};
use fastocr_rules::RuleEngine;
use image::ImageFormat;

const DEFAULT_RULES_PATH: &str = "config/gauge_rules.yaml";
const DEFAULT_ASSETS_DIR: &str = "local-assets";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub inputs: Vec<PathBuf>,
    pub output_dir: PathBuf,
    pub rules_path: PathBuf,
    pub assets_dir: PathBuf,
    pub font_path: Option<PathBuf>,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run(RunArgs),
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSummary {
    pub input_file: PathBuf,
    pub output_dir: PathBuf,
    pub pages: usize,
    pub total_items: usize,
    pub auto_items: usize,
    pub needs_review_items: usize,
}

pub fn usage_text() -> &'static str {
    "\
Fast-OCR — 도면 치수 OCR 및 계측기 후보 판정 CLI (자동 판정은 참고용)

사용법:
  fastocr run --input <TIFF>... --output <DIR> [옵션]
  fastocr --help

옵션:
  --input <PATH>    입력 .tif/.tiff 파일 (다중 지정 시 반복 가능)
  --output <DIR>    출력 디렉터리 (page-NNNN.png, results.csv, results.json)
  --rules <YAML>    계측기 규칙 YAML 경로 (기본값: config/gauge_rules.yaml)
  --assets <DIR>    오프라인 OCR 모델/사전/DLL 디렉터리 (기본값: local-assets)
  --font <TTF>      라벨 렌더링용 TrueType 폰트 경로 (기본값: 시스템 malgun.ttf)
  --force           비어 있지 않은 출력 디렉터리 덮어쓰기 허용
  -h, --help        도움말 출력"
}

pub fn parse_args<I, S>(args: I) -> Result<Command>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let _program = iter.next();

    let Some(subcmd) = iter.next() else {
        return Ok(Command::Help);
    };
    let subcmd_str = subcmd.to_string_lossy();
    if matches!(subcmd_str.as_ref(), "-h" | "--help" | "help") {
        return Ok(Command::Help);
    }
    if subcmd_str != "run" {
        bail!("알 수 없는 하위 명령 '{subcmd_str}'. `fastocr --help`를 확인하세요.");
    }

    let mut inputs = Vec::new();
    let mut output_dir: Option<PathBuf> = None;
    let mut rules_path: Option<PathBuf> = None;
    let mut assets_dir: Option<PathBuf> = None;
    let mut font_path: Option<PathBuf> = None;
    let mut force = false;

    while let Some(arg) = iter.next() {
        let flag = arg.to_string_lossy().into_owned();
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--force" => force = true,
            "--input" => inputs.push(PathBuf::from(next_value(&mut iter, "--input")?)),
            "--output" => {
                if output_dir.is_some() {
                    bail!("--output 옵션은 한 번만 지정할 수 있습니다.");
                }
                output_dir = Some(PathBuf::from(next_value(&mut iter, "--output")?));
            }
            "--rules" => {
                if rules_path.is_some() {
                    bail!("--rules 옵션은 한 번만 지정할 수 있습니다.");
                }
                rules_path = Some(PathBuf::from(next_value(&mut iter, "--rules")?));
            }
            "--assets" => {
                if assets_dir.is_some() {
                    bail!("--assets 옵션은 한 번만 지정할 수 있습니다.");
                }
                assets_dir = Some(PathBuf::from(next_value(&mut iter, "--assets")?));
            }
            "--font" => {
                if font_path.is_some() {
                    bail!("--font 옵션은 한 번만 지정할 수 있습니다.");
                }
                font_path = Some(PathBuf::from(next_value(&mut iter, "--font")?));
            }
            other => bail!("알 수 없는 옵션 '{other}'. `fastocr --help`를 확인하세요."),
        }
    }

    if inputs.is_empty() {
        bail!("--input <TIFF>를 하나 이상 지정하세요.");
    }
    let output_dir = output_dir.context("--output <DIR>를 지정하세요.")?;

    Ok(Command::Run(RunArgs {
        inputs,
        output_dir,
        rules_path: rules_path.unwrap_or_else(|| PathBuf::from(DEFAULT_RULES_PATH)),
        assets_dir: assets_dir.unwrap_or_else(|| PathBuf::from(DEFAULT_ASSETS_DIR)),
        font_path,
        force,
    }))
}

fn next_value(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString> {
    let Some(val) = iter.next() else {
        bail!("{flag} 다음에 값이 필요합니다.");
    };
    if val.is_empty() {
        bail!("{flag} 값이 비어 있습니다.");
    }
    Ok(val)
}

#[allow(clippy::too_many_arguments)]
pub fn run_pipeline(
    engine: &dyn OcrEngine,
    rules: &RuleEngine,
    font: &FontFace,
    inputs: &[PathBuf],
    rules_label: &str,
    output_dir: &Path,
    force: bool,
) -> Result<Vec<DocumentSummary>> {
    if inputs.is_empty() {
        bail!("입력 파일이 비어 있습니다.");
    }

    let targets = resolve_target_dirs(inputs, output_dir)?;
    for target in &targets {
        ensure_writable_dir(target, force)?;
    }

    let mut summaries = Vec::with_capacity(inputs.len());
    for (input_path, target_dir) in inputs.iter().zip(targets.iter()) {
        let summary =
            process_single_document(engine, rules, font, input_path, rules_label, target_dir)?;
        summaries.push(summary);
    }

    Ok(summaries)
}

fn resolve_target_dirs(inputs: &[PathBuf], output_dir: &Path) -> Result<Vec<PathBuf>> {
    if inputs.len() == 1 {
        return Ok(vec![output_dir.to_path_buf()]);
    }
    let mut used = HashSet::new();
    let mut dirs = Vec::with_capacity(inputs.len());
    for input in inputs {
        let base = sanitize_stem(input)?;
        let mut candidate = base.clone();
        let mut suffix = 2usize;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
        dirs.push(output_dir.join(candidate));
    }
    Ok(dirs)
}

fn sanitize_stem(path: &Path) -> Result<String> {
    let raw = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sanitized: String = raw
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        bail!(
            "유효한 출력 하위 디렉터리 이름을 만들 수 없는 입력 경로입니다: {}",
            path.display()
        );
    }
    Ok(trimmed.to_owned())
}

fn ensure_writable_dir(dir: &Path, force: bool) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    if !dir.is_dir() {
        bail!("출력 경로가 디렉터리가 아닙니다: {}", dir.display());
    }
    if !force && fs::read_dir(dir)?.next().is_some() {
        bail!(
            "출력 디렉터리가 비어 있지 않습니다: {} (덮어쓰려면 --force 사용)",
            dir.display()
        );
    }
    Ok(())
}

struct CleanupGuard {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    committed: bool,
}

impl CleanupGuard {
    fn new() -> Self {
        Self {
            files: Vec::new(),
            dirs: Vec::new(),
            committed: false,
        }
    }

    fn ensure_dir(&mut self, dir: &Path) -> Result<()> {
        if !dir.exists() {
            fs::create_dir_all(dir)
                .with_context(|| format!("출력 디렉터리 생성 실패: {}", dir.display()))?;
            self.dirs.push(dir.to_path_buf());
        }
        Ok(())
    }

    fn record_file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for file in self.files.iter().rev() {
            let _ = fs::remove_file(file);
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn process_single_document(
    engine: &dyn OcrEngine,
    rules: &RuleEngine,
    font: &FontFace,
    input_path: &Path,
    rules_label: &str,
    target_dir: &Path,
) -> Result<DocumentSummary> {
    let file = File::open(input_path)
        .with_context(|| format!("입력 TIFF를 열 수 없습니다: {}", input_path.display()))?;
    let mut guard = CleanupGuard::new();
    guard.ensure_dir(target_dir)?;

    let mut page_annotations = Vec::new();
    let mut total_items = 0usize;
    let mut auto_items = 0usize;
    let mut needs_review_items = 0usize;

    let render_options = RenderOptions::default();

    for page_result in pages(file)? {
        let page = page_result?;
        let regions = engine
            .recognize(&page.image)
            .with_context(|| format!("TIFF {}페이지 OCR 실패", page.number))?;

        let parsed_dims: Vec<ParsedDimension<'_>> = regions
            .iter()
            .map(|r| {
                parse_dimension(
                    r.text.as_deref(),
                    r.detection_confidence,
                    r.recognition_confidence,
                )
            })
            .collect();
        let decisions = rules.evaluate_page(&parsed_dims);

        let mut items = Vec::with_capacity(regions.len());
        for (idx, ((region, parsed), decision)) in regions
            .iter()
            .zip(parsed_dims.iter())
            .zip(decisions.iter())
            .enumerate()
        {
            let polygon = region
                .polygon
                .iter()
                .map(|pt| Point { x: pt.x, y: pt.y })
                .collect();
            let item = AnnotationItem::from_evaluated(
                idx + 1,
                page.number,
                polygon,
                region.text.clone(),
                region.detection_confidence,
                region.recognition_confidence,
                parsed,
                decision,
            );
            total_items += 1;
            match item.status {
                InspectionStatus::Auto => auto_items += 1,
                InspectionStatus::NeedsReview => needs_review_items += 1,
                InspectionStatus::Confirmed => {}
            }
            items.push(item);
        }

        let image_name = format!("page-{:04}.png", page.number);
        let image_path = target_dir.join(&image_name);
        let overlay = render_page_overlay(&page.image, &items, font, &render_options);
        overlay
            .save_with_format(&image_path, ImageFormat::Png)
            .with_context(|| format!("PNG 저장 실패: {}", image_path.display()))?;
        guard.record_file(image_path);

        page_annotations.push(PageAnnotation {
            page: page.number,
            width_px: page.image.width(),
            height_px: page.image.height(),
            dpi: page.dpi,
            image_file: Some(image_name),
            items,
        });
    }

    let doc = DocumentAnnotation::new(
        input_path.to_string_lossy().into_owned(),
        rules_label,
        page_annotations,
    );

    let csv_path = target_dir.join("results.csv");
    write_csv_file(&csv_path, &doc)
        .with_context(|| format!("CSV 저장 실패: {}", csv_path.display()))?;
    guard.record_file(csv_path);

    let json_path = target_dir.join("results.json");
    doc.write_json_file(&json_path)
        .with_context(|| format!("JSON 저장 실패: {}", json_path.display()))?;
    guard.record_file(json_path);

    guard.commit();

    Ok(DocumentSummary {
        input_file: input_path.to_path_buf(),
        output_dir: target_dir.to_path_buf(),
        pages: doc.pages.len(),
        total_items,
        auto_items,
        needs_review_items,
    })
}

pub fn format_summary_line(summary: &DocumentSummary) -> String {
    format!(
        "{} -> {} (페이지 {}, 항목 {}, Auto {}, 검토필요 {})",
        summary.input_file.display(),
        summary.output_dir.display(),
        summary.pages,
        summary.total_items,
        summary.auto_items,
        summary.needs_review_items
    )
}

pub fn advisory_notice() -> &'static str {
    ADVISORY_NOTICE
}
