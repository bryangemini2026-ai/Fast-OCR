use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use fastocr_gui::{
    args::{parse_gui_args, parse_gui_args_with_exe_dir},
    icon::build_app_icon,
    session::{PageStreamUpdate, ReviewSession, StatusFilter, format_reason_korean},
};
use fastocr_ocr::{OcrEngine, OcrError, OcrProgress, Point, Region};
use fastocr_parse::{Kind, ReviewReason};
use fastocr_render::{FontFace, InspectionStatus, RenderError, gauge_rgb};
use fastocr_rules::{DecisionReason, FeedbackSample, LearningStore, MatchedBy, RuleEngine};
use image::RgbImage;
use tiff::encoder::{TiffEncoder, colortype};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fresh_temp_dir(label: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("fastocr-gui-{label}-{}-{n}", std::process::id()));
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
            panic!("no Windows system font found for GUI tests");
        }
        Err(err) => panic!("failed to load font: {err}"),
    }
}

fn write_two_page_tiff(path: &Path) {
    let file = File::create(path).unwrap();
    let mut encoder = TiffEncoder::new(file).unwrap();
    let page1 = vec![255u8; 800 * 600 * 3];
    encoder
        .write_image::<colortype::RGB8>(800, 600, &page1)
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
    calls: AtomicUsize,
}

impl MockEngine {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl OcrEngine for MockEngine {
    fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        if call == 1 {
            Ok(vec![
                Region {
                    ocr_source: None,
                    text: Some("R12".to_owned()),
                    polygon: box_poly(100.0, 100.0, 220.0, 140.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.98),
                },
                Region {
                    ocr_source: None,
                    text: Some("M10×1.5".to_owned()),
                    polygon: box_poly(300.0, 100.0, 460.0, 150.0),
                    detection_confidence: Some(0.74),
                    recognition_confidence: Some(0.91),
                },
                Region {
                    ocr_source: None,
                    text: Some("100.0".to_owned()),
                    polygon: box_poly(100.0, 100.0, 160.0, 125.0),
                    detection_confidence: Some(0.96),
                    recognition_confidence: Some(0.97),
                },
            ])
        } else {
            Ok(vec![Region {
                ocr_source: None,
                text: Some("45°".to_owned()),
                polygon: box_poly(200.0, 240.0, 280.0, 280.0),
                detection_confidence: Some(0.94),
                recognition_confidence: Some(0.95),
            }])
        }
    }
}

#[test]
fn parses_gui_args_and_rejects_unknown_flags() {
    let defaults = parse_gui_args(["fastocr-gui"]).unwrap();
    assert_eq!(defaults.open_path, None);
    assert_eq!(
        defaults.rules_path,
        PathBuf::from("config/gauge_rules.yaml")
    );
    assert_eq!(defaults.assets_dir, PathBuf::from("local-assets"));
    assert!(!defaults.show_help);

    let custom = parse_gui_args([
        "fastocr-gui",
        "--open",
        "out/results.json",
        "--rules",
        "my.yaml",
        "--assets",
        "assets",
        "--font",
        "malgun.ttf",
        "--logs",
        "custom-logs",
        "--help",
    ])
    .unwrap();
    assert_eq!(custom.open_path, Some(PathBuf::from("out/results.json")));
    assert_eq!(custom.rules_path, PathBuf::from("my.yaml"));
    assert_eq!(custom.assets_dir, PathBuf::from("assets"));
    assert_eq!(custom.font_path, Some(PathBuf::from("malgun.ttf")));
    assert_eq!(custom.log_dir, Some(PathBuf::from("custom-logs")));
    assert!(custom.show_help);

    assert!(parse_gui_args(["fastocr-gui", "--bogus"]).is_err());
    assert!(parse_gui_args(["fastocr-gui", "--open"]).is_err());
}

#[test]
fn session_editing_hit_test_batch_confirm_yaml_reload_and_export_roundtrip() {
    let dir = fresh_temp_dir("roundtrip");
    let tiff_path = dir.join("sample.tif");
    write_two_page_tiff(&tiff_path);

    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path.clone(), &rules, &MockEngine::new())
            .unwrap();

    assert!(session.has_clean_base_images);
    assert_eq!(
        session.available_gauges,
        vec!["R.G", "C.G", "3차원", "V.C", "M.M", "줄자"]
    );
    let counts = session.summary_counts();
    assert_eq!(counts.total, 4);
    assert_eq!(counts.auto, 3);
    assert_eq!(counts.needs_review, 1);
    assert_eq!(counts.confirmed, 0);

    // Overlap hit test prefers smaller box (#3 inside #1).
    assert_eq!(session.hit_test_item(0, 120.0, 115.0), Some(3));
    // Margin hit test within 6px hits #2.
    assert_eq!(session.hit_test_item(0, 296.0, 125.0), Some(2));
    assert_eq!(session.hit_test_item(0, 750.0, 550.0), None);

    // Filter checks
    session.filter = StatusFilter::NeedsReview;
    assert_eq!(session.visible_items(0).len(), 1);
    assert_eq!(session.visible_items(0)[0].id, 2);
    session.filter = StatusFilter::All;

    // Manual override + Confirm + Note on item #1 (R12 -> CUSTOM-R), confirm #2 (NeedsReview -> Confirmed).
    assert!(session.set_item_gauge(0, 1, Some("  CUSTOM-R ".to_owned())));
    assert!(session.set_item_status(0, 1, InspectionStatus::Confirmed));
    assert!(session.set_item_note(0, 1, Some("특수 노즐 R 게이지".to_owned())));
    assert!(session.dirty);

    // Reset item #3 temporarily test
    assert!(session.set_item_gauge(0, 3, Some("M.M".to_owned())));
    assert!(session.reset_item_to_auto(0, 3));
    assert_eq!(
        session.document.pages[0].items[2].gauge.as_deref(),
        Some("V.C")
    );
    assert!(!session.document.pages[0].items[2].manual_override);

    // Batch confirm current page Auto promotes ONLY Auto items (#3), leaves NeedsReview (#2) untouched.
    assert_eq!(session.confirm_current_page_auto(), 1);
    assert_eq!(
        session.document.pages[0].items[1].status,
        InspectionStatus::NeedsReview
    );
    assert_eq!(
        session.document.pages[0].items[2].status,
        InspectionStatus::Confirmed
    );

    // Reload modified YAML: unconfirmed page-2 Angle changes to 3D-CUSTOM; page-1 Confirmed/override stay preserved!
    let custom_yaml = fs::read_to_string(&rules_path)
        .unwrap()
        .replace("gauge: 3차원", "gauge: 3D-CUSTOM");
    let custom_yaml_path = dir.join("custom_rules.yaml");
    fs::write(&custom_yaml_path, custom_yaml).unwrap();
    let custom_rules =
        RuleEngine::from_yaml_str(&fs::read_to_string(&custom_yaml_path).unwrap()).unwrap();
    let reeval = session.reload_rules(custom_yaml_path.clone(), &custom_rules);
    assert_eq!(reeval.preserved_items, 2); // page 1 items #1 and #3 (both Confirmed)
    assert_eq!(reeval.updated_items, 2); // page 1 #2 and page 2 #1
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("CUSTOM-R")
    );
    assert_eq!(
        session.document.pages[1].items[0].gauge.as_deref(),
        Some("3D-CUSTOM")
    );
    assert!(session.available_gauges.contains(&"3D-CUSTOM".to_owned()));

    // Confirm remaining Auto item on page 2 (leaves page-1 NeedsReview #2 unconfirmed).
    assert_eq!(session.confirm_all_auto(), 1);
    assert_eq!(
        session.document.pages[1].items[0].status,
        InspectionStatus::Confirmed
    );
    assert_eq!(
        session.document.pages[0].items[1].status,
        InspectionStatus::NeedsReview
    );

    // Export updated PNG + CSV + JSON
    let out_dir = dir.join("exported");
    let font = load_test_font();
    let summary = session.export_to_dir(&out_dir, &font, false).unwrap();
    assert_eq!(summary.pages, 2);
    assert_eq!(summary.total_items, 4);
    assert_eq!(summary.confirmed_items, 3);
    assert!(!session.dirty);

    // Overwrite protection refuses non-empty out_dir without force
    assert!(session.export_to_dir(&out_dir, &font, false).is_err());

    // Rendered page 1 must have V.C and CUSTOM-R per-gauge colored pixels
    let p1_img = image::open(out_dir.join("page-0001.png"))
        .unwrap()
        .into_rgb8();
    let vc_rgb = gauge_rgb(Some("V.C"));
    let custom_rgb = gauge_rgb(Some("CUSTOM-R"));
    let vc_px = p1_img.pixels().filter(|p| p.0 == vc_rgb).count();
    let custom_px = p1_img.pixels().filter(|p| p.0 == custom_rgb).count();
    assert!(
        vc_px > 200 && custom_px > 200,
        "expected V.C ({vc_px}) and CUSTOM-R ({custom_px}) colored pixels"
    );

    let csv_text = fs::read_to_string(out_dir.join("results.csv")).unwrap();
    assert!(csv_text.contains("CUSTOM-R"));
    assert!(csv_text.contains("3D-CUSTOM"));
    assert!(csv_text.contains("Confirmed"));

    // Reload from results.json restores clean TIFF base and preserves inspector edits
    let reloaded = ReviewSession::from_results_json(
        &out_dir.join("results.json"),
        custom_yaml_path,
        &custom_rules,
    )
    .unwrap();
    assert!(reloaded.has_clean_base_images);
    assert_eq!(
        reloaded.document.pages[0].items[0]
            .inspector_note
            .as_deref(),
        Some("특수 노즐 R 게이지")
    );
    assert_eq!(
        reloaded.document.pages[0].items[0].gauge.as_deref(),
        Some("CUSTOM-R")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn portable_defaults_positional_open_and_workflow_helpers() {
    let dir = fresh_temp_dir("portable");
    let exe_dir = dir.join("portable_root");
    fs::create_dir_all(exe_dir.join("config")).unwrap();
    fs::create_dir_all(exe_dir.join("assets")).unwrap();
    let rules_file = exe_dir.join("config/gauge_rules.yaml");
    fs::copy(repo_rules_path(), &rules_file).unwrap();

    // Positional path supports Explorer drag-and-drop and resolves sibling config/assets.
    let parsed =
        parse_gui_args_with_exe_dir(["MetroMark-AI.exe", "drawing.tif"], Some(&exe_dir)).unwrap();
    assert_eq!(parsed.open_path, Some(PathBuf::from("drawing.tif")));
    assert_eq!(parsed.rules_path, rules_file);
    assert_eq!(parsed.assets_dir, exe_dir.join("assets"));

    // Reject duplicate open path (flag + positional).
    assert!(
        parse_gui_args_with_exe_dir(
            ["MetroMark-AI.exe", "--open", "a.tif", "b.tif"],
            Some(&exe_dir),
        )
        .is_err()
    );

    // Build icon check: valid 64x64 RGBA buffer with non-transparent pixels.
    let icon = build_app_icon();
    assert_eq!((icon.width, icon.height), (64, 64));
    assert_eq!(icon.rgba.len(), 64 * 64 * 4);
    assert!(icon.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 200));

    // Korean reason formatter produces concise Korean explanations.
    assert!(
        format_reason_korean(&DecisionReason::Parse(ReviewReason::LowDetectionConfidence))
            .contains("검출 신뢰도")
    );
    assert!(format_reason_korean(&DecisionReason::ConflictingGeneralTolerance).contains("충돌"));

    // Multi-page OCR progress, search filter, page_counts, and cross-page next_needs_review.
    let tiff_path = dir.join("two.tif");
    write_two_page_tiff(&tiff_path);
    let rules = RuleEngine::from_yaml_file(&rules_file).unwrap();
    let mut visited = Vec::new();
    let mut session = ReviewSession::from_tiff_with_progress(
        &tiff_path,
        rules_file,
        &rules,
        &MockEngine::new(),
        |p| visited.push(p),
    )
    .unwrap();
    assert_eq!(visited, vec![1, 2]);
    assert_eq!(session.page_counts(0).needs_review, 1);
    assert_eq!(session.page_counts(1).total, 1);

    // Search query filters by raw text, gauge, and #id.
    assert_eq!(session.visible_items_filtered(0, "m10").len(), 1);
    assert_eq!(session.visible_items_filtered(0, "r.g").len(), 1);
    assert_eq!(session.visible_items_filtered(0, "#3").len(), 1);
    assert!(session.visible_items_filtered(0, "no-such-item").is_empty());

    // Mark page 2 item as NeedsReview and verify cross-page next_needs_review wrap-around.
    assert!(session.set_item_status(1, 1, InspectionStatus::NeedsReview));
    session.current_page_idx = 0;
    session.selected_item_id = Some(2);
    assert_eq!(session.next_needs_review(), Some((1, 1)));
    session.current_page_idx = 1;
    session.selected_item_id = Some(1);
    assert_eq!(session.next_needs_review(), Some((0, 2)));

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
fn session_opens_png_and_pdf_and_roundtrips_results_json() {
    let dir = fresh_temp_dir("png-pdf-gui");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let font = load_test_font();

    let png_path = dir.join("single.png");
    let png = RgbImage::from_pixel(600, 400, image::Rgb([255, 255, 255]));
    png.save(&png_path).unwrap();
    let mut png_session =
        ReviewSession::from_tiff(&png_path, rules_path.clone(), &rules, &MockEngine::new())
            .unwrap();
    assert_eq!(png_session.raw_pages.len(), 1);
    assert!(png_session.has_clean_base_images);
    let png_out = dir.join("png_out");
    png_session.export_to_dir(&png_out, &font, false).unwrap();
    let reopened_png =
        ReviewSession::from_results_json(&png_out.join("results.json"), rules_path.clone(), &rules)
            .unwrap();
    assert!(reopened_png.has_clean_base_images);

    #[cfg(windows)]
    {
        let pdf_path = dir.join("multi.pdf");
        fs::write(&pdf_path, minimal_two_page_pdf()).unwrap();
        let mut visited = Vec::new();
        let mut pdf_session = ReviewSession::from_tiff_with_progress(
            &pdf_path,
            rules_path.clone(),
            &rules,
            &MockEngine::new(),
            |p| visited.push(p),
        )
        .unwrap();
        assert_eq!(visited, vec![1, 2]);
        assert_eq!(pdf_session.raw_pages.len(), 2);
        let pdf_out = dir.join("pdf_out");
        pdf_session.export_to_dir(&pdf_out, &font, false).unwrap();
        let reopened_pdf =
            ReviewSession::from_results_json(&pdf_out.join("results.json"), rules_path, &rules)
                .unwrap();
        assert_eq!(reopened_pdf.raw_pages.len(), 2);
        assert!(reopened_pdf.has_clean_base_images);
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
fn session_handles_password_protected_pdf() {
    let dir = fresh_temp_dir("gui-enc-pdf");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let pdf_path = dir.join("locked.pdf");
    fs::write(&pdf_path, minimal_encrypted_pdf("fastocr-pass")).unwrap();

    let missing_err = ReviewSession::from_tiff_with_progress_and_password(
        &pdf_path,
        rules_path.clone(),
        &rules,
        &MockEngine::new(),
        None,
        |_| {},
    )
    .err()
    .expect("expected PasswordRequired without password");
    assert!(missing_err.chain().any(|c| matches!(
        c.downcast_ref::<fastocr_preprocess::DecodeError>(),
        Some(fastocr_preprocess::DecodeError::PasswordRequired)
    )));

    let wrong_err = ReviewSession::from_tiff_with_progress_and_password(
        &pdf_path,
        rules_path.clone(),
        &rules,
        &MockEngine::new(),
        Some("wrong-pw"),
        |_| {},
    )
    .err()
    .expect("expected WrongPassword with bad password");
    assert!(wrong_err.chain().any(|c| matches!(
        c.downcast_ref::<fastocr_preprocess::DecodeError>(),
        Some(fastocr_preprocess::DecodeError::WrongPassword)
    )));

    let ok_session = ReviewSession::from_tiff_with_progress_and_password(
        &pdf_path,
        rules_path,
        &rules,
        &MockEngine::new(),
        Some("fastocr-pass"),
        |_| {},
    )
    .unwrap();
    assert_eq!(ok_session.raw_pages.len(), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unmarked_open_then_page_by_page_marking_matches_pipeline() {
    let dir = fresh_temp_dir("two-step-mark");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("drawing.tiff");
    write_two_page_tiff(&tiff_path);

    let mut session =
        ReviewSession::open_unmarked_with_password(&tiff_path, rules_path.clone(), &rules, None)
            .unwrap();
    assert!(!session.is_marked);
    assert_eq!(session.raw_pages.len(), 2);
    assert!(session.selected_item_id.is_none());
    assert!(session.document.pages.iter().all(|p| p.items.is_empty()));

    let engine = MockEngine::new();
    for idx in 0..session.raw_pages.len() {
        let dpi = session.document.pages[idx].dpi;
        let marked =
            ReviewSession::recognize_page(&session.raw_pages[idx], dpi, &rules, &engine).unwrap();
        session.apply_marked_page(idx, marked);
    }
    session.is_marked = true;

    let baseline =
        ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &MockEngine::new()).unwrap();
    assert_eq!(
        session.summary_counts().total,
        baseline.summary_counts().total
    );
    assert_eq!(
        session.summary_counts().needs_review,
        baseline.summary_counts().needs_review
    );
    assert!(session.selected_item_id.is_some());

    let _ = fs::remove_dir_all(&dir);
}

struct MixedNonDimEngine;

impl OcrEngine for MixedNonDimEngine {
    fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        let texts = [
            "R12",
            "도면번호",
            "재질 SUS304",
            "SCALE 1:2",
            "2026-12-18",
            "4-Ø10",
            "Ø20H7",
            "일반공차 ±0.1",
            "100.0",
        ];
        Ok(texts
            .into_iter()
            .enumerate()
            .map(|(i, text)| Region {
                ocr_source: None,
                text: Some(text.to_owned()),
                polygon: box_poly(40.0, 40.0 + i as f32 * 40.0, 180.0, 68.0 + i as f32 * 40.0),
                detection_confidence: Some(0.96),
                recognition_confidence: Some(0.97),
            })
            .collect())
    }
}

#[test]
fn recognize_page_filters_non_dimensions_by_default_and_preserves_general_tolerance() {
    let dir = fresh_temp_dir("filter-non-dim");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("mixed.tif");
    write_two_page_tiff(&tiff_path);

    let session =
        ReviewSession::open_unmarked_with_password(&tiff_path, rules_path, &rules, None).unwrap();
    let (filtered_ann, excluded_count) = ReviewSession::recognize_page_with_filter(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &MixedNonDimEngine,
        true,
    )
    .unwrap();

    assert_eq!(excluded_count, 4);
    assert_eq!(filtered_ann.items.len(), 5);
    assert_eq!(
        filtered_ann.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
    let kept_texts: Vec<&str> = filtered_ann
        .items
        .iter()
        .filter_map(|i| i.raw_text.as_deref())
        .collect();
    assert_eq!(
        kept_texts,
        vec!["R12", "4-Ø10", "Ø20H7", "일반공차 ±0.1", "100.0"]
    );
    // Page general tolerance (±0.1) still applies to "100.0" -> M.M / V.C bucket (V.C).
    assert_eq!(filtered_ann.items[4].gauge.as_deref(), Some("V.C"));

    let (unfiltered_ann, un_excluded) = ReviewSession::recognize_page_with_filter(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &MixedNonDimEngine,
        false,
    )
    .unwrap();
    assert_eq!(un_excluded, 0);
    assert_eq!(unfiltered_ann.items.len(), 9);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recognize_page_streaming_emits_live_batches_matching_final_ids_and_respects_tol_rules() {
    struct StreamingMock;
    impl OcrEngine for StreamingMock {
        fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            self.recognize_streaming(image, &mut |_| {})
        }

        fn recognize_streaming(
            &self,
            _image: &RgbImage,
            on_progress: &mut dyn FnMut(OcrProgress),
        ) -> Result<Vec<Region>, OcrError> {
            let regions = vec![
                Region {
                    ocr_source: None,
                    text: Some("50".to_owned()),
                    polygon: box_poly(80.0, 80.0, 140.0, 105.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.97),
                },
                Region {
                    ocr_source: None,
                    text: Some("NOTES".to_owned()),
                    polygon: box_poly(200.0, 80.0, 290.0, 105.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.97),
                },
                Region {
                    ocr_source: None,
                    text: Some("50±5".to_owned()),
                    polygon: box_poly(80.0, 180.0, 170.0, 205.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.97),
                },
            ];
            let polygons = regions.iter().map(|r| r.polygon.clone()).collect();
            on_progress(OcrProgress::Detected {
                polygons,
                chunk_size: 2,
            });
            on_progress(OcrProgress::Batch {
                regions: regions[0..2].to_vec(),
                processed: 2,
                total: 3,
            });
            on_progress(OcrProgress::Batch {
                regions: regions[2..3].to_vec(),
                processed: 3,
                total: 3,
            });
            Ok(regions)
        }
    }

    let dir = fresh_temp_dir("stream-eval");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("stream.tif");
    write_two_page_tiff(&tiff_path);

    let session =
        ReviewSession::open_unmarked_with_password(&tiff_path, rules_path, &rules, None).unwrap();

    let mut updates = Vec::new();
    let (final_1mm, _) = ReviewSession::recognize_page_streaming(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &StreamingMock,
        true,
        Some(1.0),
        |_| {},
    )
    .unwrap();
    // ±1.0 stays V.C (줄자 only triggers at ±2.0).
    assert_eq!(final_1mm.items[0].gauge.as_deref(), Some("V.C"));

    let (final_ann, filtered_out) = ReviewSession::recognize_page_streaming(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &StreamingMock,
        true,
        Some(2.0),
        |u| updates.push(u),
    )
    .unwrap();

    assert_eq!(filtered_out, 1);
    assert_eq!(final_ann.items.len(), 2);
    // "50" has no individual tolerance -> user override ±2.0 maps to 줄자; "50±5" has explicit tol -> not 줄자 (V.C).
    assert_eq!(final_ann.items[0].gauge.as_deref(), Some("줄자"));
    assert_eq!(final_ann.items[1].gauge.as_deref(), Some("V.C"));

    assert_eq!(updates.len(), 3);
    assert!(matches!(
        &updates[0],
        PageStreamUpdate::Detected { polygons, chunk_size: 2 } if polygons.len() == 3
    ));
    let streamed_ids: Vec<usize> = updates
        .iter()
        .filter_map(|u| match u {
            PageStreamUpdate::LiveBatch { new_items, .. } => Some(new_items),
            _ => None,
        })
        .flatten()
        .map(|it| it.id)
        .collect();
    assert_eq!(streamed_ids, vec![1, 2]);
    assert_eq!(
        streamed_ids,
        final_ann.items.iter().map(|i| i.id).collect::<Vec<_>>()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn streaming_incremental_analysis_matches_full_pass_across_chunk_interactions() {
    struct ChunkedInteractionMock;
    impl OcrEngine for ChunkedInteractionMock {
        fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            self.recognize_streaming(image, &mut |_| {})
        }

        fn recognize_streaming(
            &self,
            _image: &RgbImage,
            on_progress: &mut dyn FnMut(OcrProgress),
        ) -> Result<Vec<Region>, OcrError> {
            let regions = vec![
                Region {
                    ocr_source: None,
                    text: Some("0.03".to_owned()),
                    polygon: box_poly(138.0, 66.0, 231.0, 115.0),
                    detection_confidence: Some(0.94),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("1".to_owned()),
                    polygon: box_poly(68.0, 68.0, 110.0, 107.0),
                    detection_confidence: Some(0.58),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("⌖".to_owned()),
                    polygon: box_poly(300.0, 100.0, 340.0, 130.0),
                    detection_confidence: Some(0.94),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("0.05".to_owned()),
                    polygon: box_poly(350.0, 100.0, 440.0, 130.0),
                    detection_confidence: Some(0.94),
                    recognition_confidence: Some(0.99),
                },
            ];
            let polygons = regions.iter().map(|r| r.polygon.clone()).collect();
            on_progress(OcrProgress::Detected {
                polygons,
                chunk_size: 1,
            });
            for (idx, region) in regions.iter().enumerate() {
                on_progress(OcrProgress::Batch {
                    regions: vec![region.clone()],
                    processed: idx + 1,
                    total: regions.len(),
                });
            }
            Ok(regions)
        }
    }

    let dir = fresh_temp_dir("stream-interaction");
    let tiff_path = dir.join("stream-interaction.tif");
    let w = 700u32;
    let h = 320u32;
    let mut rgb = vec![255u8; (w * h * 3) as usize];
    let mut paint_dark = |x0: u32, y0: u32, x1: u32, y1: u32| {
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                let idx = ((y * w + x) * 3) as usize;
                rgb[idx] = 15;
                rgb[idx + 1] = 15;
                rgb[idx + 2] = 15;
            }
        }
    };
    // Closed frame around "0.03" plus an inked symbol compartment on its left.
    paint_dark(125, 55, 249, 58);
    paint_dark(125, 125, 249, 128);
    paint_dark(125, 55, 128, 128);
    paint_dark(246, 55, 249, 128);
    paint_dark(55, 55, 125, 58);
    paint_dark(55, 125, 125, 128);
    paint_dark(55, 55, 58, 128);
    paint_dark(70, 90, 106, 94);
    {
        let file = File::create(&tiff_path).unwrap();
        let mut encoder = TiffEncoder::new(file).unwrap();
        encoder.write_image::<colortype::RGB8>(w, h, &rgb).unwrap();
    }

    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let session =
        ReviewSession::open_unmarked_with_password(&tiff_path, rules_path, &rules, None).unwrap();

    let mut live_items = Vec::new();
    let (final_ann, _) = ReviewSession::recognize_page_streaming(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &ChunkedInteractionMock,
        false,
        None,
        |upd| {
            if let PageStreamUpdate::LiveBatch { new_items, .. } = upd {
                live_items.extend(new_items);
            }
        },
    )
    .unwrap();

    // "1" (low-confidence glyph inside the symbol cell) is marked symbol-only by the earlier
    // "0.03" candidate; "0.05" is promoted using the "⌖" compartment from the previous chunk.
    let live_summary: Vec<(usize, Option<&str>, Kind)> = live_items
        .iter()
        .map(|i| (i.id, i.raw_text.as_deref(), i.kind))
        .collect();
    let final_summary: Vec<(usize, Option<&str>, Kind)> = final_ann
        .items
        .iter()
        .map(|i| (i.id, i.raw_text.as_deref(), i.kind))
        .collect();
    assert_eq!(
        final_summary,
        vec![
            (1, Some("0.03"), Kind::GdtFrame),
            (2, Some("⌖"), final_ann.items[1].kind),
            (3, Some("0.05"), Kind::GdtFrame),
        ]
    );
    assert_eq!(live_summary, final_summary);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_selection_toggle_marquee_set_and_delete_items() {
    let dir = fresh_temp_dir("multi-del");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("multi.tif");
    write_two_page_tiff(&tiff_path);

    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &MockEngine::new()).unwrap();
    assert_eq!(session.selected_count(), 1);
    assert_eq!(session.selected_ids_sorted(), vec![1]);

    // Ctrl+Click toggle adds #2 and removes #1 when toggled again.
    session.toggle_item_selection(2);
    assert_eq!(session.selected_ids_sorted(), vec![1, 2]);
    assert!(session.is_item_selected(1));
    assert!(session.is_item_selected(2));

    session.toggle_item_selection(1);
    assert_eq!(session.selected_ids_sorted(), vec![2]);
    assert_eq!(session.selected_item_id, Some(2));

    // Marquee replace & additive
    session.set_selected_items([1, 3], false);
    assert_eq!(session.selected_ids_sorted(), vec![1, 3]);
    session.set_selected_items([2], true);
    assert_eq!(session.selected_ids_sorted(), vec![1, 2, 3]);

    // Delete #1 and #3 -> #2 stays with original ID = 2, dirty = true, selection cleaned up.
    assert!(!session.dirty);
    let removed = session.delete_items(0, &[1, 3, 999]);
    assert_eq!(removed, 2);
    assert!(session.dirty);
    let remaining_ids: Vec<usize> = session.document.pages[0]
        .items
        .iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(remaining_ids, vec![2]);
    assert_eq!(session.selected_ids_sorted(), vec![2]);
    assert_eq!(session.selected_item_id, Some(2));

    session.clear_selection();
    assert_eq!(session.selected_count(), 0);
    assert_eq!(session.selected_item_id, None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_manual_item_from_bbox_handles_manual_ocr_override_and_id_allocation() {
    struct SingleCropMock {
        text: &'static str,
        conf: f32,
    }

    impl OcrEngine for SingleCropMock {
        fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            Ok(vec![Region {
                ocr_source: None,
                text: Some(self.text.to_owned()),
                polygon: box_poly(0.0, 0.0, 40.0, 20.0),
                detection_confidence: Some(1.0),
                recognition_confidence: Some(self.conf),
            }])
        }
    }

    let dir = fresh_temp_dir("manual-add");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("manual.tif");
    write_two_page_tiff(&tiff_path);

    let mut session =
        ReviewSession::open_unmarked_with_password(&tiff_path, rules_path, &rules, None).unwrap();
    assert!(!session.is_marked);
    assert!(!session.dirty);

    // 1. Degenerate / out-of-bounds boxes return None without mutating session.
    assert!(
        session
            .add_manual_item_from_bbox(0, (10.0, 10.0, 12.0, 12.0), Some(&rules), None, None)
            .is_none()
    );
    assert!(
        session
            .add_manual_item_from_bbox(0, (900.0, 10.0, 980.0, 40.0), Some(&rules), None, None)
            .is_none()
    );
    assert!(!session.is_marked);

    // 2. Manual bbox without OCR engine -> unassigned NeedsReview with manual_override=true, selected.
    let manual = session
        .add_manual_item_from_bbox(0, (20.0, 30.0, 120.0, 70.0), Some(&rules), None, None)
        .unwrap();
    assert_eq!(manual.item_id, 1);
    assert_eq!(manual.recognized_text, None);
    assert_eq!(manual.assigned_gauge, None);
    assert!(session.is_marked);
    assert!(session.dirty);
    assert_eq!(session.selected_item_id, Some(1));
    assert!(session.selected_item().unwrap().manual_override);
    assert_eq!(
        session.selected_item().unwrap().status,
        InspectionStatus::NeedsReview
    );

    // 3. With OCR engine returning "Ø12.5 ±0.02" -> Auto M.M.
    let mic_mock = SingleCropMock {
        text: "Ø12.5 ±0.02",
        conf: 0.97,
    };
    let auto_item = session
        .add_manual_item_from_bbox(
            0,
            (150.0, 80.0, 260.0, 120.0),
            Some(&rules),
            Some(&mic_mock),
            None,
        )
        .unwrap();
    assert_eq!(auto_item.item_id, 2);
    assert_eq!(auto_item.recognized_text.as_deref(), Some("Ø12.5 ±0.02"));
    assert_eq!(auto_item.assigned_gauge.as_deref(), Some("M.M"));
    assert_eq!(
        session.selected_item().unwrap().status,
        InspectionStatus::Auto
    );

    // 4. Plain dimension "50" respects general_tolerance_override (±1.0 -> V.C, ±2.0 -> 줄자), and after deleting #1 ID allocates max+1 = 3.
    assert_eq!(session.delete_items(0, &[1]), 1);
    let tol_mock = SingleCropMock {
        text: "50",
        conf: 0.95,
    };
    let vc_item = session
        .add_manual_item_from_bbox(
            0,
            (300.0, 100.0, 360.0, 130.0),
            Some(&rules),
            Some(&tol_mock),
            Some(1.0),
        )
        .unwrap();
    assert_eq!(vc_item.item_id, 3);
    assert_eq!(vc_item.assigned_gauge.as_deref(), Some("V.C"));

    let tape_item = session
        .add_manual_item_from_bbox(
            0,
            (400.0, 100.0, 460.0, 130.0),
            Some(&rules),
            Some(&tol_mock),
            Some(2.0),
        )
        .unwrap();
    assert_eq!(tape_item.item_id, 4);
    assert_eq!(tape_item.assigned_gauge.as_deref(), Some("줄자"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn streaming_page_assigns_cmm_to_gdt_and_excludes_notes_zone_numbers() {
    struct GdtAndNotesMock;

    impl OcrEngine for GdtAndNotesMock {
        fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            Ok(vec![
                Region {
                    ocr_source: None,
                    text: Some("Ø0.1M".to_owned()),
                    polygon: box_poly(120.0, 80.0, 220.0, 110.0),
                    detection_confidence: Some(0.86),
                    recognition_confidence: Some(0.90),
                },
                Region {
                    ocr_source: None,
                    text: Some("2xM8 관통".to_owned()),
                    polygon: box_poly(300.0, 80.0, 420.0, 108.0),
                    detection_confidence: Some(0.89),
                    recognition_confidence: Some(0.90),
                },
                Region {
                    ocr_source: None,
                    text: Some("φ0.3".to_owned()),
                    polygon: box_poly(305.0, 106.0, 415.0, 136.0),
                    detection_confidence: Some(0.85),
                    recognition_confidence: Some(0.85),
                },
                Region {
                    ocr_source: None,
                    text: Some("00.4".to_owned()),
                    polygon: box_poly(120.0, 200.0, 220.0, 230.0),
                    detection_confidence: Some(0.88),
                    recognition_confidence: Some(0.95),
                },
                Region {
                    ocr_source: None,
                    text: Some("주기".to_owned()),
                    polygon: box_poly(600.0, 250.0, 660.0, 275.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("1".to_owned()),
                    polygon: box_poly(610.0, 300.0, 625.0, 322.0),
                    detection_confidence: Some(0.90),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("2".to_owned()),
                    polygon: box_poly(610.0, 330.0, 625.0, 352.0),
                    detection_confidence: Some(0.90),
                    recognition_confidence: Some(0.99),
                },
                Region {
                    ocr_source: None,
                    text: Some("50.0".to_owned()),
                    polygon: box_poly(150.0, 350.0, 220.0, 380.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.99),
                },
            ])
        }
    }

    let dir = fresh_temp_dir("gdt-notes");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("gdt_notes.tif");
    write_two_page_tiff(&tiff_path);

    let session =
        ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &GdtAndNotesMock).unwrap();
    let items = &session.document.pages[0].items;
    let kept_texts: Vec<&str> = items
        .iter()
        .filter_map(|it| it.raw_text.as_deref())
        .collect();
    assert!(!kept_texts.contains(&"1"));
    assert!(!kept_texts.contains(&"2"));
    assert!(!kept_texts.contains(&"주기"));

    for gdt in ["Ø0.1M", "φ0.3", "00.4"] {
        let found = items
            .iter()
            .find(|it| it.raw_text.as_deref() == Some(gdt))
            .unwrap_or_else(|| panic!("expected GD&T item '{gdt}' to remain"));
        assert_eq!(found.kind, fastocr_parse::Kind::GdtFrame);
        assert_eq!(found.gauge.as_deref(), Some("3차원"));
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unconfirm_item_reverts_confirmed_status_while_preserving_gauge() {
    let dir = fresh_temp_dir("unconfirm");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("unconfirm.tif");
    write_two_page_tiff(&tiff_path);

    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &MockEngine::new()).unwrap();

    // Item #1 ("R12", Auto, gauge=R.G) -> change gauge to 3차원, Confirm -> Unconfirm
    assert!(session.set_item_gauge(0, 1, Some("3차원".to_owned())));
    assert!(session.set_item_status(0, 1, InspectionStatus::Confirmed));
    assert!(!session.unconfirm_item(0, 999));
    assert!(session.unconfirm_item(0, 1));
    assert!(!session.unconfirm_item(0, 1)); // already reverted
    let it1 = &session.document.pages[0].items[0];
    assert_eq!(it1.status, InspectionStatus::NeedsReview);
    assert_eq!(it1.gauge.as_deref(), Some("3차원"));
    assert!(it1.manual_override);

    // Item #2 has review_reasons -> Confirm -> Unconfirm reverts to NeedsReview
    assert!(session.set_item_status(0, 2, InspectionStatus::Confirmed));
    assert!(session.unconfirm_item(0, 2));
    assert_eq!(
        session.document.pages[0].items[1].status,
        InspectionStatus::NeedsReview
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn boxed_critical_dimension_stays_vc_on_2mm_initial_and_live_reload() {
    struct BoxedVsPlainMock;

    impl OcrEngine for BoxedVsPlainMock {
        fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            Ok(vec![
                Region {
                    ocr_source: None,
                    text: Some("310.0".to_owned()),
                    polygon: box_poly(92.0, 92.0, 248.0, 163.0),
                    detection_confidence: Some(0.96),
                    recognition_confidence: Some(0.98),
                },
                Region {
                    ocr_source: None,
                    text: Some("967.0".to_owned()),
                    polygon: box_poly(320.0, 95.0, 460.0, 155.0),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.97),
                },
            ])
        }
    }

    let dir = fresh_temp_dir("boxed-2mm");
    let tiff_path = dir.join("boxed.tif");
    let w = 640u32;
    let h = 320u32;
    let mut rgb = vec![255u8; (w * h * 3) as usize];
    let mut paint_dark = |x0: u32, y0: u32, x1: u32, y1: u32| {
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                let idx = ((y * w + x) * 3) as usize;
                rgb[idx] = 15;
                rgb[idx + 1] = 15;
                rgb[idx + 2] = 15;
            }
        }
    };
    // Crisp closed rectangular frame around (100, 100)-(240, 155)
    paint_dark(100, 100, 240, 103);
    paint_dark(100, 152, 240, 155);
    paint_dark(100, 100, 103, 155);
    paint_dark(237, 100, 240, 155);
    // Single bottom dimension line only under plain "967.0"
    paint_dark(320, 152, 460, 155);

    {
        let file = File::create(&tiff_path).unwrap();
        let mut encoder = TiffEncoder::new(file).unwrap();
        encoder.write_image::<colortype::RGB8>(w, h, &rgb).unwrap();
    }

    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();

    // 1. Default ±0.5: both items get V.C (0 줄자).
    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path.clone(), &rules, &BoxedVsPlainMock)
            .unwrap();
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("V.C")
    );
    assert_eq!(
        session.document.pages[0].items[1].gauge.as_deref(),
        Some("V.C")
    );

    // 2. Live 공통공차 ±2.0 toggle: boxed 310.0 stays V.C while unboxed 967.0 becomes 줄자.
    session.reload_rules_with_general_tolerance(rules_path.clone(), &rules, Some(2.0));
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("V.C")
    );
    assert_eq!(
        session.document.pages[0].items[1].gauge.as_deref(),
        Some("줄자")
    );

    // 3. Switching back to ±0.5 returns 967.0 to V.C.
    session.reload_rules_with_general_tolerance(rules_path.clone(), &rules, Some(0.5));
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("V.C")
    );
    assert_eq!(
        session.document.pages[0].items[1].gauge.as_deref(),
        Some("V.C")
    );

    // 4. Initial streaming pass with ±2.0 assigns V.C to boxed 310.0 and 줄자 to unboxed 967.0.
    let mut streamed_gauges = Vec::new();
    let (stream_ann, _) = ReviewSession::recognize_page_streaming(
        &session.raw_pages[0],
        session.document.pages[0].dpi,
        &rules,
        &BoxedVsPlainMock,
        true,
        Some(2.0),
        |upd| {
            if let PageStreamUpdate::LiveBatch { new_items, .. } = upd {
                for it in new_items {
                    streamed_gauges.push(it.gauge);
                }
            }
        },
    )
    .unwrap();
    assert_eq!(
        streamed_gauges,
        vec![Some("V.C".to_owned()), Some("줄자".to_owned())]
    );
    assert_eq!(stream_ann.items[0].gauge.as_deref(), Some("V.C"));
    assert_eq!(stream_ann.items[1].gauge.as_deref(), Some("줄자"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn undo_rolls_back_deletes_multi_edits_manual_add_and_respects_cap() {
    let dir = fresh_temp_dir("undo-stack");
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let tiff_path = dir.join("undo.tif");
    write_two_page_tiff(&tiff_path);

    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path, &rules, &MockEngine::new()).unwrap();
    assert!(!session.can_undo());
    assert_eq!(session.undo_len(), 0);
    assert_eq!(session.undo(), None);
    assert!(!session.dirty);

    // 1. Delete #1 and #3 (after multi-select) -> undo restores order, selection, and dirty=false.
    session.set_selected_items([1, 3], false);
    assert_eq!(session.delete_items(0, &[1, 3]), 2);
    assert_eq!(session.undo_len(), 1);
    assert!(session.dirty);
    assert_eq!(
        session.document.pages[0]
            .items
            .iter()
            .map(|it| it.id)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert!(session.undo().is_some());
    assert_eq!(session.undo_len(), 0);
    assert!(!session.dirty);
    assert_eq!(
        session.document.pages[0]
            .items
            .iter()
            .map(|it| it.id)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(session.selected_ids_sorted(), vec![1, 3]);

    // 2. Batch gauge change creates 1 undo entry; undo restores original gauges for both items.
    assert_eq!(
        session.set_items_gauge(0, &[1, 3], Some("M.M".to_owned())),
        2
    );
    assert_eq!(session.undo_len(), 1);
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("M.M")
    );
    assert_eq!(
        session.document.pages[0].items[2].gauge.as_deref(),
        Some("M.M")
    );
    assert!(session.undo().is_some());
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("R.G")
    );
    assert_eq!(
        session.document.pages[0].items[2].gauge.as_deref(),
        Some("V.C")
    );

    // 3. Batch confirm + batch unconfirm each create 1 undo step and roll back cleanly.
    assert_eq!(
        session.set_items_status(0, &[1, 3], InspectionStatus::Confirmed),
        2
    );
    assert_eq!(session.undo_len(), 1);
    assert_eq!(session.unconfirm_items(0, &[1, 3]), 2);
    assert_eq!(session.undo_len(), 2);
    assert!(session.undo().is_some());
    assert_eq!(
        session.document.pages[0].items[0].status,
        InspectionStatus::Confirmed
    );
    assert_eq!(
        session.document.pages[0].items[2].status,
        InspectionStatus::Confirmed
    );
    assert!(session.undo().is_some());
    assert_eq!(
        session.document.pages[0].items[0].status,
        InspectionStatus::Auto
    );
    assert_eq!(
        session.document.pages[0].items[2].status,
        InspectionStatus::Auto
    );

    // 4. Manual add pushes 1 undo entry; undo removes added item cleanly.
    let added = session
        .add_manual_item_from_bbox(0, (400.0, 200.0, 460.0, 230.0), None, None, None)
        .unwrap();
    assert_eq!(added.item_id, 4);
    assert_eq!(session.document.pages[0].items.len(), 4);
    assert!(session.undo().is_some());
    assert_eq!(session.document.pages[0].items.len(), 3);

    // 5. No-ops must NOT push redundant undo entries.
    let before = session.undo_len();
    assert_eq!(session.delete_items(0, &[999]), 0);
    assert_eq!(session.set_items_gauge(0, &[1], Some("R.G".to_owned())), 0);
    assert_eq!(session.unconfirm_items(0, &[1]), 0);
    assert_eq!(session.undo_len(), before);

    // 6. Undo history is capped at 64 entries.
    session.clear_undo_history();
    for idx in 0..70usize {
        let g = if idx % 2 == 0 { "M.M" } else { "줄자" };
        assert_eq!(session.set_items_gauge(0, &[1], Some(g.to_owned())), 1);
    }
    assert_eq!(session.undo_len(), 64);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn learning_is_advisory_in_streaming_and_reload() {
    struct LearningMockEngine;
    impl OcrEngine for LearningMockEngine {
        fn recognize(&self, _image: &RgbImage) -> Result<Vec<Region>, OcrError> {
            Ok(vec![
                Region {
                    ocr_source: None,
                    polygon: box_poly(40.0, 40.0, 140.0, 70.0),
                    text: Some("50.0".to_owned()),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.96),
                },
                Region {
                    ocr_source: None,
                    polygon: box_poly(40.0, 120.0, 140.0, 150.0),
                    text: Some("M10×1.5".to_owned()),
                    detection_confidence: Some(0.95),
                    recognition_confidence: Some(0.96),
                },
            ])
        }
    }

    let dir = fresh_temp_dir("gui-learning-loop");
    let tiff_path = dir.join("drawing.tif");
    write_two_page_tiff(&tiff_path);
    let rules_path = repo_rules_path();
    let rules = RuleEngine::from_yaml_file(&rules_path).unwrap();
    let engine = LearningMockEngine;

    // Baseline session without learning: 50 -> V.C, M10×1.5 -> V.C.
    let mut session =
        ReviewSession::from_tiff(&tiff_path, rules_path.clone(), &rules, &engine).unwrap();
    assert_eq!(
        session.document.pages[0].items[0].gauge.as_deref(),
        Some("V.C")
    );
    assert_eq!(
        session.document.pages[0].items[1].gauge.as_deref(),
        Some("V.C")
    );

    session.set_item_status(0, 2, InspectionStatus::Confirmed);
    let mut store = LearningStore::default();
    store.config.enabled = true;
    for id in 1..=3 {
        assert!(store.record_sample(FeedbackSample {
            source_id: format!("{id:064x}"),
            timestamp_ms: id,
            normalized_text: Some("50.0".into()),
            kind: Kind::Length,
            nominal: Some(50.0),
            has_explicit_tolerance: false,
            applied_tolerance_plus_minus: Some(0.5),
            is_boxed_critical: false,
            base_gauge: Some("V.C".into()),
            chosen_gauge: "M.M".into(),
        }));
    }

    // 1) Reloading with learning updates all 3 unconfirmed items across 2 pages while preserving Confirmed #2 on page 1.
    let summary = session.reload_rules_with_learning(rules_path, &rules, None, Some(&store));
    assert_eq!(summary.updated_items, 3);
    assert_eq!(summary.preserved_items, 1);
    let item = &session.document.pages[0].items[0];
    assert_eq!(item.gauge.as_deref(), Some("V.C"));
    assert_eq!(item.matched_by, MatchedBy::DefaultGeneralToleranceRule);
    assert_eq!(item.status, InspectionStatus::NeedsReview);
    assert!(
        item.review_reasons
            .contains(&DecisionReason::LearningSuggestion)
    );
    assert_eq!(
        session.document.pages[0].items[1].status,
        InspectionStatus::Confirmed
    );

    let loaded_page = &session.raw_pages[0];
    let (stream_ann, _) = ReviewSession::recognize_page_streaming_with_learning(
        loaded_page,
        None,
        &rules,
        &engine,
        true,
        None,
        Some(&store),
        |_| {},
    )
    .unwrap();
    assert_eq!(stream_ann.items[0].gauge.as_deref(), Some("V.C"));
    assert_eq!(stream_ann.items[0].status, InspectionStatus::NeedsReview);
    assert_eq!(stream_ann.items[1].gauge.as_deref(), Some("V.C"));
    assert_eq!(stream_ann.items[1].status, InspectionStatus::NeedsReview);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn only_clean_individually_confirmed_edits_can_be_submitted_once() {
    let dir = fresh_temp_dir("quality-feedback");
    let path = dir.join("quality.tif");
    write_two_page_tiff(&path);
    let rules = RuleEngine::from_approved_file(repo_rules_path()).unwrap();
    let mut s =
        ReviewSession::from_tiff(&path, repo_rules_path(), &rules, &MockEngine::new()).unwrap();
    let mut store = LearningStore::default();
    store.config.enabled = true;
    assert!(s.set_item_gauge(0, 1, Some("3차원".into())));
    assert!(s.feedback_sample(0, 1, 0).is_none());
    assert!(!s.set_item_status(0, 1, InspectionStatus::Auto));
    assert_eq!(
        s.set_items_status(0, &[1, 3], InspectionStatus::Confirmed),
        0
    );
    assert!(s.set_item_status(0, 1, InspectionStatus::Confirmed));
    assert!(store.record_sample(s.feedback_sample(0, 1, 1).unwrap()));
    assert!(!store.record_sample(s.feedback_sample(0, 1, 2).unwrap()));
    assert!(s.reset_item_to_auto(0, 1));
    assert!(s.feedback_sample(0, 1, 3).is_none());
    assert!(s.set_item_status(0, 2, InspectionStatus::Confirmed));
    assert!(s.feedback_sample(0, 2, 4).is_none());
    assert_eq!(store.samples.len(), 1);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn legacy_learned_box_is_rechecked_and_mixed_edits_are_atomic() {
    let dir = fresh_temp_dir("quality-box");
    let path = dir.join("quality.tif");
    write_two_page_tiff(&path);
    let rules = RuleEngine::from_approved_file(repo_rules_path()).unwrap();
    let mut s =
        ReviewSession::from_tiff(&path, repo_rules_path(), &rules, &MockEngine::new()).unwrap();
    let item = &mut s.document.pages[0].items[2];
    item.raw_text = Some("[100.0]".into());
    item.matched_by = MatchedBy::LearnedFeedback;
    item.gauge = Some("줄자".into());
    item.auto_gauge = item.gauge.clone();
    item.status = InspectionStatus::Confirmed;
    let json = dir.join("results.json");
    let promoted = &mut s.document.pages[1].items[0];
    promoted.kind = Kind::GdtFrame;
    promoted.raw_text = Some("0.05".to_owned());
    promoted.gauge = Some("줄자".to_owned());
    promoted.auto_gauge = promoted.gauge.clone();
    s.document.write_json_file(&json).unwrap();
    let mut s = ReviewSession::from_results_json(&json, repo_rules_path(), &rules).unwrap();
    let item = &s.document.pages[0].items[2];
    assert_eq!(item.status, InspectionStatus::NeedsReview);
    assert_ne!(item.gauge.as_deref(), Some("줄자"));
    assert!(item.review_reasons.contains(&DecisionReason::BoxedCritical));
    assert_eq!(s.set_items_gauge(0, &[1, 3], Some(" 줄 자 ".into())), 0);
    assert_eq!(s.document.pages[0].items[0].gauge.as_deref(), Some("R.G"));
    assert_eq!(s.undo_len(), 0);
    assert!(!s.set_item_gauge(0, 3, Some(" 줄 자 ".into())));
    assert!(!s.set_item_status(0, 3, InspectionStatus::Auto));
    assert_eq!(
        s.set_items_status(0, &[1, 3], InspectionStatus::Confirmed),
        0
    );
    assert_eq!(s.confirm_current_page_auto(), 1);
    assert_eq!(
        s.document.pages[0].items[2].status,
        InspectionStatus::NeedsReview
    );
    // Manual 줄자 override is now permitted, requires individual confirmation, and survives reload.
    assert!(s.set_item_gauge(0, 3, Some("줄자".into())));
    assert!(s.document.pages[0].items[2].manual_override);
    assert_eq!(
        s.document.pages[0].items[2].status,
        InspectionStatus::NeedsReview
    );
    assert!(s.set_item_status(0, 3, InspectionStatus::Confirmed));
    s.reload_rules(repo_rules_path(), &rules);
    assert_eq!(s.document.pages[0].items[2].gauge.as_deref(), Some("줄자"));
    assert_eq!(
        s.document.pages[0].items[2].status,
        InspectionStatus::Confirmed
    );
    let promoted = &s.document.pages[1].items[0];
    assert_eq!(promoted.kind, Kind::GdtFrame);
    assert_eq!(promoted.gauge.as_deref(), Some("3차원"));
    assert_eq!(promoted.status, InspectionStatus::NeedsReview);
    assert!(s.set_item_gauge(0, 3, Some("M.M".into())));
    assert!(s.set_item_status(0, 3, InspectionStatus::Confirmed));
    assert!(s.feedback_sample(0, 3, 0).is_none());
    assert!(s.reset_item_to_auto(0, 3));
    assert_eq!(
        s.document.pages[0].items[2].status,
        InspectionStatus::NeedsReview
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn remove_items_in_zones_on_other_page_preserves_current_page_selection() {
    let dir = fresh_temp_dir("zone-sel");
    let path = dir.join("zone.tif");
    write_two_page_tiff(&path);
    let rules = RuleEngine::from_approved_file(repo_rules_path()).unwrap();
    let mut s =
        ReviewSession::from_tiff(&path, repo_rules_path(), &rules, &MockEngine::new()).unwrap();

    // Select items #1 and #2 on page 0. MockEngine produces item id=1 on page 1 as well.
    assert_eq!(s.current_page_idx, 0);
    s.set_selected_items([1, 2], false);
    assert_eq!(s.selected_ids_sorted(), vec![1, 2]);

    // Removing item #1 (at 200..280, 240..280) on page 1 must NOT touch selection on page 0.
    let removed = s.remove_items_in_zones(
        1,
        &[fastocr_parse::ExclusionZone {
            x0: 0.0,
            y0: 0.0,
            x1: 400.0,
            y1: 300.0,
        }],
    );
    assert_eq!(removed, 1);
    assert_eq!(s.selected_ids_sorted(), vec![1, 2]);
    assert_eq!(s.selected_item_id, Some(2));

    let _ = fs::remove_dir_all(dir);
}
