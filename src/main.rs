//! M0 single-image probe. Only JSON goes to stdout.
use std::{env, io, path::Path};

use anyhow::{Context, Result, ensure};
use oar_ocr::{
    core::inference::set_ort_environment,
    prelude::{OAROCRBuilder, TextRegion, load_image},
};
use serde_json::{Value, json};

fn region_json(region: &TextRegion, detection: Option<f32>) -> Value {
    json!({
        "text": region.text,
        "polygon": region.bounding_box.points,
        "detection_confidence": detection,
        "recognition_confidence": region.confidence,
    })
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let input = args.next().context("usage: m0-spike <image>")?;
    ensure!(args.next().is_none(), "expected one image");
    // The official ORT build can emit an initialization event before the API opt-out.
    ensure!(
        env::var("ORT_DISABLE_TELEMETRY").as_deref() == Ok("1"),
        "set ORT_DISABLE_TELEMETRY=1 before starting m0-spike"
    );
    let image = load_image(&input)?;
    let assets = Path::new("local-assets");
    let dll = assets.join("onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll");
    let runtime = ort::init_from(dll.canonicalize().context("missing ONNX Runtime DLL")?)?
        .with_telemetry(false)
        .build()?;
    set_ort_environment(runtime)?;
    let ocr = OAROCRBuilder::new(
        assets.join("det.onnx"),
        assets.join("rec.onnx"),
        assets.join("ppocrv5_dict.txt"),
    )
    .build()?;
    let page = ocr
        .predict_with_rows(&[image])?
        .pop()
        .context("no OCR page")?;
    let regions = &page.page.text_regions;
    ensure!(
        regions.len() == page.detection_scores.len(),
        "unaligned scores"
    );
    let output: Vec<_> = regions
        .iter()
        .zip(page.detection_scores)
        .map(|(region, score)| region_json(region, score))
        .collect();
    let result = json!({
        "width_px": page.page.input_img.width(),
        "height_px": page.page.input_img.height(),
        "regions": output,
    });
    serde_json::to_writer_pretty(io::stdout().lock(), &result)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oar_ocr::processors::{BoundingBox, Point};

    #[test]
    fn preserves_polygon_and_separate_scores_even_when_recognition_is_missing() {
        let mut region = TextRegion::new(BoundingBox::new(vec![
            Point::new(1.5, 2.0),
            Point::new(8.0, 2.0),
            Point::new(8.0, 5.0),
            Point::new(1.5, 5.0),
        ]));
        let missing = region_json(&region, Some(0.75));
        assert_eq!(missing["polygon"][0], json!({"x":1.5,"y":2.0}));
        assert_eq!(missing["detection_confidence"], 0.75);
        assert!(missing["text"].is_null());
        assert!(missing["recognition_confidence"].is_null());
        region.text = Some("Ø20".into());
        region.confidence = Some(0.5);
        let read = region_json(&region, Some(0.75));
        assert_eq!(read["text"], "Ø20");
        assert_eq!(read["recognition_confidence"], 0.5);
        assert_eq!(read["detection_confidence"], 0.75);
    }
}
