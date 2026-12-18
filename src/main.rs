//! M0 single-image probe. Only JSON goes to stdout.
use std::{env, io};

use anyhow::{Context, Result, ensure};
use fastocr_ocr::{OarEngine, OcrEngine};
use serde_json::json;

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let input = args.next().context("usage: m0-spike <image>")?;
    ensure!(args.next().is_none(), "expected one image");
    let image = image::ImageReader::open(input)?
        .with_guessed_format()?
        .decode()?
        .into_rgb8();
    let engine = OarEngine::load("local-assets")?;
    let result = json!({
        "width_px": image.width(),
        "height_px": image.height(),
        "regions": engine.recognize(&image)?,
    });
    serde_json::to_writer_pretty(io::stdout().lock(), &result)?;
    Ok(())
}
