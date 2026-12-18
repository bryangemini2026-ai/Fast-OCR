//! Inspect a TIFF without loading any OCR model. The output directory must be new.
use std::{env, fs, io::BufReader, path::PathBuf};

use anyhow::{Context, Result, ensure};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = "usage: export_pages <input.tiff> <new-output-directory>";
    let input = PathBuf::from(args.next().context(usage)?);
    let output = PathBuf::from(args.next().context(usage)?);
    ensure!(args.next().is_none(), usage);
    let file = fs::File::open(&input).with_context(|| format!("open {}", input.display()))?;
    let pages = fastocr_preprocess::pages(BufReader::new(file))?;
    fs::create_dir(&output)
        .with_context(|| format!("create new directory {}", output.display()))?;
    for page in pages {
        let page = page?;
        let path = output.join(format!("page-{:04}.png", page.number));
        page.image
            .save(&path)
            .with_context(|| format!("save {}", path.display()))?;
        println!(
            "{} {}x{} dpi={:?} orientation={:?}",
            path.display(),
            page.image.width(),
            page.image.height(),
            page.dpi,
            page.source_orientation
        );
    }
    Ok(())
}
