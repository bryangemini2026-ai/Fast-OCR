//! CLI argument parsing and end-to-end multipage TIFF inspection pipeline.
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fastocr_ocr::{
    OcrEngine, is_boxed_critical_dimension, is_non_dimension_cad_graphic,
    merge_adjacent_stacked_tolerances,
};
use fastocr_parse::{
    ParsedDimension, TextRegionBox, detect_notes_zones, is_border_position_label,
    is_dimension_related, parse_dimension, promote_adjacent_gdt_frames,
};
use fastocr_preprocess::pages_with_password;
use fastocr_render::{
    ADVISORY_NOTICE, AnnotationItem, DocumentAnnotation, FontFace, InspectionStatus,
    PageAnnotation, Point, RenderOptions, render_page_overlay, write_csv_file,
};
use fastocr_rules::RuleEngine;
use fastocr_update::{ApplyOptions, apply_offline_bundle, verify_bundle};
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
    pub pdf_password: Option<String>,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateArgs {
    pub bundle_dir: PathBuf,
    pub target_dir: Option<PathBuf>,
    pub verify_only: bool,
    pub overwrite_config: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run(RunArgs),
    Update(UpdateArgs),
    #[cfg(feature = "online-update")]
    OnlineUpdate(String),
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
    #[cfg(feature = "online-update")]
    {
        "\
Fast-OCR — 도면 치수 OCR 및 계측기 후보 판정 CLI (자동 판정은 참고용)

사용법:
  fastocr run --input <FILE>... --output <DIR> [옵션]
  fastocr update --bundle <DIR> [--target <DIR>] [--verify-only] [--overwrite-config]
  fastocr update --url <HTTPS_URL>
  fastocr --help

run 옵션:
  --input <PATH>        입력 도면 파일(TIFF/PDF/PNG/JPG 등, 다중 지정 시 반복 가능)
  --output <DIR>        출력 디렉터리 (page-NNNN.png, results.csv, results.json)
  --rules <YAML>        계측기 규칙 YAML 경로 (기본값: config/gauge_rules.yaml)
  --assets <DIR>        오프라인 OCR 모델/사전/DLL 디렉터리 (기본값: local-assets)
  --font <TTF>          라벨 렌더링용 TrueType 폰트 경로 (기본값: 시스템 malgun.ttf)
  --pdf-password <PW>   암호화된 PDF 열기 암호
  --force               비어 있지 않은 출력 디렉터리 덮어쓰기 허용

update 옵션:
  --bundle <DIR>        SHA256SUMS.txt가 포함된 오프라인 업데이트 번들 디렉터리
  --target <DIR>        업데이트를 반영할 설치 디렉터리 (--verify-only 아닐 때 필수)
  --verify-only         파일 복사 없이 번들 SHA-256 무결성만 검사
  --overwrite-config    기존 config/gauge_rules.yaml 덮어쓰기 (기본: .new로 보존)
  --url <HTTPS_URL>     온라인 업데이트 확인 URL (online-update feature 활성 시)
  -h, --help            도움말 출력"
    }
    #[cfg(not(feature = "online-update"))]
    {
        "\
Fast-OCR — 도면 치수 OCR 및 계측기 후보 판정 CLI (자동 판정은 참고용)

사용법:
  fastocr run --input <FILE>... --output <DIR> [옵션]
  fastocr update --bundle <DIR> [--target <DIR>] [--verify-only] [--overwrite-config]
  fastocr --help

run 옵션:
  --input <PATH>        입력 도면 파일(TIFF/PDF/PNG/JPG 등, 다중 지정 시 반복 가능)
  --output <DIR>        출력 디렉터리 (page-NNNN.png, results.csv, results.json)
  --rules <YAML>        계측기 규칙 YAML 경로 (기본값: config/gauge_rules.yaml)
  --assets <DIR>        오프라인 OCR 모델/사전/DLL 디렉터리 (기본값: local-assets)
  --font <TTF>          라벨 렌더링용 TrueType 폰트 경로 (기본값: 시스템 malgun.ttf)
  --pdf-password <PW>   암호화된 PDF 열기 암호
  --force               비어 있지 않은 출력 디렉터리 덮어쓰기 허용

update 옵션:
  --bundle <DIR>        SHA256SUMS.txt가 포함된 오프라인 업데이트 번들 디렉터리
  --target <DIR>        업데이트를 반영할 설치 디렉터리 (--verify-only 아닐 때 필수)
  --verify-only         파일 복사 없이 번들 SHA-256 무결성만 검사
  --overwrite-config    기존 config/gauge_rules.yaml 덮어쓰기 (기본: .new로 보존)
  -h, --help            도움말 출력"
    }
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
    match subcmd_str.as_ref() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "run" => parse_run_args(iter),
        "update" => parse_update_args(iter),
        other => bail!("알 수 없는 하위 명령 '{other}'. `fastocr --help`를 확인하세요."),
    }
}

fn parse_run_args(mut iter: impl Iterator<Item = OsString>) -> Result<Command> {
    let mut inputs = Vec::new();
    let mut output_dir: Option<PathBuf> = None;
    let mut rules_path: Option<PathBuf> = None;
    let mut assets_dir: Option<PathBuf> = None;
    let mut font_path: Option<PathBuf> = None;
    let mut pdf_password: Option<String> = None;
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
            "--pdf-password" => {
                if pdf_password.is_some() {
                    bail!("--pdf-password 옵션은 한 번만 지정할 수 있습니다.");
                }
                let raw = next_value(&mut iter, "--pdf-password")?;
                let pw = raw.into_string().map_err(|_| {
                    anyhow::anyhow!("--pdf-password 값은 유효한 UTF-8 문자열이어야 합니다.")
                })?;
                pdf_password = Some(pw);
            }
            other => bail!("알 수 없는 옵션 '{other}'. `fastocr --help`를 확인하세요."),
        }
    }

    if inputs.is_empty() {
        bail!("--input <FILE>를 하나 이상 지정하세요.");
    }
    let output_dir = output_dir.context("--output <DIR>를 지정하세요.")?;

    Ok(Command::Run(RunArgs {
        inputs,
        output_dir,
        rules_path: rules_path.unwrap_or_else(|| PathBuf::from(DEFAULT_RULES_PATH)),
        assets_dir: assets_dir.unwrap_or_else(|| PathBuf::from(DEFAULT_ASSETS_DIR)),
        font_path,
        pdf_password,
        force,
    }))
}

fn parse_update_args(mut iter: impl Iterator<Item = OsString>) -> Result<Command> {
    let mut bundle_dir: Option<PathBuf> = None;
    let mut target_dir: Option<PathBuf> = None;
    let mut verify_only = false;
    let mut overwrite_config = false;
    #[cfg(feature = "online-update")]
    let mut online_url: Option<String> = None;

    while let Some(arg) = iter.next() {
        let flag = arg.to_string_lossy().into_owned();
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--verify-only" => verify_only = true,
            "--overwrite-config" => overwrite_config = true,
            "--bundle" => {
                if bundle_dir.is_some() {
                    bail!("--bundle 옵션은 한 번만 지정할 수 있습니다.");
                }
                bundle_dir = Some(PathBuf::from(next_value(&mut iter, "--bundle")?));
            }
            "--target" => {
                if target_dir.is_some() {
                    bail!("--target 옵션은 한 번만 지정할 수 있습니다.");
                }
                target_dir = Some(PathBuf::from(next_value(&mut iter, "--target")?));
            }
            #[cfg(feature = "online-update")]
            "--url" => {
                if online_url.is_some() {
                    bail!("--url 옵션은 한 번만 지정할 수 있습니다.");
                }
                let raw = next_value(&mut iter, "--url")?;
                online_url = Some(raw.to_string_lossy().into_owned());
            }
            other => bail!("알 수 없는 옵션 '{other}'. `fastocr --help`를 확인하세요."),
        }
    }

    #[cfg(feature = "online-update")]
    if let Some(url) = online_url {
        if bundle_dir.is_some() || target_dir.is_some() || verify_only {
            bail!("--url과 --bundle/--target/--verify-only는 함께 사용할 수 없습니다.");
        }
        return Ok(Command::OnlineUpdate(url));
    }

    let bundle_dir = bundle_dir.context("--bundle <DIR>를 지정하세요.")?;
    if !verify_only && target_dir.is_none() {
        bail!("--target <DIR> 또는 --verify-only를 지정하세요.");
    }

    Ok(Command::Update(UpdateArgs {
        bundle_dir,
        target_dir,
        verify_only,
        overwrite_config,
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
    run_pipeline_with_password(
        engine,
        rules,
        font,
        inputs,
        rules_label,
        output_dir,
        force,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_pipeline_with_password(
    engine: &dyn OcrEngine,
    rules: &RuleEngine,
    font: &FontFace,
    inputs: &[PathBuf],
    rules_label: &str,
    output_dir: &Path,
    force: bool,
    pdf_password: Option<&str>,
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
        let summary = process_single_document(
            engine,
            rules,
            font,
            input_path,
            rules_label,
            target_dir,
            pdf_password,
        )?;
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
    pdf_password: Option<&str>,
) -> Result<DocumentSummary> {
    let file = File::open(input_path)
        .with_context(|| format!("입력 도면 파일을 열 수 없습니다: {}", input_path.display()))?;
    let mut guard = CleanupGuard::new();
    guard.ensure_dir(target_dir)?;

    let mut page_annotations = Vec::new();
    let mut total_items = 0usize;
    let mut auto_items = 0usize;
    let mut needs_review_items = 0usize;

    let render_options = RenderOptions::default();

    for page_result in pages_with_password(file, pdf_password)? {
        let page = page_result?;
        let regions = engine
            .recognize(&page.image)
            .with_context(|| format!("{}페이지 OCR 실패", page.number))?;
        let regions = merge_adjacent_stacked_tolerances(regions);

        let all_boxes: Vec<TextRegionBox<'_>> = regions
            .iter()
            .map(|r| {
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                );
                let mut any = false;
                for pt in &r.polygon {
                    if pt.x.is_finite() && pt.y.is_finite() {
                        any = true;
                        min_x = min_x.min(pt.x);
                        min_y = min_y.min(pt.y);
                        max_x = max_x.max(pt.x);
                        max_y = max_y.max(pt.y);
                    }
                }
                let bbox = if any {
                    (min_x, min_y, max_x, max_y)
                } else {
                    (0.0, 0.0, 0.0, 0.0)
                };
                (r.text.as_deref(), bbox)
            })
            .collect();
        let mut parsed_dims: Vec<ParsedDimension<'_>> = regions
            .iter()
            .map(|r| {
                parse_dimension(
                    r.text.as_deref(),
                    r.detection_confidence,
                    r.recognition_confidence,
                )
            })
            .collect();
        promote_adjacent_gdt_frames(&all_boxes, &mut parsed_dims);
        let boxed_flags: Vec<bool> = regions
            .iter()
            .map(|r| is_boxed_critical_dimension(&page.image, &r.polygon, r.text.as_deref()))
            .collect();
        let decisions = rules.evaluate_page_with_options(&parsed_dims, None, Some(&boxed_flags));
        let notes_zones = detect_notes_zones(
            &all_boxes,
            page.image.width() as f32,
            page.image.height() as f32,
        );

        let mut items = Vec::with_capacity(regions.len());
        for ((region, parsed), decision) in
            regions.iter().zip(parsed_dims.iter()).zip(decisions.iter())
        {
            let n = region.polygon.len().max(1) as f64;
            let cx = region.polygon.iter().map(|p| f64::from(p.x)).sum::<f64>() / n;
            let cy = region.polygon.iter().map(|p| f64::from(p.y)).sum::<f64>() / n;
            if notes_zones
                .iter()
                .any(|zone| zone.contains_center(cx as f32, cy as f32))
                || !is_dimension_related(parsed)
                || is_non_dimension_cad_graphic(
                    &page.image,
                    &region.polygon,
                    region.text.as_deref(),
                )
                || is_border_position_label(
                    region.text.as_deref(),
                    cx,
                    cy,
                    f64::from(page.image.width()),
                    f64::from(page.image.height()),
                )
            {
                continue;
            }
            let polygon = region
                .polygon
                .iter()
                .map(|pt| Point { x: pt.x, y: pt.y })
                .collect();
            let id = items.len() + 1;
            items.push(AnnotationItem::from_evaluated(
                id,
                page.number,
                polygon,
                region.text.clone(),
                region.detection_confidence,
                region.recognition_confidence,
                parsed,
                decision,
            ));
        }

        let auto_cnt = items
            .iter()
            .filter(|it| it.status == InspectionStatus::Auto)
            .count();
        let review_cnt = items
            .iter()
            .filter(|it| it.status == InspectionStatus::NeedsReview)
            .count();
        total_items += items.len();
        auto_items += auto_cnt;
        needs_review_items += review_cnt;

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

pub fn run_update(args: &UpdateArgs) -> Result<String> {
    if args.verify_only {
        let verified = verify_bundle(&args.bundle_dir)?;
        return Ok(format!(
            "번들 무결성 확인 완료: {} ({}개 파일 SHA-256 일치)",
            verified.root.display(),
            verified.entries.len()
        ));
    }
    let target = args
        .target_dir
        .as_deref()
        .context("--target <DIR>를 지정하세요.")?;
    let report = apply_offline_bundle(
        &args.bundle_dir,
        target,
        &ApplyOptions {
            overwrite_config: args.overwrite_config,
        },
    )?;
    if report.preserved_configs.is_empty() {
        Ok(format!(
            "오프라인 업데이트 완료: {} ({}개 파일 반영)",
            target.display(),
            report.updated_files.len()
        ))
    } else {
        Ok(format!(
            "오프라인 업데이트 완료: {} ({}개 파일 반영, 기존 설정 보존: {} -> .new 저장)",
            target.display(),
            report.updated_files.len(),
            report.preserved_configs.join(", ")
        ))
    }
}
