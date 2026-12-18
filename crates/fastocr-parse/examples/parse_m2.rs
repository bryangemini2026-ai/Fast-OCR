//! Annotate saved M2 JSON without rerunning OCR or rewriting the source.
use std::{
    env,
    fs::File,
    io::{self, BufReader},
};

use anyhow::{Context, Result, ensure};
use fastocr_parse::parse_dimension;
use serde_json::Value;

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let file = args.next().context("usage: parse_m2 <m2.json>")?;
    ensure!(args.next().is_none(), "expected one M2 JSON file");
    let mut pages: Vec<Value> = serde_json::from_reader(BufReader::new(File::open(file)?))?;
    for page in &mut pages {
        let regions = page
            .get_mut("regions")
            .and_then(Value::as_array_mut)
            .context("expected a regions array")?;
        for region in regions {
            let fields = region.as_object_mut().context("expected an OCR region")?;
            ensure!(!fields.contains_key("dimension"), "already annotated");
            let raw = match fields.get("text") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.as_str().context("invalid OCR text")?),
            };
            let score = |name: &str| -> Result<Option<f32>> {
                match fields.get(name) {
                    None | Some(Value::Null) => Ok(None),
                    Some(value) => Ok(Some(
                        value.as_f64().with_context(|| format!("invalid {name}"))? as f32,
                    )),
                }
            };
            let parsed = parse_dimension(
                raw,
                score("detection_confidence")?,
                score("recognition_confidence")?,
            );
            let annotation = serde_json::to_value(parsed)?;
            fields.insert("dimension".into(), annotation);
        }
    }
    serde_json::to_writer_pretty(io::stdout().lock(), &pages)?;
    Ok(())
}
