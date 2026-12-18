use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use fastocr_cli::{Command, UpdateArgs, parse_args, run_pipeline, run_update};
use fastocr_ocr::{OcrEngine, OcrError, Point, Region};
use fastocr_render::{CSV_HEADERS, DocumentAnnotation, FontFace, InspectionStatus, RenderError};
use fastocr_rules::RuleEngine;
use fastocr_update::{MANIFEST_FILE, sha256_file};
use image::RgbImage;
use tiff::encoder::{TiffEncoder, colortype};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fresh_temp_dir(label: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("fastocr-cli-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn repo_rules_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("config/gauge_rules.yaml")
}

fn load_test_font() -> FontFace {
    match FontFace::load_system_malgun() {
        Ok(font) => font,
        Err(RenderError::FontNotFound(_)) => {
            let windir = env::var_os("WINDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            for candidate in ["arial.ttf", "segoeui.ttf", "tahoma.ttf"] {
                let path = windir.join("Fonts").join(candidate);
                if let Ok(font) = FontFace::from_file(&path) {
                    return font;
                }
            }
            panic!("no Windows system font found for CLI tests");
        }
        Err(err) => panic!("failed to load font: {err}"),
    }
}

fn write_two_page_tiff(path: &Path) {
    let file = File::create(path).unwrap();
    let mut encoder = TiffEncoder::new(file).unwrap();
    let page1 = vec![255u8; 640 * 480 * 3];
    encoder
        .write_image::<colortype::RGB8>(640, 480, &page1)
        .unwrap();
    let page2 = vec![250u8; 800 * 600 * 3];
    encoder
        .write_image::<colortype::RGB8>(800, 600, &page2)
        .unwrap();
}

fn box_poly(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Point> {
    vec![
        Point { x: x0, y: y0 },
        Point { x: x1, y: y0 },
        Point { x: x1, y: y1 },
        Point { x: x0, y: y1 },
    ]
}

struct MockEngine {
    fail_on_call: Option<usize>,
    calls: AtomicUsize,
}

impl MockEngine {
    fn new(fail_on_call: Option<usize>) -> Self {
        Self {
            fail_on_call,
            calls: AtomicUsize::new(0),
        }
    }
}

impl OcrEngine for MockEngine {
    fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        if self.fail_on_call == Some(call) {
            return Err(OcrError::Prediction("simulated inference failure".into()));
        }
        if image.width() == 640 {
            Ok(vec![
                Region {
                    text: Some("R12".to_owned()),
                    polygon: box_poly(60.0, 80.0, 140.0, 110.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.98),
                },
                Region {
                    text: Some("50±0.03".to_owned()),
                    polygon: box_poly(200.0, 80.0, 320.0, 110.0),
                    detection_confidence: Some(0.94),
                    recognition_confidence: Some(0.96),
                },
            ])
        } else {
            Ok(vec![
                Region {
                    text: Some("400.0".to_owned()),
                    polygon: box_poly(100.0, 140.0, 220.0, 170.0),
                    detection_confidence: Some(0.93),
                    recognition_confidence: Some(0.95),
                },
                Region {
                    text: Some("M10×1.5".to_owned()),
                    polygon: box_poly(300.0, 140.0, 440.0, 170.0),
                    detection_confidence: Some(0.72),
                    recognition_confidence: Some(0.91),
                },
            ])
        }
    }
}

#[test]
fn parses_cli_arguments_and_rejects_invalid_flags() {
    assert_eq!(parse_args(["fastocr"]).unwrap(), Command::Help);
    assert_eq!(parse_args(["fastocr", "--help"]).unwrap(), Command::Help);

    let cmd = parse_args([
        "fastocr",
        "run",
        "--input",
        "a.tif",
        "--input",
        "b.tiff",
        "--output",
        "out",
        "--rules",
        "custom.yaml",
        "--assets",
        "assets",
        "--font",
        "malgun.ttf",
        "--force",
    ])
    .unwrap();
    let Command::Run(run) = cmd else {
        panic!("expected Run command");
    };
    assert_eq!(
        run.inputs,
        vec![PathBuf::from("a.tif"), PathBuf::from("b.tiff")]
    );
    assert_eq!(run.output_dir, PathBuf::from("out"));
    assert_eq!(run.rules_path, PathBuf::from("custom.yaml"));
    assert_eq!(run.assets_dir, PathBuf::from("assets"));
    assert_eq!(run.font_path, Some(PathBuf::from("malgun.ttf")));
    assert!(run.force);

    assert!(parse_args(["fastocr", "unknown"]).is_err());
    assert!(parse_args(["fastocr", "run", "--output", "out"]).is_err());
    assert!(parse_args(["fastocr", "run", "--input", "a.tif"]).is_err());
    assert!(parse_args(["fastocr", "run", "--input", "a.tif", "--output"]).is_err());
    assert!(
        parse_args([
            "fastocr", "run", "--input", "a.tif", "--output", "out", "--bogus"
        ])
        .is_err()
    );
}

#[test]
fn pipeline_exports_overlays_csv_json_and_respects_yaml_and_force() {
    let dir = fresh_temp_dir("e2e");
    let tiff_path = dir.join("drawing.tif");
    write_two_page_tiff(&tiff_path);

    let out_dir = dir.join("out");
    let engine = MockEngine::new(None);
    let rules = RuleEngine::from_yaml_file(repo_rules_path()).unwrap();
    let font = load_test_font();

    let summaries = run_pipeline(
        &engine,
        &rules,
        &font,
        std::slice::from_ref(&tiff_path),
        "config/gauge_rules.yaml",
        &out_dir,
        false,
    )
    .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].pages, 2);
    assert_eq!(summaries[0].total_items, 4);
    assert_eq!(summaries[0].auto_items, 3);
    assert_eq!(summaries[0].needs_review_items, 1);

    let p1 = image::open(out_dir.join("page-0001.png"))
        .unwrap()
        .into_rgb8();
    let p2 = image::open(out_dir.join("page-0002.png"))
        .unwrap()
        .into_rgb8();
    assert_eq!(p1.dimensions(), (640, 480));
    assert_eq!(p2.dimensions(), (800, 600));

    let csv_bytes = fs::read(out_dir.join("results.csv")).unwrap();
    assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    let csv_text = String::from_utf8(csv_bytes[3..].to_vec()).unwrap();
    let lines: Vec<&str> = csv_text.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], CSV_HEADERS.join(","));
    assert!(lines[1].contains(",R12,Radius,12,,R.G,0.9500,Auto"));
    assert!(lines[2].contains(",50±0.03,Length,50,±0.03,M.M,0.9400,Auto"));
    assert!(lines[3].contains(",400.0,Length,400,,줄자,0.9300,Auto"));
    assert!(lines[4].contains(",M10×1.5,Thread,10,,V.C,0.7200,NeedsReview"));

    let reloaded = DocumentAnnotation::from_json_file(out_dir.join("results.json")).unwrap();
    assert_eq!(reloaded.pages.len(), 2);
    assert_eq!(
        reloaded.pages[1].items[1].status,
        InspectionStatus::NeedsReview
    );

    // Non-empty directory must refuse overwrite without --force.
    let err = run_pipeline(
        &engine,
        &rules,
        &font,
        std::slice::from_ref(&tiff_path),
        "config/gauge_rules.yaml",
        &out_dir,
        false,
    )
    .unwrap_err();
    assert!(err.to_string().contains("--force"));

    // YAML-only rule change reflected with --force without recompiling code.
    let yaml_edited = fs::read_to_string(repo_rules_path())
        .unwrap()
        .replace("gauge: R.G", "gauge: R-CUSTOM");
    let custom_rules = RuleEngine::from_yaml_str(&yaml_edited).unwrap();
    run_pipeline(
        &engine,
        &custom_rules,
        &font,
        &[tiff_path],
        "custom.yaml",
        &out_dir,
        true,
    )
    .unwrap();
    let updated_csv = fs::read_to_string(out_dir.join("results.csv")).unwrap();
    assert!(updated_csv.contains("R-CUSTOM"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_input_uses_unique_subdirectories_and_error_cleans_up() {
    let dir = fresh_temp_dir("multi");
    let sub_a = dir.join("a");
    let sub_b = dir.join("b");
    fs::create_dir_all(&sub_a).unwrap();
    fs::create_dir_all(&sub_b).unwrap();
    let tiff_a = sub_a.join("part.tif");
    let tiff_b = sub_b.join("part.tif");
    write_two_page_tiff(&tiff_a);
    write_two_page_tiff(&tiff_b);

    let rules = RuleEngine::from_yaml_file(repo_rules_path()).unwrap();
    let font = load_test_font();

    let out_multi = dir.join("multi_out");
    let summaries = run_pipeline(
        &MockEngine::new(None),
        &rules,
        &font,
        &[tiff_a.clone(), tiff_b],
        "config/gauge_rules.yaml",
        &out_multi,
        false,
    )
    .unwrap();
    assert_eq!(summaries.len(), 2);
    assert!(out_multi.join("part").join("results.csv").exists());
    assert!(out_multi.join("part_2").join("results.csv").exists());

    // Fail on second page: partial page-0001.png must be removed.
    let fail_dir = dir.join("fail_out");
    let err = run_pipeline(
        &MockEngine::new(Some(2)),
        &rules,
        &font,
        &[tiff_a],
        "config/gauge_rules.yaml",
        &fail_dir,
        false,
    )
    .unwrap_err();
    assert!(err.to_string().contains("2페이지 OCR 실패"));
    assert!(!fail_dir.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_and_executes_offline_update_subcommand() {
    let cmd = parse_args([
        "fastocr",
        "update",
        "--bundle",
        "dist/pkg",
        "--target",
        "install",
        "--overwrite-config",
    ])
    .unwrap();
    assert_eq!(
        cmd,
        Command::Update(UpdateArgs {
            bundle_dir: PathBuf::from("dist/pkg"),
            target_dir: Some(PathBuf::from("install")),
            verify_only: false,
            overwrite_config: true,
        })
    );
    assert!(parse_args(["fastocr", "update"]).is_err());
    assert!(parse_args(["fastocr", "update", "--bundle", "dist/pkg"]).is_err());

    #[cfg(not(feature = "online-update"))]
    assert!(
        parse_args([
            "fastocr",
            "update",
            "--url",
            "https://example.invalid/SHA256SUMS.txt"
        ])
        .is_err()
    );

    let dir = fresh_temp_dir("update-cmd");
    let bundle = dir.join("bundle");
    let target = dir.join("target");
    fs::create_dir_all(bundle.join("config")).unwrap();
    fs::write(bundle.join("README.md"), b"readme\n").unwrap();
    fs::write(bundle.join("config/gauge_rules.yaml"), b"version: 1\n").unwrap();

    let h1 = sha256_file(&bundle.join("README.md")).unwrap();
    let h2 = sha256_file(&bundle.join("config/gauge_rules.yaml")).unwrap();
    fs::write(
        bundle.join(MANIFEST_FILE),
        format!("{h1}  README.md\n{h2}  config/gauge_rules.yaml\n"),
    )
    .unwrap();

    let verify_msg = run_update(&UpdateArgs {
        bundle_dir: bundle.clone(),
        target_dir: None,
        verify_only: true,
        overwrite_config: false,
    })
    .unwrap();
    assert!(verify_msg.contains("2개 파일 SHA-256 일치"));

    let apply_msg = run_update(&UpdateArgs {
        bundle_dir: bundle.clone(),
        target_dir: Some(target.clone()),
        verify_only: false,
        overwrite_config: false,
    })
    .unwrap();
    assert!(apply_msg.contains("2개 파일 반영"));
    assert!(target.join("README.md").exists());

    fs::write(bundle.join("README.md"), b"tampered\n").unwrap();
    assert!(
        run_update(&UpdateArgs {
            bundle_dir: bundle,
            target_dir: Some(target),
            verify_only: false,
            overwrite_config: false,
        })
        .is_err()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(windows)]
fn minimal_two_page_pdf() -> Vec<u8> {
    let p1 = "q 0 0 0 rg 10 10 180 80 re f Q\n";
    let p2 = "q 0 0 0 rg 10 10 80 180 re f Q\n";
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n".to_owned(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>\nendobj\n".to_owned(),
        "4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 6 0 R >>\nendobj\n".to_owned(),
        format!("5 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n", p1.len(), p1),
        format!("6 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n", p2.len(), p2),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn pipeline_handles_png_and_pdf_inputs() {
    let dir = fresh_temp_dir("png-pdf");
    let rules = RuleEngine::from_yaml_file(repo_rules_path()).unwrap();
    let font = load_test_font();

    let png_path = dir.join("drawing.png");
    let png = RgbImage::from_pixel(640, 480, image::Rgb([255, 255, 255]));
    png.save(&png_path).unwrap();
    let png_out = dir.join("png_out");
    let png_summary = run_pipeline(
        &MockEngine::new(None),
        &rules,
        &font,
        &[png_path],
        "config/gauge_rules.yaml",
        &png_out,
        false,
    )
    .unwrap();
    assert_eq!(png_summary[0].pages, 1);
    assert_eq!(png_summary[0].total_items, 2);
    assert!(png_out.join("page-0001.png").exists());
    assert!(png_out.join("results.csv").exists());

    #[cfg(windows)]
    {
        let pdf_path = dir.join("drawing.pdf");
        fs::write(&pdf_path, minimal_two_page_pdf()).unwrap();
        let pdf_out = dir.join("pdf_out");
        let pdf_summary = run_pipeline(
            &MockEngine::new(None),
            &rules,
            &font,
            &[pdf_path],
            "config/gauge_rules.yaml",
            &pdf_out,
            false,
        )
        .unwrap();
        assert_eq!(pdf_summary[0].pages, 2);
        assert_eq!(pdf_summary[0].total_items, 4);
        assert!(pdf_out.join("page-0001.png").exists());
        assert!(pdf_out.join("page-0002.png").exists());
    }

    let _ = fs::remove_dir_all(&dir);
}
