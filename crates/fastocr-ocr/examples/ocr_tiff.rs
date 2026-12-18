//! Offline smoke test. Emit JSON only after every TIFF page succeeds.
use std::{
    env,
    fs::File,
    io::{self, BufReader},
};

use anyhow::{Context, Result, ensure};
use fastocr_ocr::{OarEngine, recognize_tiff};

fn main() -> Result<()> {
    let usage = "usage: ocr_tiff <input.tiff> <local-assets>";
    let mut args = env::args_os().skip(1);
    let input = args.next().context(usage)?;
    let assets = args.next().context(usage)?;
    ensure!(args.next().is_none(), usage);
    let reader = BufReader::new(File::open(input)?);
    let engine = OarEngine::load(assets)?;
    let pages = recognize_tiff(&engine, reader)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &pages)?;
    Ok(())
}
