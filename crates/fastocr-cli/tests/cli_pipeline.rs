use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use fastocr_cli::{
    Command, UpdateArgs, parse_args, run_pipeline, run_pipeline_with_password, run_update,
};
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
                    ocr_source: None,
                    text: Some("R12".to_owned()),
                    polygon: box_poly(60.0, 80.0, 140.0, 110.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.98),
                },
                Region {
                    ocr_source: None,
                    text: Some("50±0.03".to_owned()),
                    polygon: box_poly(200.0, 80.0, 320.0, 110.0),
                    detection_confidence: Some(0.94),
                    recognition_confidence: Some(0.96),
                },
            ])
        } else {
            Ok(vec![
                Region {
                    ocr_source: None,
                    text: Some("400.0".to_owned()),
                    polygon: box_poly(100.0, 140.0, 220.0, 170.0),
                    detection_confidence: Some(0.93),
                    recognition_confidence: Some(0.95),
                },
                Region {
                    ocr_source: None,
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
        "--pdf-password",
        "secret",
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
    assert_eq!(run.pdf_password.as_deref(), Some("secret"));
    assert!(run.force);

    assert!(
        parse_args([
            "fastocr",
            "run",
            "--input",
            "a.pdf",
            "--output",
            "out",
            "--pdf-password",
            "a",
            "--pdf-password",
            "b",
        ])
        .is_err()
    );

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
    assert!(lines[3].contains(",400.0,Length,400,±0.5 (일반공차),V.C,0.9300,Auto"));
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

#[cfg(windows)]
fn minimal_encrypted_pdf(user_pw: &str) -> Vec<u8> {
    const PAD: [u8; 32] = [
        0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01,
        0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53,
        0x69, 0x7A,
    ];
    fn md5(msg: &[u8]) -> [u8; 16] {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        let k: [u32; 64] = std::array::from_fn(|i| {
            (((i + 1) as f64).sin().abs() * 4_294_967_296.0).floor() as u32
        });
        let mut buf = msg.to_vec();
        buf.push(0x80);
        while buf.len() % 64 != 56 {
            buf.push(0);
        }
        buf.extend_from_slice(&((msg.len() as u64) * 8).to_le_bytes());
        let (mut a0, mut b0, mut c0, mut d0) = (
            0x6745_2301u32,
            0xefcd_ab89u32,
            0x98ba_dcfeu32,
            0x1032_5476u32,
        );
        for chunk in buf.as_chunks::<64>().0 {
            let m: [u32; 16] = std::array::from_fn(|i| {
                u32::from_le_bytes([
                    chunk[i * 4],
                    chunk[i * 4 + 1],
                    chunk[i * 4 + 2],
                    chunk[i * 4 + 3],
                ])
            });
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for i in 0..64 {
                let (f, g) = match i {
                    0..=15 => ((b & c) | ((!b) & d), i),
                    16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * i) % 16),
                };
                let temp = d;
                d = c;
                c = b;
                b = b.wrapping_add(
                    a.wrapping_add(f)
                        .wrapping_add(k[i])
                        .wrapping_add(m[g])
                        .rotate_left(S[i]),
                );
                a = temp;
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&a0.to_le_bytes());
        out[4..8].copy_from_slice(&b0.to_le_bytes());
        out[8..12].copy_from_slice(&c0.to_le_bytes());
        out[12..16].copy_from_slice(&d0.to_le_bytes());
        out
    }
    fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, usize::from(j));
        }
        let (mut i, mut j) = (0u8, 0u8);
        data.iter()
            .map(|&b| {
                i = i.wrapping_add(1);
                j = j.wrapping_add(s[usize::from(i)]);
                s.swap(usize::from(i), usize::from(j));
                b ^ s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))]
            })
            .collect()
    }
    fn pad_pw(pw: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        let n = pw.len().min(32);
        out[..n].copy_from_slice(&pw[..n]);
        if n < 32 {
            out[n..].copy_from_slice(&PAD[..32 - n]);
        }
        out
    }
    fn hex(b: &[u8]) -> String {
        b.iter().map(|v| format!("{v:02x}")).collect()
    }
    let file_id = [
        0x01u8, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD,
        0xEF,
    ];
    let perms: i32 = -4;
    let owner_hash = md5(&pad_pw(b"owner-secret"));
    let user_pad = pad_pw(user_pw.as_bytes());
    let o_entry = rc4(&owner_hash[..5], &user_pad);
    let mut key_in = Vec::new();
    key_in.extend_from_slice(&user_pad);
    key_in.extend_from_slice(&o_entry);
    key_in.extend_from_slice(&perms.to_le_bytes());
    key_in.extend_from_slice(&file_id);
    let file_key = md5(&key_in)[..5].to_vec();
    let u_entry = rc4(&file_key, &PAD);

    let mut obj_key_in = file_key.clone();
    obj_key_in.extend_from_slice(&[4, 0, 0, 0, 0]);
    let enc_stream = rc4(&md5(&obj_key_in)[..10], b"q 0 0 0 rg 10 10 180 80 re f Q\n");

    let mut obj4 = format!("4 0 obj\n<< /Length {} >>\nstream\n", enc_stream.len()).into_bytes();
    obj4.extend_from_slice(&enc_stream);
    obj4.extend_from_slice(b"\nendstream\nendobj\n");
    let objs = [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec(),
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_vec(),
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>\nendobj\n"
            .to_vec(),
        obj4,
        format!(
            "5 0 obj\n<< /Filter /Standard /V 1 /R 2 /Length 40 /P {perms} /O <{}> /U <{}> >>\nendobj\n",
            hex(&o_entry),
            hex(&u_entry),
        )
        .into_bytes(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objs.len());
    for obj in &objs {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj);
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    let id_hex = hex(&file_id);
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Encrypt 5 0 R /ID [<{id_hex}> <{id_hex}>] >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[cfg(windows)]
#[test]
fn pipeline_decrypts_password_protected_pdf() {
    let dir = fresh_temp_dir("enc-pdf");
    let rules = RuleEngine::from_yaml_file(repo_rules_path()).unwrap();
    let font = load_test_font();
    let pdf_path = dir.join("locked.pdf");
    fs::write(&pdf_path, minimal_encrypted_pdf("fastocr-pass")).unwrap();

    let out_fail = dir.join("out_fail");
    assert!(
        run_pipeline_with_password(
            &MockEngine::new(None),
            &rules,
            &font,
            std::slice::from_ref(&pdf_path),
            "config/gauge_rules.yaml",
            &out_fail,
            false,
            None,
        )
        .is_err()
    );

    let out_ok = dir.join("out_ok");
    let summaries = run_pipeline_with_password(
        &MockEngine::new(None),
        &rules,
        &font,
        &[pdf_path],
        "config/gauge_rules.yaml",
        &out_ok,
        false,
        Some("fastocr-pass"),
    )
    .unwrap();
    assert_eq!(summaries[0].pages, 1);
    assert!(out_ok.join("page-0001.png").exists());
    assert!(out_ok.join("results.csv").exists());
    assert!(out_ok.join("results.json").exists());

    let _ = fs::remove_dir_all(&dir);
}

struct MixedNonDimCliEngine;

impl OcrEngine for MixedNonDimCliEngine {
    fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        let texts = [
            "R12",
            "도면번호",
            "재질 SUS304",
            "SCALE 1:2",
            "일반공차 ±0.03",
            "50.0",
        ];
        Ok(texts
            .into_iter()
            .enumerate()
            .map(|(i, text)| Region {
                ocr_source: None,
                text: Some(text.to_owned()),
                polygon: box_poly(40.0, 40.0 + i as f32 * 40.0, 200.0, 70.0 + i as f32 * 40.0),
                detection_confidence: Some(0.95),
                recognition_confidence: Some(0.96),
            })
            .collect())
    }
}

#[test]
fn cli_pipeline_excludes_non_dimension_text_from_csv_and_json() {
    let dir = fresh_temp_dir("filter-non-dim");
    let tiff_path = dir.join("mixed.tif");
    {
        let file = File::create(&tiff_path).unwrap();
        let mut encoder = TiffEncoder::new(file).unwrap();
        let page1 = vec![255u8; 640 * 480 * 3];
        encoder
            .write_image::<colortype::RGB8>(640, 480, &page1)
            .unwrap();
    }

    let out_dir = dir.join("out");
    let rules = RuleEngine::from_yaml_file(repo_rules_path()).unwrap();
    let font = load_test_font();
    let summaries = run_pipeline(
        &MixedNonDimCliEngine,
        &rules,
        &font,
        &[tiff_path],
        "config/gauge_rules.yaml",
        &out_dir,
        false,
    )
    .unwrap();

    assert_eq!(summaries[0].total_items, 3);
    assert_eq!(summaries[0].auto_items, 2);
    assert_eq!(summaries[0].needs_review_items, 1);

    let csv_bytes = fs::read(out_dir.join("results.csv")).unwrap();
    let csv_text = String::from_utf8(csv_bytes[3..].to_vec()).unwrap();
    assert!(!csv_text.contains("도면번호"));
    assert!(!csv_text.contains("SUS304"));
    assert!(!csv_text.contains("SCALE"));
    assert!(csv_text.contains(",R12,Radius,"));
    assert!(csv_text.contains(",일반공차 ±0.03,GeneralTolerance,"));
    assert!(csv_text.contains(",50.0,Length,50,±0.03 (일반공차),M.M,"));

    let json_doc = DocumentAnnotation::from_json_file(out_dir.join("results.json")).unwrap();
    assert_eq!(json_doc.pages[0].items.len(), 3);
    assert_eq!(
        json_doc.pages[0]
            .items
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    let _ = fs::remove_dir_all(&dir);
}
