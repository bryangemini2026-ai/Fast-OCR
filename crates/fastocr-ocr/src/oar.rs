//! All oar-ocr and ONNX Runtime types stay behind this adapter.
use std::{
    collections::VecDeque,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use image::{Rgb, RgbImage, imageops};
use oar_ocr::{
    core::{
        ModelSource,
        config::{OrtExecutionProvider, OrtSessionConfig},
        inference::set_ort_environment,
    },
    models::detection::db::DetectionTiling,
    predictors::{
        Detection, TextDetectionConfig, TextDetectionPredictor, TextLineOrientationPredictor,
        TextRecognitionPredictor,
    },
    processors::{BoundingBox, LimitType, Point as OarPoint},
    utils::{BBoxCrop, get_rotate_crop_image},
};
use sha2::{Digest, Sha256};

use crate::{OcrEngine, OcrError, OcrProgress, Point, Region};

mod adaptive;
pub(crate) mod evidence;
mod precision;
use adaptive::Adaptive;
mod recovery;
mod unread;

const DET_MODEL: &str = "pp-ocrv6_small_det.onnx";
const REC_MODEL: &str = "pp-ocrv6_small_rec.onnx";
const REC_DICT: &str = "ppocrv6_dict.txt";
const KO_REC_MODEL: &str = "korean_pp-ocrv5_mobile_rec.onnx";
const KO_REC_DICT: &str = "ppocrv5_korean_dict.txt";
const ORI_MODEL: &str = "pp-lcnet_x1_0_textline_ori.onnx";
const DLL: &str = "onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll";
const DIGESTS: &str = include_str!("../assets.sha256");

/// All local model, dictionary, and runtime files required next to the portable executable or assets folder.
pub const REQUIRED_ASSET_FILES: [&str; 7] = [
    DET_MODEL,
    REC_MODEL,
    REC_DICT,
    KO_REC_MODEL,
    KO_REC_DICT,
    ORI_MODEL,
    DLL,
];

const MAX_ASSET_BYTES: u64 = 128 * 1024 * 1024;
// Keep the recognition activation buffers small. This is independent of
// the streaming chunk, which also defines the context for scan recovery.
const REC_BATCH_LIMIT: usize = 4;
const MAX_SIDE: u32 = 5760;
const WINDOW: u32 = 1280;
const OVERLAP: u32 = 256;
const STREAM_CHUNK_SIZE: usize = 32;
const ORI_BATCH_LIMIT: usize = 64;
const MAX_POSTPROCESS_CROP_PIXELS: u64 = 4_000_000;
const CROP_BORDER_PX: u32 = 4;
const MIN_UPRIGHT_CONFIDENCE: f32 = 0.88;
const MIN_PRIMARY_CONFIDENCE: f32 = 0.90;
const ORIENTATION_PENALTY_WEIGHT: f32 = 0.25;

/// A CPU detection probe allocates a full tile arena. Drop it before GPU
/// inference and rebuild from verified bytes only if CPU detection is needed.
pub struct OarEngine {
    detector: Mutex<Option<TextDetectionPredictor>>,
    rebuild_detector: Box<dyn Fn() -> Result<TextDetectionPredictor, OcrError> + Send + Sync>,
    gpu_detector: Adaptive<TextDetectionPredictor>,
    gpu_recognizer: Adaptive<TextRecognitionPredictor>,
    gpu_orientation: Adaptive<TextLineOrientationPredictor>,
    recognizer: TextRecognitionPredictor,
    korean_recognizer: TextRecognitionPredictor,
    line_ori: TextLineOrientationPredictor,
}

impl OarEngine {
    /// Return relative paths of required local assets missing under `root` (fast presence check).
    pub fn missing_assets(root: impl AsRef<Path>) -> Vec<&'static str> {
        let root = root.as_ref();
        REQUIRED_ASSET_FILES
            .iter()
            .copied()
            .filter(|name| !root.join(name).is_file())
            .collect()
    }

    /// Verify pinned local assets before loading native code. Never download.
    pub fn load(root: impl AsRef<Path>) -> Result<Self, OcrError> {
        let mut timing = crate::StageTimer::start();
        if env::var("ORT_DISABLE_TELEMETRY").as_deref() != Ok("1") {
            return Err(OcrError::Telemetry);
        }
        let root = root.as_ref();
        let asset = |name| verified_bytes(&root.join(name), name);
        let det_bytes = asset(DET_MODEL)?;
        let rec_bytes = asset(REC_MODEL)?;
        let dict_lines = parse_dict_lines(asset(REC_DICT)?)?;
        let ko_rec_bytes = asset(KO_REC_MODEL)?;
        let ko_dict_lines = parse_dict_lines(asset(KO_REC_DICT)?)?;
        let ori_bytes = asset(ORI_MODEL)?;
        let dll = root
            .join(DLL)
            .canonicalize()
            .map_err(|source| OcrError::Asset { file: DLL, source })?;
        verified_bytes(&dll, DLL)?;
        let directml = install_runtime(root, dll)?;
        timing.mark("assets");

        let det_config = TextDetectionConfig::default()
            .with_score_threshold(0.3)
            .with_box_threshold(0.48)
            .with_unclip_ratio(1.5)
            .with_max_candidates(3000)
            .with_limit_side_len(64)
            .with_limit_type(LimitType::Min)
            .with_max_side_len(MAX_SIDE);
        // Bound intra-op parallelism for CPU inference. Small direction
        // crops benefit less from extra workers than full detector tiles.
        let parallelism = std::thread::available_parallelism().map_or(1, usize::from);
        let inference = OrtSessionConfig::default().with_intra_threads(parallelism.min(8));
        let orientation = OrtSessionConfig::default().with_intra_threads(parallelism.min(4));
        let build_detector = move |config, bytes: Vec<u8>| {
            TextDetectionPredictor::builder()
                .with_ort_config(config)
                .with_config(det_config.clone())
                .tiling(
                    DetectionTiling::default()
                        .with_window(WINDOW)
                        .with_overlap(OVERLAP),
                )
                .build(ModelSource::from(bytes))
                .map_err(init_error)
        };
        let gpu_config = inference
            .clone()
            .with_execution_providers(vec![OrtExecutionProvider::DirectML { device_id: Some(0) }])
            .with_parallel_execution(false)
            .with_memory_pattern(false);
        let cpu_config = inference.clone();
        let cpu_build = build_detector.clone();
        let cpu_bytes = det_bytes.clone();
        let rebuild_detector = Box::new(move || cpu_build(cpu_config.clone(), cpu_bytes.clone()));
        let detector = Mutex::new(Some(rebuild_detector()?));
        // Use one registration probe per engine; session construction and
        // verification against CPU output remain independent for each model.
        let registered = Arc::new(std::sync::OnceLock::new());
        let checked_config = move || {
            if *registered.get_or_init(|| gpu_config.verify_execution_providers().is_ok()) {
                Ok(gpu_config.clone())
            } else {
                Err(init_error("DirectML registration failed"))
            }
        };
        let cfg = checked_config.clone();
        let gpu_detector = Adaptive::new("detect", directml, move || {
            build_detector(cfg()?, det_bytes)
        });

        let build_recognizer = |config, dict, bytes: Vec<u8>| {
            TextRecognitionPredictor::builder()
                .with_ort_config(config)
                .character_dict(dict)
                .build(ModelSource::from(bytes))
                .map_err(init_error)
        };
        let recognizer =
            build_recognizer(inference.clone(), dict_lines.clone(), rec_bytes.clone())?;
        let cfg = checked_config.clone();
        let gpu_recognizer = Adaptive::new("read", directml, move || {
            build_recognizer(cfg()?, dict_lines, rec_bytes)
        });

        let korean_recognizer = TextRecognitionPredictor::builder()
            .with_ort_config(inference)
            .character_dict(ko_dict_lines)
            .build(ModelSource::from(ko_rec_bytes))
            .map_err(init_error)?;

        let build_orientation = |config, bytes: Vec<u8>| {
            TextLineOrientationPredictor::builder()
                .with_ort_config(config)
                .build(ModelSource::from(bytes))
                .map_err(init_error)
        };
        let line_ori = build_orientation(orientation, ori_bytes.clone())?;
        let gpu_orientation = Adaptive::new("orient", directml, move || {
            build_orientation(checked_config()?, ori_bytes)
        });

        timing.mark("models");
        Ok(Self {
            detector,
            rebuild_detector,
            gpu_detector,
            gpu_recognizer,
            gpu_orientation,
            recognizer,
            korean_recognizer,
            line_ori,
        })
    }

    pub fn detection_backend(&self) -> &'static str {
        self.gpu_detector.backend()
    }

    pub fn reading_backend(&self) -> &'static str {
        self.gpu_recognizer.backend()
    }

    pub fn orientation_backend(&self) -> &'static str {
        self.gpu_orientation.backend()
    }
}

fn parse_dict_lines(bytes: Vec<u8>) -> Result<Vec<String>, OcrError> {
    let text = String::from_utf8(bytes).map_err(init_error)?;
    Ok(text.lines().map(str::to_owned).collect())
}

fn init_error(error: impl std::fmt::Display) -> OcrError {
    OcrError::Initialization(error.to_string())
}

fn verified_bytes(path: &Path, file: &'static str) -> Result<Vec<u8>, OcrError> {
    let expected = DIGESTS
        .lines()
        .filter_map(|line| line.split_once("  "))
        .find_map(|(sha, name)| (name == file).then_some(sha))
        .ok_or(OcrError::Integrity(file))?;
    let mut bytes = Vec::new();
    // Bound reads even on an oversized or corrupt file.
    fs::File::open(path)
        .and_then(|f| f.take(MAX_ASSET_BYTES).read_to_end(&mut bytes))
        .map_err(|source| OcrError::Asset { file, source })?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(OcrError::Integrity(file));
    }
    Ok(bytes)
}

const DML_ORT: &str = "directml/onnxruntime.dll";

#[cfg(not(windows))]
fn prepare_directml(_: &Path) -> bool {
    false
}

#[cfg(windows)]
fn prepare_directml(root: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        core::PCWSTR,
    };
    let files = ["directml/DirectML.dll", DML_ORT];
    if files
        .iter()
        .any(|name| verified_bytes(&root.join(name), name).is_err())
    {
        return false;
    }
    for name in files {
        let Ok(path) = root.join(name).canonicalize() else {
            return false;
        };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: absolute, SHA-256 pinned libraries, system dependencies only.
        // Keep both modules loaded for the lifetime of the process-wide ORT environment.
        if unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .is_err()
        {
            return false;
        }
    }
    true
}

fn install_runtime(root: &Path, dll: PathBuf) -> Result<bool, OcrError> {
    // ORT and oar-ocr each allow only one process-wide environment.
    static INSTALLED: Mutex<Option<(PathBuf, bool)>> = Mutex::new(None);
    let mut path = INSTALLED.lock().map_err(init_error)?;
    if let Some((active, gpu)) = path.as_ref() {
        if active != &dll {
            return Err(init_error("a different runtime path is already in use"));
        }
        return Ok(*gpu);
    }
    // ort resolves relative paths against the executable before the working
    // directory. Always open the same absolute file whose digest we verified.
    let gpu_path = root.join(DML_ORT).canonicalize().ok().filter(|_| {
        env::var_os("FASTOCR_DEVICE").is_none_or(|v| v == "auto") && prepare_directml(root)
    });
    let gpu = gpu_path.is_some();
    let runtime_path = gpu_path.as_ref().unwrap_or(&dll);
    let runtime = ort::init_from(runtime_path)
        .map_err(init_error)?
        .with_telemetry(false)
        .build()
        .map_err(init_error)?;
    set_ort_environment(runtime).map_err(init_error)?;
    *path = Some((dll, gpu));
    Ok(gpu)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrientationKind {
    Wide,
    Tall,
    Square,
}

fn classify_box_aspect(points: &[OarPoint], raw_crop_dims: (u32, u32)) -> OrientationKind {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let w = (max_x - min_x).max(1.0);
    let h = (max_y - min_y).max(1.0);
    let (cw, ch) = raw_crop_dims;
    if h >= 1.5 * w || (h > 1.2 * w && cw > ch) {
        OrientationKind::Tall
    } else if h >= 0.75 * w {
        OrientationKind::Square
    } else {
        OrientationKind::Wide
    }
}

fn pad_border(crop: &RgbImage, border: u32) -> RgbImage {
    let (w, h) = crop.dimensions();
    if border == 0 || w == 0 || h == 0 {
        return crop.clone();
    }
    let Some(double_border) = border.checked_mul(2) else {
        return crop.clone();
    };
    let (Some(padded_w), Some(padded_h)) =
        (w.checked_add(double_border), h.checked_add(double_border))
    else {
        return crop.clone();
    };
    let corners = [
        crop.get_pixel(0, 0).0,
        crop.get_pixel(w - 1, 0).0,
        crop.get_pixel(0, h - 1).0,
        crop.get_pixel(w - 1, h - 1).0,
    ];
    let bg = Rgb([0, 1, 2].map(|c| {
        let sum: u16 = corners.iter().map(|px| u16::from(px[c])).sum();
        (sum / 4) as u8
    }));
    let mut padded = RgbImage::from_pixel(padded_w, padded_h, bg);
    let src_raw = crop.as_raw();
    let dst_raw = padded.as_mut();
    let src_stride = w as usize * 3;
    let dst_stride = padded_w as usize * 3;
    let border_bytes = border as usize * 3;
    let b_y = border as usize;
    for y in 0..h as usize {
        let src_off = y * src_stride;
        let dst_off = (y + b_y) * dst_stride + border_bytes;
        dst_raw[dst_off..dst_off + src_stride]
            .copy_from_slice(&src_raw[src_off..src_off + src_stride]);
    }
    padded
}

fn crop_region(image: &RgbImage, bbox: &BoundingBox) -> Result<(RgbImage, (u32, u32)), OcrError> {
    let raw = if bbox.points.len() == 4 {
        get_rotate_crop_image(image, &bbox.points)
    } else {
        BBoxCrop::crop_bounding_box(image, bbox)
    }
    .map_err(|error| OcrError::Prediction(error.to_string()))?;
    let raw_dims = raw.dimensions();
    Ok((pad_border(&raw, CROP_BORDER_PX), raw_dims))
}

fn needs_korean_fallback(text: &str, rec_conf: f32, crop_w: u32, crop_h: u32) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || rec_conf < MIN_PRIMARY_CONFIDENCE || is_non_cad_script_in(trimmed) {
        return true;
    }
    let inner_w = crop_w.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
    let inner_h = crop_h.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
    let aspect = inner_w / inner_h;
    aspect >= 2.5 && (trimmed.chars().count() as f32) < 1.35 * aspect
}

fn is_non_cad_script(c: char) -> bool {
    !c.is_ascii()
        && !matches!(
            c,
            'Ø' | 'ø' | '⌀' | '∅' | 'Φ' | 'φ' | 'ϕ' | '±' | '°' | '×' | '−'
        )
}

fn is_non_cad_script_in(text: &str) -> bool {
    text.chars().any(is_non_cad_script)
}

fn is_hangul(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}

fn contains_hangul(text: &str) -> bool {
    text.chars().any(is_hangul)
}

// Accept one pixel per axis of contour rounding only for large, confident quads.
fn detection_agrees(a: &Detection, b: &Detection) -> bool {
    let (x, y) = (&a.bbox.points, &b.bbox.points);
    let large = |points: &[OarPoint]| {
        points.len() == 4
            && points
                .iter()
                .zip(points.iter().cycle().skip(1))
                .all(|(p, q)| (p.x - q.x).hypot(p.y - q.y) >= 40.)
    };
    x == y
        || (a.score >= 0.85
            && b.score >= 0.85
            && (a.score - b.score).abs() <= 0.03
            && large(x)
            && large(y)
            && x.iter()
                .zip(y)
                .all(|(p, q)| (p.x - q.x).abs() <= 1. && (p.y - q.y).abs() <= 1.))
}

fn recognize_batch(
    predictor: &TextRecognitionPredictor,
    crops: &[Arc<RgbImage>],
) -> Result<Vec<(String, f32)>, OcrError> {
    if crops.is_empty() {
        return Ok(Vec::new());
    }
    predictor
        .recognize_independent(crops, REC_BATCH_LIMIT)
        .map_err(|error| OcrError::Prediction(error.to_string()))
}

fn batch_p180(
    line_ori: &TextLineOrientationPredictor,
    crops: &[Arc<RgbImage>],
) -> Result<Vec<f32>, OcrError> {
    if crops.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(crops.len());
    for chunk in crops.chunks(ORI_BATCH_LIMIT) {
        let refs: Vec<&RgbImage> = chunk.iter().map(AsRef::as_ref).collect();
        let result = line_ori
            .predict_refs(&refs)
            .map_err(|error| OcrError::Prediction(error.to_string()))?;
        out.extend(
            result
                .orientations
                .into_iter()
                .map(|preds| match preds.first() {
                    Some(c) if c.label == "180" => c.score,
                    Some(c) if c.label == "0" => (1.0 - c.score).clamp(0.0, 1.0),
                    _ => 0.0,
                }),
        );
    }
    Ok(out)
}

fn effective_orientation_score(rec_score: f32, p_180: f32) -> f32 {
    rec_score - ORIENTATION_PENALTY_WEIGHT * p_180
}

fn to_luma_and_threshold(crop: &RgbImage) -> Option<(Vec<u8>, u8, f32)> {
    let (w, h) = crop.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > MAX_POSTPROCESS_CROP_PIXELS {
        return None;
    }
    let Ok(cap) = usize::try_from(pixels) else {
        return None;
    };
    let mut hist = [0u32; 256];
    let mut luma = Vec::with_capacity(cap);
    for px in crop.as_raw().as_chunks::<3>().0 {
        let g =
            ((u16::from(px[0]) * 77 + u16::from(px[1]) * 150 + u16::from(px[2]) * 29) >> 8) as u8;
        hist[usize::from(g)] += 1;
        luma.push(g);
    }
    let total = luma.len() as f64;
    let mut sum_all = 0.0_f64;
    for (i, &count) in hist.iter().enumerate() {
        sum_all += i as f64 * f64::from(count);
    }
    let mut w_bg = 0.0_f64;
    let mut sum_bg = 0.0_f64;
    let mut best_var = -1.0_f64;
    let mut threshold = 128u8;
    for (i, &count) in hist.iter().enumerate() {
        w_bg += f64::from(count) / total;
        if w_bg <= 0.0 {
            continue;
        }
        let w_fg = 1.0 - w_bg;
        if w_fg <= 0.0 {
            break;
        }
        sum_bg += i as f64 * f64::from(count);
        let mean_bg = sum_bg / (w_bg * total);
        let mean_fg = (sum_all - sum_bg) / (w_fg * total);
        let var = w_bg * w_fg * (mean_bg - mean_fg).powi(2);
        if var > best_var {
            best_var = var;
            threshold = i as u8;
        }
    }
    let (mut fg_sum, mut fg_cnt, mut bg_sum, mut bg_cnt) = (0u64, 0u64, 0u64, 0u64);
    for &g in &luma {
        if g <= threshold {
            fg_sum += u64::from(g);
            fg_cnt += 1;
        } else {
            bg_sum += u64::from(g);
            bg_cnt += 1;
        }
    }
    if fg_cnt == 0 || bg_cnt == 0 {
        return None;
    }
    let fg_mean = fg_sum as f32 / fg_cnt as f32;
    let bg_mean = bg_sum as f32 / bg_cnt as f32;
    if bg_mean - fg_mean < 40.0 {
        return None;
    }
    Some((luma, threshold, bg_mean))
}

fn restore_hangul_spaces_from_pixels(text: &str, crop: &RgbImage) -> String {
    if !contains_hangul(text) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let has_boundary = chars.windows(2).any(|w| {
        !w[0].is_whitespace() && !w[1].is_whitespace() && (is_hangul(w[0]) != is_hangul(w[1]))
    });
    if !has_boundary {
        return text.to_owned();
    }
    let Some((luma, threshold, _)) = to_luma_and_threshold(crop) else {
        return text.to_owned();
    };
    let w = crop.width() as usize;
    let h = crop.height() as usize;
    let mut col_has_ink = vec![false; w];
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (w, 0usize, h, 0usize);
    for y in 0..h {
        let row = &luma[y * w..(y + 1) * w];
        for (x, &g) in row.iter().enumerate() {
            if g <= threshold {
                col_has_ink[x] = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if max_x <= min_x || max_y < min_y {
        return text.to_owned();
    }
    let ink_span = (max_x - min_x + 1) as f32;
    let ink_h = (max_y - min_y + 1) as f32;

    let char_weight = |c: char| -> f32 {
        if is_hangul(c) {
            1.0
        } else if c.is_whitespace() {
            0.4
        } else {
            0.55
        }
    };
    let total_weight: f32 = chars.iter().copied().map(char_weight).sum();
    if total_weight <= 0.0 {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len() + 4);
    let mut cum_weight = 0.0_f32;
    for (idx, &ch) in chars.iter().enumerate() {
        out.push(ch);
        cum_weight += char_weight(ch);
        if idx + 1 >= chars.len() {
            continue;
        }
        let next = chars[idx + 1];
        if ch.is_whitespace() || next.is_whitespace() || is_hangul(ch) == is_hangul(next) {
            continue;
        }
        let expected_x = min_x as f32 + ink_span * (cum_weight / total_weight);
        let radius = (0.20 * ink_span).max(4.0);
        let lo = (((expected_x - radius).floor() as isize).max(min_x as isize) as usize).min(max_x);
        let hi = ((expected_x + radius).ceil() as isize).min(max_x as isize) as usize;
        if lo <= hi && hi < col_has_ink.len() {
            let max_gap = widest_blank_run(&col_has_ink[lo..=hi]);
            if (max_gap as f32) >= 0.24 * ink_h {
                out.push(' ');
            }
        }
    }
    out
}

fn widest_blank_run(cols: &[bool]) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for &ink in cols {
        if ink {
            cur = 0;
        } else {
            cur += 1;
            best = best.max(cur);
        }
    }
    best
}

#[derive(Debug, Clone, Copy)]
struct InkCluster {
    min_x: usize,
    min_y: usize,
    max_x: usize,
    max_y: usize,
}

impl InkCluster {
    fn width(self) -> usize {
        self.max_x - self.min_x + 1
    }

    fn height(self) -> usize {
        self.max_y - self.min_y + 1
    }

    fn center_x(self) -> f32 {
        (self.min_x + self.max_x) as f32 * 0.5
    }
}

fn extract_ink_clusters(luma: &[u8], w: usize, h: usize, threshold: u8) -> Vec<InkCluster> {
    let components = ink_components(luma, w, h, threshold);
    merge_components(components)
}

fn ink_components(luma: &[u8], w: usize, h: usize, threshold: u8) -> Vec<InkCluster> {
    let mut visited = Vec::new();
    let mut stamp = 0u8;
    let mut stack = Vec::new();
    ink_components_with_scratch(luma, w, h, threshold, &mut visited, &mut stamp, &mut stack)
}

fn ink_components_with_scratch(
    luma: &[u8],
    w: usize,
    h: usize,
    threshold: u8,
    visited: &mut Vec<u8>,
    stamp: &mut u8,
    stack: &mut Vec<(usize, usize)>,
) -> Vec<InkCluster> {
    let len = w * h;
    if visited.len() < len {
        visited.resize(len, 0);
    }
    *stamp = stamp.wrapping_add(1);
    if *stamp == 0 {
        visited[..len].fill(0);
        *stamp = 1;
    }
    let mark = *stamp;
    stack.clear();
    let mut components = Vec::new();
    for start_y in 0..h {
        let start_row = start_y * w;
        for start_x in 0..w {
            let start = start_row + start_x;
            if visited[start] == mark || luma[start] > threshold {
                continue;
            }
            visited[start] = mark;
            stack.push((start_x, start_y));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (start_x, start_x, start_y, start_y);
            let mut area = 0usize;
            while let Some((x, y)) = stack.pop() {
                area += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                let y_lo = y.saturating_sub(1);
                let y_hi = (y + 1).min(h - 1);
                let x_lo = x.saturating_sub(1);
                let x_hi = (x + 1).min(w - 1);
                for ny in y_lo..=y_hi {
                    let row_off = ny * w;
                    for nx in x_lo..=x_hi {
                        let nidx = row_off + nx;
                        if visited[nidx] != mark && luma[nidx] <= threshold {
                            visited[nidx] = mark;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            if area >= 2 {
                components.push(InkCluster {
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                });
            }
        }
    }
    components.sort_by_key(|c| (c.min_x, c.min_y));
    components
}

fn merge_components(components: Vec<InkCluster>) -> Vec<InkCluster> {
    let mut merged: Vec<InkCluster> = Vec::with_capacity(components.len());
    for comp in components {
        if let Some(prev) = merged.last_mut() {
            let overlap = prev
                .max_x
                .min(comp.max_x)
                .saturating_add(1)
                .saturating_sub(prev.min_x.max(comp.min_x));
            let min_w = prev.width().min(comp.width());
            if overlap * 2 >= min_w {
                prev.min_x = prev.min_x.min(comp.min_x);
                prev.max_x = prev.max_x.max(comp.max_x);
                prev.min_y = prev.min_y.min(comp.min_y);
                prev.max_y = prev.max_y.max(comp.max_y);
                continue;
            }
        }
        merged.push(comp);
    }
    merged
}

#[derive(Debug, Clone, Copy)]
struct Cavity {
    area: usize,
    cx: f32,
    cy: f32,
}

fn glyph_cavities(
    luma: &[u8],
    img_w: usize,
    cluster: InkCluster,
    threshold: u8,
) -> (Vec<Cavity>, Vec<bool>) {
    let pw = cluster.width();
    let ph = cluster.height();
    if pw < 5 || ph < 5 {
        return (Vec::new(), Vec::new());
    }
    let gw = pw + 2;
    let gh = ph + 2;
    let mut is_ink = vec![false; gw * gh];
    for y in 0..ph {
        for x in 0..pw {
            if luma[(cluster.min_y + y) * img_w + (cluster.min_x + x)] <= threshold {
                is_ink[(y + 1) * gw + (x + 1)] = true;
            }
        }
    }

    let mut exterior = vec![false; gw * gh];
    let mut queue = VecDeque::new();
    exterior[0] = true;
    queue.push_back((0usize, 0usize));
    while let Some((x, y)) = queue.pop_front() {
        for (dx, dy) in [(-1_isize, 0), (1, 0), (0, -1), (0, 1)] {
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if nx < 0 || ny < 0 || nx >= gw as isize || ny >= gh as isize {
                continue;
            }
            let nidx = ny as usize * gw + nx as usize;
            if !exterior[nidx] && !is_ink[nidx] {
                exterior[nidx] = true;
                queue.push_back((nx as usize, ny as usize));
            }
        }
    }

    let mut seen = vec![false; gw * gh];
    let mut cavities = Vec::new();
    for sy in 1..=ph {
        for sx in 1..=pw {
            let start = sy * gw + sx;
            if is_ink[start] || exterior[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            queue.push_back((sx, sy));
            let (mut area, mut sum_x, mut sum_y) = (0usize, 0usize, 0usize);
            while let Some((x, y)) = queue.pop_front() {
                area += 1;
                sum_x += x - 1;
                sum_y += y - 1;
                for (dx, dy) in [(-1_isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx < 0 || ny < 0 || nx >= gw as isize || ny >= gh as isize {
                        continue;
                    }
                    let nidx = ny as usize * gw + nx as usize;
                    if !seen[nidx] && !is_ink[nidx] && !exterior[nidx] {
                        seen[nidx] = true;
                        queue.push_back((nx as usize, ny as usize));
                    }
                }
            }
            cavities.push(Cavity {
                area,
                cx: sum_x as f32 / area as f32,
                cy: sum_y as f32 / area as f32,
            });
        }
    }

    let min_area = if pw * ph < 120 { 1 } else { 2 };
    cavities.retain(|c| c.area >= min_area);
    cavities.sort_by_key(|a| std::cmp::Reverse(a.area));
    (cavities, is_ink)
}

fn check_slashed_topology_at_threshold(
    luma: &[u8],
    img_w: usize,
    cluster: InkCluster,
    threshold: u8,
) -> bool {
    let (pw, ph) = (cluster.width(), cluster.height());
    let (gw, gh) = (pw + 2, ph + 2);
    let (cavities, is_ink) = glyph_cavities(luma, img_w, cluster, threshold);
    if cavities.len() < 2 || cavities[1].area * 5 < cavities[0].area {
        return false;
    }

    let (top, bottom) = if cavities[0].cy <= cavities[1].cy {
        (cavities[0], cavities[1])
    } else {
        (cavities[1], cavities[0])
    };
    let dx = (bottom.cx - top.cx) / pw as f32;
    let dy = (bottom.cy - top.cy) / ph as f32;
    if dx < 0.14 || dy < 0.12 {
        return false;
    }

    let mx = ((top.cx + bottom.cx) * 0.5).round() as isize + 1;
    let my = ((top.cy + bottom.cy) * 0.5).round() as isize + 1;
    for oy in -1_isize..=1 {
        for ox in -1_isize..=1 {
            let nx = mx + ox;
            let ny = my + oy;
            if nx >= 0
                && ny >= 0
                && (nx as usize) < gw
                && (ny as usize) < gh
                && is_ink[ny as usize * gw + nx as usize]
            {
                return true;
            }
        }
    }
    false
}

fn classify_diameter_glyph(
    luma: &[u8],
    img_w: usize,
    cluster: InkCluster,
    t_otsu: u8,
    bg_mean: f32,
    digit_median_h: f32,
) -> Option<char> {
    let t_soft =
        ((f32::from(t_otsu) + 0.25 * (bg_mean - f32::from(t_otsu))).round() as u8).max(t_otsu);
    let is_slashed = check_slashed_topology_at_threshold(luma, img_w, cluster, t_otsu)
        || check_slashed_topology_at_threshold(luma, img_w, cluster, t_soft);
    if !is_slashed {
        return None;
    }
    if digit_median_h > 0.0 && (cluster.height() as f32) < 0.85 * digit_median_h {
        Some('ø')
    } else {
        Some('Ø')
    }
}

fn verify_slashed_diameter_glyphs(text: &str, crop: &RgbImage) -> String {
    let chars: Vec<char> = text.chars().collect();
    let has_candidate = chars.iter().enumerate().any(|(i, &c)| {
        matches!(c, '0' | 'O' | 'o' | '8')
            && (i == 0 || matches!(chars[i - 1], '-' | '×' | 'x' | 'X' | 'S' | 's' | ' '))
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit()
    });
    if !has_candidate {
        return text.to_owned();
    }
    let Some((luma, t_otsu, bg_mean)) = to_luma_and_threshold(crop) else {
        return text.to_owned();
    };
    let w = crop.width() as usize;
    let h = crop.height() as usize;
    let clusters = extract_ink_clusters(&luma, w, h, t_otsu);
    if clusters.is_empty() {
        return text.to_owned();
    }

    let non_space_indices: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (!c.is_whitespace()).then_some(i))
        .collect();
    let non_space_count = non_space_indices.len();
    if non_space_count == 0 {
        return text.to_owned();
    }
    let first_x = clusters[0].min_x as f32;
    let last_x = clusters[clusters.len() - 1].max_x as f32;
    let span = (last_x - first_x).max(1.0);

    let cluster_for = |ns_idx: usize| -> InkCluster {
        if clusters.len() == non_space_count {
            clusters[ns_idx]
        } else if ns_idx == 0 {
            clusters[0]
        } else {
            let target_x = first_x + span * ((ns_idx as f32 + 0.5) / non_space_count as f32);
            clusters
                .iter()
                .copied()
                .min_by(|a, b| {
                    (a.center_x() - target_x)
                        .abs()
                        .total_cmp(&(b.center_x() - target_x).abs())
                })
                .unwrap_or(clusters[0])
        }
    };

    let mut digit_heights: Vec<usize> = non_space_indices
        .iter()
        .enumerate()
        .filter(|&(_, &char_idx)| chars[char_idx].is_ascii_digit())
        .map(|(ns_idx, _)| cluster_for(ns_idx).height())
        .collect();
    digit_heights.sort_unstable();
    let digit_median_h = if digit_heights.is_empty() {
        0.0
    } else {
        digit_heights[digit_heights.len() / 2] as f32
    };

    let mut out = chars.clone();
    let mut ns_pos = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        if c.is_whitespace() {
            continue;
        }
        let is_cand = matches!(c, '0' | 'O' | 'o' | '8')
            && (i == 0 || matches!(chars[i - 1], '-' | '×' | 'x' | 'X' | 'S' | 's' | ' '))
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit();
        if is_cand
            && let Some(diameter_char) = classify_diameter_glyph(
                &luma,
                w,
                cluster_for(ns_pos),
                t_otsu,
                bg_mean,
                digit_median_h,
            )
        {
            out[i] = diameter_char;
        }
        ns_pos += 1;
    }
    out.into_iter().collect()
}

fn parse_clean_nominal_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_prefix(['Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ', 'R', 'r', 'C', 'c'])
        .unwrap_or(trimmed)
        .trim_start();
    if digits.is_empty()
        || digits.starts_with('.')
        || digits.ends_with('.')
        || digits.bytes().filter(|&b| b == b'.').count() > 1
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    let val = digits.parse::<f64>().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    Some(trimmed.to_owned())
}

fn parse_deviation_text(text: &str) -> Option<(String, f64)> {
    let normalized = text.trim().replace('−', "-").replace(['O', 'o'], "0");
    if normalized.is_empty() {
        return None;
    }
    let (sign, rest) = if let Some(r) = normalized.strip_prefix('+') {
        (Some('+'), r.trim_start())
    } else if let Some(r) = normalized.strip_prefix('-') {
        (Some('-'), r.trim_start())
    } else {
        (None, normalized.as_str())
    };
    if rest.is_empty()
        || rest.ends_with('.')
        || rest.bytes().filter(|&b| b == b'.').count() > 1
        || !rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    let mag = rest.parse::<f64>().ok()?;
    if !mag.is_finite() {
        return None;
    }
    if sign.is_none() && mag != 0.0 {
        return None;
    }
    if mag == 0.0 {
        Some((rest.to_owned(), 0.0))
    } else if sign == Some('-') {
        Some((format!("-{rest}"), -mag))
    } else {
        Some((format!("+{rest}"), mag))
    }
}

fn needs_stacked_tolerance_split(text: &str, conf: f32, cw: u32, ch: u32) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('±') || trimmed.contains('/') {
        return false;
    }
    let first_ok = trimmed.chars().next().is_some_and(|c| {
        c.is_ascii_digit() || matches!(c, 'Ø' | 'ø' | '⌀' | '∅' | 'Φ' | 'φ' | 'ϕ' | 'R' | 'C')
    });
    if !first_ok {
        return false;
    }
    let dot_count = trimmed.bytes().filter(|&b| b == b'.').count();
    let has_sign = trimmed.contains(['-', '+', '−']);
    if dot_count >= 2 || has_sign {
        return true;
    }
    let inner_w = cw.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
    let inner_h = ch.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
    conf < 0.90 && (inner_w / inner_h) >= 1.6
}

fn crop_tight_padded(
    crop: &RgbImage,
    luma: &[u8],
    w: usize,
    threshold: u8,
    bounds: (usize, usize, usize, usize),
) -> Option<RgbImage> {
    let (x0, y0, x1, y1) = bounds;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (mut mx0, mut mx1, mut my0, mut my1) = (x1, x0, y1, y0);
    let mut found = false;
    for y in y0..y1 {
        let row = &luma[y * w..(y + 1) * w];
        for (x, &g) in row.iter().enumerate().take(x1).skip(x0) {
            if g <= threshold {
                found = true;
                mx0 = mx0.min(x);
                mx1 = mx1.max(x + 1);
                my0 = my0.min(y);
                my1 = my1.max(y + 1);
            }
        }
    }
    if !found {
        return None;
    }
    let (img_w, img_h) = crop.dimensions();
    let rx0 = mx0.saturating_sub(2) as u32;
    let ry0 = my0.saturating_sub(2) as u32;
    let rx1 = (mx1 + 2).min(img_w as usize) as u32;
    let ry1 = (my1 + 2).min(img_h as usize) as u32;
    let rw = rx1.saturating_sub(rx0);
    let rh = ry1.saturating_sub(ry0);
    if rw < 3 || rh < 3 {
        return None;
    }
    let sub = imageops::crop_imm(crop, rx0, ry0, rw, rh).to_image();
    Some(pad_border(&sub, CROP_BORDER_PX))
}

fn split_stacked_tolerance_crop(crop: &RgbImage) -> Option<(RgbImage, RgbImage, RgbImage)> {
    let (w_u32, h_u32) = crop.dimensions();
    if w_u32 < 48 || h_u32 < 22 {
        return None;
    }
    let (luma, threshold, _) = to_luma_and_threshold(crop)?;
    let w = w_u32 as usize;
    let h = h_u32 as usize;

    let mut col_cnt = vec![0usize; w];
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (w, 0usize, h, 0usize);
    for y in 0..h {
        let row = &luma[y * w..(y + 1) * w];
        for (x, &g) in row.iter().enumerate() {
            if g <= threshold {
                col_cnt[x] += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    let ink_w = max_x - min_x + 1;
    let ink_h = max_y - min_y + 1;
    if ink_w < 36 || ink_h < 18 {
        return None;
    }

    let x_lo = min_x + (ink_w * 35) / 100;
    let x_hi = min_x + (ink_w * 80) / 100;
    let mut best_split_x: Option<(usize, usize, usize)> = None; // (col_cnt, dist_from_pref, sx)
    let pref_x = min_x + (ink_w * 62) / 100;

    for sx in x_lo..=x_hi {
        let right_w = max_x + 1 - sx;
        if right_w < 10 {
            continue;
        }
        // Left half must have tall vertical span (>= 55% of ink_h)
        let (mut l_top, mut l_bot) = (h, 0usize);
        for y in min_y..=max_y {
            let row = &luma[y * w..(y + 1) * w];
            if row[min_x..sx].iter().any(|&g| g <= threshold) {
                l_top = l_top.min(y);
                l_bot = l_bot.max(y);
            }
        }
        if l_bot <= l_top || (l_bot - l_top + 1) * 100 < ink_h * 55 {
            continue;
        }
        // Require a horizontal gap splitting right half into two distinct tolerance lines
        let mut r_row_cnt = vec![0usize; ink_h];
        for (ry, y) in (min_y..=max_y).enumerate() {
            let row = &luma[y * w..(y + 1) * w];
            r_row_cnt[ry] = row[sx..=max_x].iter().filter(|&&g| g <= threshold).count();
        }
        let y_lo = (ink_h * 28) / 100;
        let y_hi = (ink_h * 72) / 100;
        let Some((rel_sy, &min_r)) = r_row_cnt
            .iter()
            .enumerate()
            .skip(y_lo)
            .take(y_hi.saturating_sub(y_lo) + 1)
            .min_by_key(|&(_, &c)| c)
        else {
            continue;
        };
        if min_r > 1 {
            continue;
        }
        let up_active: Vec<usize> = r_row_cnt[..rel_sy]
            .iter()
            .enumerate()
            .filter_map(|(i, &c)| (c > 0).then_some(i))
            .collect();
        let lo_active: Vec<usize> = r_row_cnt[rel_sy + 1..]
            .iter()
            .enumerate()
            .filter_map(|(i, &c)| (c > 0).then_some(rel_sy + 1 + i))
            .collect();
        let (Some(&u0), Some(&u1), Some(&d0), Some(&d1)) = (
            up_active.first(),
            up_active.last(),
            lo_active.first(),
            lo_active.last(),
        ) else {
            continue;
        };
        let u_h = u1 - u0 + 1;
        let d_h = d1 - d0 + 1;
        if u_h < 5 || d_h < 5 || u_h * 100 > ink_h * 58 || d_h * 100 > ink_h * 58 {
            continue;
        }
        let score = (col_cnt[sx], sx.abs_diff(pref_x), sx);
        if best_split_x.is_none_or(|prev| score < prev) {
            best_split_x = Some(score);
        }
    }

    let (_, _, sx) = best_split_x?;
    let mut r_row_cnt = vec![0usize; ink_h];
    for (ry, y) in (min_y..=max_y).enumerate() {
        let row = &luma[y * w..(y + 1) * w];
        r_row_cnt[ry] = row[sx..=max_x].iter().filter(|&&g| g <= threshold).count();
    }
    let y_lo = (ink_h * 28) / 100;
    let y_hi = (ink_h * 72) / 100;
    let (rel_sy, _) = r_row_cnt
        .iter()
        .enumerate()
        .skip(y_lo)
        .take(y_hi.saturating_sub(y_lo) + 1)
        .min_by_key(|&(_, &c)| c)?;
    let split_y = min_y + rel_sy;

    let nom_crop = crop_tight_padded(crop, &luma, w, threshold, (min_x, min_y, sx, max_y + 1))?;
    let up_crop = crop_tight_padded(crop, &luma, w, threshold, (sx, min_y, max_x + 1, split_y))?;
    let lo_crop = crop_tight_padded(
        crop,
        &luma,
        w,
        threshold,
        (sx, split_y + 1, max_x + 1, max_y + 1),
    )?;
    Some((nom_crop, up_crop, lo_crop))
}

fn polygon_scan_key(points: &[OarPoint]) -> (i32, i32) {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    for p in points {
        if p.x.is_finite() && p.y.is_finite() {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return (i32::MAX, i32::MAX);
    }
    ((min_y / 48.0).floor() as i32, min_x.round() as i32)
}

struct RecognizedCrop {
    text: Option<String>,
    confidence: Option<f32>,
}

impl OarEngine {
    fn directions(&self, crops: &[Arc<RgbImage>]) -> Result<Vec<f32>, OcrError> {
        const SAMPLE: usize = 16;
        self.gpu_orientation.run(
            &self.line_ori,
            crops.len() as f64 / SAMPLE as f64,
            |model, probe| batch_p180(model, if probe { &crops[..SAMPLE] } else { crops }),
            |a, b| {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(x, y)| (x - y).abs() < 0.001 && (*x >= 0.85) == (*y >= 0.85))
            },
        )
    }

    fn primary_read(&self, crops: &[Arc<RgbImage>]) -> Result<Vec<(String, f32)>, OcrError> {
        const SAMPLE: usize = REC_BATCH_LIMIT * 2;
        self.gpu_recognizer.run(
            &self.recognizer,
            crops.len() as f64 / SAMPLE as f64,
            |model, probe| recognize_batch(model, if probe { &crops[..SAMPLE] } else { crops }),
            |a, b| {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|((t, x), (u, y))| t == u && (x - y).abs() < 0.001)
            },
        )
    }

    fn recognize_crops(
        &self,
        items: &[(Arc<RgbImage>, OrientationKind)],
    ) -> Result<Vec<RecognizedCrop>, OcrError> {
        let count = items.len();
        if count == 0 {
            return Ok(Vec::new());
        }

        // Phase 0: run line orientation classifier on Wide and Tall base crops first.
        let mut wt_indices = Vec::new();
        let mut wt_crops = Vec::new();
        for (idx, (crop, kind)) in items.iter().enumerate() {
            if matches!(kind, OrientationKind::Wide | OrientationKind::Tall) {
                wt_indices.push(idx);
                wt_crops.push(crop.clone());
            }
        }
        let wt_p180 = self.directions(&wt_crops)?;
        let mut initial_p180 = vec![0.0_f32; count];
        let mut oriented_base: Vec<Arc<RgbImage>> =
            items.iter().map(|(crop, _)| crop.clone()).collect();
        for (idx, p180) in wt_indices.into_iter().zip(wt_p180) {
            initial_p180[idx] = p180;
            if p180 >= 0.85 {
                oriented_base[idx] = Arc::new(imageops::rotate180(items[idx].0.as_ref()));
                initial_p180[idx] = 1.0 - p180;
            }
        }

        // Phase 1: recognize Wide/Tall primary orientation and all 4 Square orientations.
        let mut p1_crops = Vec::new();
        let mut p1_meta = Vec::new();
        let mut sq_indices = Vec::new();
        let mut sq_crops = Vec::new();
        for (idx, (crop, kind)) in items.iter().enumerate() {
            match kind {
                OrientationKind::Wide | OrientationKind::Tall => {
                    p1_crops.push(oriented_base[idx].clone());
                    p1_meta.push((idx, initial_p180[idx]));
                }
                OrientationKind::Square => {
                    for rot in [
                        crop.clone(),
                        Arc::new(imageops::rotate270(crop.as_ref())),
                        Arc::new(imageops::rotate90(crop.as_ref())),
                        Arc::new(imageops::rotate180(crop.as_ref())),
                    ] {
                        sq_indices.push(idx);
                        sq_crops.push(rot);
                    }
                }
            }
        }
        let sq_p180 = self.directions(&sq_crops)?;
        for (crop, (idx, p180)) in sq_crops
            .into_iter()
            .zip(sq_indices.into_iter().zip(sq_p180))
        {
            p1_crops.push(crop);
            p1_meta.push((idx, p180));
        }

        let phase1 = self.primary_read(&p1_crops)?;
        let mut best_text = vec![String::new(); count];
        let mut best_conf = vec![-1.0_f32; count];
        let mut best_eff = vec![f32::NEG_INFINITY; count];
        let mut best_crop = oriented_base.clone();

        for ((text, score), (crop, &(idx, p180))) in
            phase1.into_iter().zip(p1_crops.iter().zip(&p1_meta))
        {
            let eff = effective_orientation_score(score, p180);
            let nonempty = !text.trim().is_empty();
            let cur_empty = best_text[idx].trim().is_empty();
            if (nonempty && (cur_empty || eff > best_eff[idx])) || best_conf[idx] < 0.0 {
                best_text[idx] = text;
                best_conf[idx] = score;
                best_eff[idx] = eff;
                best_crop[idx] = crop.clone();
            }
        }

        // Phase 2: check opposite 180 deg only when Wide or Tall orientation/recognition is uncertain.
        let mut retry_indices = Vec::new();
        let mut retry_crops = Vec::new();
        for (idx, (_, kind)) in items.iter().enumerate() {
            let empty = best_text[idx].trim().is_empty();
            let retry = match kind {
                OrientationKind::Wide | OrientationKind::Tall => {
                    empty || best_conf[idx] < MIN_UPRIGHT_CONFIDENCE
                }
                OrientationKind::Square => false,
            };
            if retry {
                retry_indices.push(idx);
                retry_crops.push(Arc::new(imageops::rotate180(oriented_base[idx].as_ref())));
            }
        }
        if !retry_crops.is_empty() {
            let retry_p180 = batch_p180(&self.line_ori, &retry_crops)?;
            let phase2 = recognize_batch(&self.recognizer, &retry_crops)?;
            for (((text, score), p180), (crop, idx)) in phase2
                .into_iter()
                .zip(retry_p180)
                .zip(retry_crops.into_iter().zip(retry_indices))
            {
                let eff = effective_orientation_score(score, p180);
                if !text.trim().is_empty()
                    && (best_text[idx].trim().is_empty() || eff > best_eff[idx])
                {
                    best_text[idx] = text;
                    best_conf[idx] = score;
                    best_eff[idx] = eff;
                    best_crop[idx] = crop;
                }
            }
        }

        // Phase 3: aspect-aware dual-orientation (0° & 180°) Korean fallback + pixel space restoration.
        let mut ko_meta: Vec<(usize, Arc<RgbImage>, bool)> = Vec::new();
        let mut ko_crops = Vec::new();
        for idx in 0..count {
            let (cw, ch) = best_crop[idx].dimensions();
            if needs_korean_fallback(&best_text[idx], best_conf[idx], cw, ch) {
                let inner_w = cw.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
                let inner_h = ch.saturating_sub(2 * CROP_BORDER_PX).max(1) as f32;
                let aspect = inner_w / inner_h;
                let truncated_wide =
                    aspect >= 2.2 && (best_text[idx].trim().chars().count() as f32) < 1.35 * aspect;
                let c0 = best_crop[idx].clone();
                let c180 = Arc::new(imageops::rotate180(c0.as_ref()));
                ko_meta.push((idx, c0.clone(), truncated_wide));
                ko_crops.push(c0);
                ko_meta.push((idx, c180.clone(), truncated_wide));
                ko_crops.push(c180);
            }
        }
        if !ko_crops.is_empty() {
            #[derive(Clone)]
            struct KoCandidate {
                text: String,
                score: f32,
                crop: Arc<RgbImage>,
                truncated_wide: bool,
            }

            let ko_results = recognize_batch(&self.korean_recognizer, &ko_crops)?;
            let mut ko_best: Vec<Option<KoCandidate>> = vec![None; count];
            for ((ko_text, ko_score), (idx, crop, truncated_wide)) in
                ko_results.into_iter().zip(ko_meta)
            {
                let trimmed = ko_text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let has_hangul = contains_hangul(trimmed);
                let replace = match &ko_best[idx] {
                    None => true,
                    Some(prev) => {
                        let prev_hangul = contains_hangul(&prev.text);
                        (has_hangul && !prev_hangul && ko_score >= 0.55)
                            || (has_hangul == prev_hangul && ko_score > prev.score)
                    }
                };
                if replace {
                    ko_best[idx] = Some(KoCandidate {
                        text: ko_text,
                        score: ko_score,
                        crop,
                        truncated_wide,
                    });
                }
            }
            for (idx, best_opt) in ko_best.into_iter().enumerate() {
                let Some(cand) = best_opt else {
                    continue;
                };
                let hangul_thresh = if cand.truncated_wide { 0.55 } else { 0.70 };
                let prefer_ko = (contains_hangul(&cand.text) && cand.score >= hangul_thresh)
                    || best_text[idx].trim().is_empty()
                    || (is_non_cad_script_in(&best_text[idx])
                        && !is_non_cad_script_in(&cand.text)
                        && cand.score >= 0.70);
                if prefer_ko {
                    best_text[idx] = restore_hangul_spaces_from_pixels(&cand.text, &cand.crop);
                    best_conf[idx] = cand.score;
                    best_crop[idx] = cand.crop;
                }
            }
        }

        // Phase 4: pixel-topology verification for slashed diameter glyphs (Ø / ø).
        for idx in 0..count {
            best_text[idx] = verify_slashed_diameter_glyphs(&best_text[idx], &best_crop[idx]);
        }

        // Phase 4b: recover stacked asymmetric tolerances inside Wide single-box crops.
        let mut split_meta: Vec<usize> = Vec::new();
        let mut split_crops: Vec<Arc<RgbImage>> = Vec::new();
        for (idx, (_, kind)) in items.iter().enumerate() {
            if *kind != OrientationKind::Wide {
                continue;
            }
            let (cw, ch) = best_crop[idx].dimensions();
            if needs_stacked_tolerance_split(&best_text[idx], best_conf[idx], cw, ch)
                && let Some((nom_c, up_c, lo_c)) = split_stacked_tolerance_crop(&best_crop[idx])
            {
                split_meta.push(idx);
                split_crops.push(Arc::new(nom_c));
                split_crops.push(Arc::new(up_c));
                split_crops.push(Arc::new(lo_c));
            }
        }
        if !split_crops.is_empty() {
            let split_results = recognize_batch(&self.recognizer, &split_crops)?;
            for (meta_i, &idx) in split_meta.iter().enumerate() {
                let base = meta_i * 3;
                if let (Some((nom_t, nom_c)), Some((up_t, up_c)), Some((lo_t, lo_c))) = (
                    split_results.get(base),
                    split_results.get(base + 1),
                    split_results.get(base + 2),
                ) {
                    let min_c = nom_c.min(*up_c).min(*lo_c);
                    if min_c >= 0.65
                        && let Some(nom_clean) = parse_clean_nominal_text(nom_t)
                        && let Some((up_clean, up_val)) = parse_deviation_text(up_t)
                        && let Some((lo_clean, lo_val)) = parse_deviation_text(lo_t)
                        && lo_val < up_val
                    {
                        best_text[idx] = format!("{nom_clean} {up_clean}/{lo_clean}");
                        best_conf[idx] = min_c;
                    }
                }
            }
        }

        Ok((0..count)
            .map(|idx| {
                let text = best_text[idx].trim().to_owned();
                let has_text = !text.is_empty();
                let confidence = (best_conf[idx] >= 0.0).then_some(best_conf[idx]);
                RecognizedCrop {
                    text: has_text.then_some(text),
                    confidence,
                }
            })
            .collect())
    }

    fn recognize_chunk(
        &self,
        items: &[(&Detection, Arc<RgbImage>, OrientationKind)],
    ) -> Result<Vec<Region>, OcrError> {
        let crop_items: Vec<(Arc<RgbImage>, OrientationKind)> = items
            .iter()
            .map(|(_, crop, kind)| (crop.clone(), *kind))
            .collect();
        let outputs = self.recognize_crops(&crop_items)?;
        Ok(items
            .iter()
            .zip(outputs)
            .map(|((det, _, _), rec)| Region {
                ocr_source: None,
                text: rec.text,
                polygon: det
                    .bbox
                    .points
                    .iter()
                    .map(|p| Point { x: p.x, y: p.y })
                    .collect(),
                detection_confidence: Some(det.score),
                recognition_confidence: rec.confidence,
            })
            .collect())
    }
}

impl OarEngine {
    fn recognize_with_chunk_size(
        &self,
        image: &RgbImage,
        chunk_size: usize,
        mut on_progress: Option<&mut dyn FnMut(OcrProgress)>,
    ) -> Result<Vec<Region>, OcrError> {
        let mut timing = crate::StageTimer::start();
        self.gpu_detector.begin_page();
        self.gpu_orientation.begin_page();
        self.gpu_recognizer.begin_page();
        let (w, h) = image.dimensions();
        let tile = std::cell::OnceCell::new();
        let det_result = self.gpu_detector.route(
            adaptive::tiles(w, h),
            |gpu, probe| {
                let input = if probe {
                    tile.get_or_init(|| {
                        let (tw, th) = (w.min(WINDOW), h.min(WINDOW));
                        imageops::crop_imm(image, (w - tw) / 2, (h - th) / 2, tw, th).to_image()
                    })
                } else {
                    image
                };
                let detect = |detector: &TextDetectionPredictor| {
                    detector
                        .predict_refs(&[input])
                        .map_err(|error| OcrError::Prediction(error.to_string()))
                };
                if let Some(detector) = gpu {
                    return detect(detector);
                }
                let mut cpu = self
                    .detector
                    .lock()
                    .map_err(|_| init_error("CPU detector lock"))?;
                let detector = match cpu.as_ref() {
                    Some(model) => model,
                    None => cpu.insert((self.rebuild_detector)()?),
                };
                let result = detect(detector);
                if probe {
                    *cpu = None;
                }
                result
            },
            |a, b| {
                a.detections.len() == b.detections.len()
                    && a.detections.iter().zip(&b.detections).all(|(x, y)| {
                        x.len() == y.len() && x.iter().zip(y).all(|(l, r)| detection_agrees(l, r))
                    })
            },
        )?;
        drop(tile);
        timing.mark("detect");
        let detections: &[Detection] = det_result
            .detections
            .first()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if detections.is_empty() {
            return Ok(Vec::new());
        }

        let mut valid_items = Vec::with_capacity(detections.len());
        for det in detections {
            match crop_region(image, &det.bbox) {
                Ok((crop, raw_dims)) if raw_dims.0 > 0 && raw_dims.1 > 0 => {
                    let kind = classify_box_aspect(&det.bbox.points, raw_dims);
                    valid_items.push((det, Arc::new(crop), kind));
                }
                Ok(_) | Err(_) => continue,
            }
        }
        if valid_items.is_empty() {
            return Ok(Vec::new());
        }

        valid_items.sort_by_key(|(det, _, _)| polygon_scan_key(&det.bbox.points));

        let total = valid_items.len();
        let effective_chunk = chunk_size.max(1);
        if let Some(cb) = on_progress.as_deref_mut() {
            let polygons = valid_items
                .iter()
                .map(|(det, _, _)| {
                    det.bbox
                        .points
                        .iter()
                        .map(|p| Point { x: p.x, y: p.y })
                        .collect()
                })
                .collect();
            cb(OcrProgress::Detected {
                polygons,
                chunk_size: effective_chunk,
            });
        }

        timing.mark("crop");
        let mut all_regions = Vec::with_capacity(total);
        let mut processed = 0usize;
        for chunk in valid_items.chunks(effective_chunk) {
            let mut chunk_regions = self.recognize_chunk(chunk)?;
            timing.mark("recognize");
            self.refine_scan(image, &mut chunk_regions)?;
            for region in &mut chunk_regions {
                precision::diameter(image, region);
            }
            processed += chunk.len();
            timing.mark("refine");
            if let Some(cb) = on_progress.as_deref_mut() {
                all_regions.extend(chunk_regions.iter().cloned());
                cb(OcrProgress::Batch {
                    regions: chunk_regions,
                    processed,
                    total,
                });
            } else {
                all_regions.extend(chunk_regions);
            }
        }

        self.check_fragments(image, &mut all_regions)?;
        self.join_fragments(image, &mut all_regions)?;
        self.recover_unread(image, &mut all_regions)?;
        timing.mark("recover");
        Ok(all_regions)
    }
}

impl OcrEngine for OarEngine {
    fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        self.recognize_with_chunk_size(image, usize::MAX, None)
    }

    fn recognize_crop(&self, crop: &RgbImage) -> Result<Option<(String, f32)>, OcrError> {
        let (w, h) = crop.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let padded = Arc::new(pad_border(crop, CROP_BORDER_PX));
        // For tall or square manual crops, test all 4 rotations so vertical CAD text is read cleanly.
        let kind = if (h as f32) >= 0.75 * (w as f32) {
            OrientationKind::Square
        } else {
            OrientationKind::Wide
        };
        let mut results = self.recognize_crops(&[(padded, kind)])?;
        Ok(results
            .pop()
            .and_then(|rec| rec.text.map(|t| (t, rec.confidence.unwrap_or(0.0)))))
    }

    fn recognize_streaming(
        &self,
        image: &RgbImage,
        on_progress: &mut dyn FnMut(OcrProgress),
    ) -> Result<Vec<Region>, OcrError> {
        self.recognize_with_chunk_size(image, STREAM_CHUNK_SIZE, Some(on_progress))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_guards_small_uncertain_and_shifted_boxes() {
        let quad = |x, h, score| {
            Detection::new(
                BoundingBox {
                    points: vec![
                        OarPoint::new(x, 0.),
                        OarPoint::new(x + 80., 0.),
                        OarPoint::new(x + 80., h),
                        OarPoint::new(x, h),
                    ],
                },
                score,
            )
        };
        let a = quad(0., 50., 0.90);
        assert!(detection_agrees(&a, &quad(1., 50., 0.92)));
        assert!(!detection_agrees(&a, &quad(2., 50., 0.90)));
        assert!(!detection_agrees(&a, &quad(1., 50., 0.96)));
        assert!(!detection_agrees(
            &quad(0., 50., 0.83),
            &quad(1., 50., 0.84)
        ));
        assert!(!detection_agrees(&quad(0., 20., 0.9), &quad(1., 20., 0.9)));
        assert!(detection_agrees(&quad(0., 20., 0.7), &quad(0., 20., 0.7)));
    }

    fn draw_ring(
        img: &mut RgbImage,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        thickness: f32,
        slash: bool,
    ) {
        let (w, h) = img.dimensions();
        for y in 0..h {
            for x in 0..w {
                let dx = (x as f32 - cx) / rx;
                let dy = (y as f32 - cy) / ry;
                let d = (dx * dx + dy * dy).sqrt();
                let on_ring = (d - 1.0).abs() * rx.min(ry) <= thickness;
                let on_slash = slash && {
                    let dist_diag =
                        ((x as f32 - cx) + (y as f32 - cy)).abs() / std::f32::consts::SQRT_2;
                    dist_diag <= thickness * 0.9
                        && (x as f32 - cx).abs() <= rx + 2.0
                        && (y as f32 - cy).abs() <= ry + 2.0
                };
                if on_ring || on_slash {
                    img.put_pixel(x, y, Rgb([10, 10, 10]));
                }
            }
        }
    }

    fn draw_eight(img: &mut RgbImage, cx: f32, cy: f32, r: f32) {
        draw_ring(img, cx, cy - r * 0.8, r * 0.85, r * 0.8, 1.5, false);
        draw_ring(img, cx, cy + r * 0.8, r * 0.95, r * 0.85, 1.5, false);
    }

    #[test]
    fn missing_or_wrong_assets_are_rejected_before_runtime_setup() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let missing = verified_bytes(&dir.join("Cargo.toml/missing"), DET_MODEL);
        assert!(matches!(
            missing,
            Err(OcrError::Asset {
                file: DET_MODEL,
                ..
            })
        ));
        for name in [
            DET_MODEL,
            REC_MODEL,
            REC_DICT,
            KO_REC_MODEL,
            KO_REC_DICT,
            ORI_MODEL,
            DLL,
        ] {
            let invalid = verified_bytes(&dir.join("Cargo.toml"), name);
            assert!(matches!(invalid, Err(OcrError::Integrity(file)) if file == name));
        }
    }

    #[test]
    fn pad_border_preserves_corner_background_and_dimensions() {
        let mut img = RgbImage::from_pixel(10, 6, Rgb([240, 240, 240]));
        img.put_pixel(5, 3, Rgb([10, 10, 10]));
        let padded = pad_border(&img, 4);
        assert_eq!(padded.dimensions(), (18, 14));
        assert_eq!(padded.get_pixel(0, 0).0, [240, 240, 240]);
        assert_eq!(padded.get_pixel(9, 7).0, [10, 10, 10]);
    }

    #[test]
    fn box_aspect_classifies_wide_square_and_tall() {
        let rect = |w: f32, h: f32| {
            vec![
                OarPoint::new(0.0, 0.0),
                OarPoint::new(w, 0.0),
                OarPoint::new(w, h),
                OarPoint::new(0.0, h),
            ]
        };
        assert_eq!(
            classify_box_aspect(&rect(120.0, 40.0), (120, 40)),
            OrientationKind::Wide
        );
        assert_eq!(
            classify_box_aspect(&rect(45.0, 45.0), (45, 45)),
            OrientationKind::Square
        );
        assert_eq!(
            classify_box_aspect(&rect(40.0, 120.0), (120, 40)),
            OrientationKind::Tall
        );
        // Rotated near-1.5 vertical box that get_rotate_crop_image already turned horizontal.
        assert_eq!(
            classify_box_aspect(&rect(49.0, 72.0), (72, 49)),
            OrientationKind::Tall
        );
    }

    #[test]
    fn korean_fallback_uses_aspect_confidence_and_script() {
        assert!(!needs_korean_fallback("120.00±0.05", 0.99, 245, 50));
        assert!(!needs_korean_fallback("Ø20", 0.96, 92, 52));
        assert!(needs_korean_fallback("", 0.99, 92, 52));
        assert!(needs_korean_fallback("±0.1", 0.85, 100, 50));
        assert!(needs_korean_fallback("世朴 ±0.1", 0.95, 240, 52));
        // Wide box with dropped Hangul prefix triggers fallback despite high confidence.
        assert!(needs_korean_fallback("±0.1", 0.977, 228, 43));
        assert!(needs_korean_fallback("SUS304", 0.946, 254, 50));
    }

    #[test]
    fn hangul_space_restorer_checks_actual_pixel_gap() {
        let mut with_gap = RgbImage::from_pixel(140, 36, Rgb([255, 255, 255]));
        for y in 6..30 {
            for x in 10..62 {
                with_gap.put_pixel(x, y, Rgb([0, 0, 0]));
            }
            for x in 76..130 {
                with_gap.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        assert_eq!(
            restore_hangul_spaces_from_pixels("일반공차±0.1", &with_gap),
            "일반공차 ±0.1"
        );

        let mut no_gap = RgbImage::from_pixel(140, 36, Rgb([255, 255, 255]));
        for y in 6..30 {
            for x in 10..130 {
                no_gap.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        assert_eq!(
            restore_hangul_spaces_from_pixels("일반공차±0.1", &no_gap),
            "일반공차±0.1"
        );
    }

    #[test]
    fn pixel_topology_distinguishes_slashed_diameter_from_zero_and_eight() {
        // Real "020" negative control: single interior cavity per '0' -> unchanged.
        let mut zero_img = RgbImage::from_pixel(90, 44, Rgb([255, 255, 255]));
        draw_ring(&mut zero_img, 18.0, 22.0, 9.0, 14.0, 1.8, false);
        draw_ring(&mut zero_img, 44.0, 22.0, 9.0, 14.0, 1.8, false);
        draw_ring(&mut zero_img, 70.0, 22.0, 9.0, 14.0, 1.8, false);
        assert_eq!(verify_slashed_diameter_glyphs("020", &zero_img), "020");

        // Real "88" negative control: vertical cavities (|dx| < 0.14) -> unchanged.
        let mut eight_img = RgbImage::from_pixel(64, 44, Rgb([255, 255, 255]));
        draw_eight(&mut eight_img, 18.0, 22.0, 8.0);
        draw_eight(&mut eight_img, 46.0, 22.0, 8.0);
        assert_eq!(verify_slashed_diameter_glyphs("88", &eight_img), "88");

        // Slashed Ø20 -> upgraded to "Ø20".
        let mut diam_img = RgbImage::from_pixel(90, 44, Rgb([255, 255, 255]));
        draw_ring(&mut diam_img, 18.0, 22.0, 9.0, 14.0, 1.8, true);
        draw_ring(&mut diam_img, 44.0, 22.0, 9.0, 14.0, 1.8, false);
        draw_ring(&mut diam_img, 70.0, 22.0, 9.0, 14.0, 1.8, false);
        assert_eq!(verify_slashed_diameter_glyphs("020", &diam_img), "Ø20");

        // Smaller slashed ø12 -> detected as lowercase "ø12".
        let mut lower_img = RgbImage::from_pixel(90, 44, Rgb([255, 255, 255]));
        draw_ring(&mut lower_img, 18.0, 24.0, 7.0, 9.0, 1.6, true);
        draw_ring(&mut lower_img, 44.0, 22.0, 9.0, 14.0, 1.8, false);
        draw_ring(&mut lower_img, 70.0, 22.0, 9.0, 14.0, 1.8, false);
        assert_eq!(verify_slashed_diameter_glyphs("012", &lower_img), "ø12");
    }

    #[test]
    fn missing_assets_lists_absent_files_cleanly() {
        let dir = env::temp_dir().join(format!("fastocr-ocr-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(OarEngine::missing_assets(&dir).len(), 7);

        for name in REQUIRED_ASSET_FILES {
            let full = dir.join(name);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, b"stub").unwrap();
        }
        assert!(OarEngine::missing_assets(&dir).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn to_luma_and_threshold_skips_empty_and_oversized_crops_safely() {
        let empty = RgbImage::new(0, 0);
        assert!(to_luma_and_threshold(&empty).is_none());

        let oversized = RgbImage::from_pixel(2500, 2000, Rgb([255, 255, 255]));
        assert!(to_luma_and_threshold(&oversized).is_none());
    }

    #[test]
    fn crop_region_rejects_degenerate_boxes_without_panicking() {
        let img = RgbImage::from_pixel(100, 80, Rgb([255, 255, 255]));
        let empty_bbox = BoundingBox { points: vec![] };
        assert!(crop_region(&img, &empty_bbox).is_err());

        let zero_width_bbox = BoundingBox {
            points: vec![
                OarPoint::new(10.0, 10.0),
                OarPoint::new(10.0, 10.0),
                OarPoint::new(10.0, 40.0),
                OarPoint::new(10.0, 40.0),
            ],
        };
        assert!(crop_region(&img, &zero_width_bbox).is_err());
    }

    #[test]
    fn polygon_scan_key_orders_top_to_bottom_row_banded_then_left_to_right() {
        let box_at = |x: f32, y: f32| vec![OarPoint::new(x, y), OarPoint::new(x + 20.0, y + 10.0)];
        let k_low = polygon_scan_key(&box_at(10.0, 200.0));
        let k_top_right = polygon_scan_key(&box_at(300.0, 18.0));
        let k_top_left = polygon_scan_key(&box_at(20.0, 10.0));
        assert!(k_top_left < k_top_right);
        assert!(k_top_right < k_low);
    }

    #[test]
    fn split_stacked_tolerance_crop_detects_stacked_and_ignores_single_line() {
        let white = Rgb([255, 255, 255]);
        let black = Rgb([10, 10, 10]);
        let draw_block = |img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32| {
            for y in y0..y1 {
                for x in x0..x1 {
                    img.put_pixel(x, y, black);
                }
            }
        };

        // Synthetic stacked crop: tall nominal on left, two distinct stacked lines on right.
        let mut stacked = RgbImage::from_pixel(120, 48, white);
        draw_block(&mut stacked, 10, 8, 52, 40);
        draw_block(&mut stacked, 62, 8, 104, 20);
        draw_block(&mut stacked, 62, 28, 104, 40);
        assert!(split_stacked_tolerance_crop(&stacked).is_some());

        // Single-line negative control -> None.
        let mut single = RgbImage::from_pixel(120, 48, white);
        draw_block(&mut single, 10, 12, 104, 36);
        assert!(split_stacked_tolerance_crop(&single).is_none());
    }

    #[test]
    fn diameter_needs_a_slash_and_records_the_original() {
        let mut im = RgbImage::from_pixel(90, 44, Rgb([255; 3]));
        let mut r = Region {
            ocr_source: None,
            text: Some("09".into()),
            polygon: [(0., 0.), (90., 0.), (90., 44.), (0., 44.)]
                .map(|(x, y)| Point { x, y })
                .to_vec(),
            detection_confidence: Some(0.95),
            recognition_confidence: Some(0.99),
        };
        draw_ring(&mut im, 20., 22., 14., 14., 1.8, false);
        precision::diameter(&im, &mut r);
        assert_eq!(r.text.as_deref(), Some("09"));
        draw_ring(&mut im, 20., 22., 14., 14., 1.8, true);
        precision::diameter(&im, &mut r);
        assert_eq!(r.text.as_deref(), Some("Ø9"));
        assert_eq!(r.ocr_source.as_deref(), Some("09"));
        assert_eq!(r.recognition_confidence, None);
        r.text = Some("0.9".into());
        precision::diameter(&im, &mut r);
        assert_eq!(r.text.as_deref(), Some("0.9"));
    }

    #[test]
    fn high_score_does_not_override_diameter_and_loop_evidence() {
        let mut im = RgbImage::from_pixel(100, 74, Rgb([255; 3]));
        let mut r = Region {
            text: Some("60".into()),
            ocr_source: None,
            polygon: vec![Point { x: 0., y: 0. }, Point { x: 100., y: 74. }],
            detection_confidence: Some(0.99),
            recognition_confidence: Some(0.999),
        };
        draw_ring(&mut im, 25., 37., 15., 24., 2., false);
        draw_ring(&mut im, 69., 26., 13., 13., 2., false);
        for y in 25..62 {
            for x in 80..84 {
                im.put_pixel(x, y, Rgb([10; 3]))
            }
        }
        precision::diameter(&im, &mut r);
        assert_eq!(r.text.as_deref(), Some("60"));
        let mut dropped = r.clone();
        dropped.text = Some("7".into());
        precision::diameter(&im, &mut dropped);
        assert_eq!(dropped.text.as_deref(), Some("7"));
        assert_eq!(dropped.recognition_confidence, None);
        draw_ring(&mut im, 25., 37., 15., 24., 2., true);
        precision::diameter(&im, &mut r);
        assert_eq!(r.text.as_deref(), Some("Ø9"));
        assert_eq!(r.recognition_confidence, None);
        assert_eq!(r.ocr_source.as_deref(), Some("60"));
    }
}
