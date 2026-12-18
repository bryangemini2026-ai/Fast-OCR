//! Annotate saved M2 JSON with parsed dimensions and YAML gauge decisions.
use std::{
    env,
    fs::File,
    io::{self, BufReader},
};

use anyhow::{Context, Result, ensure};
use fastocr_parse::parse_dimension;
use fastocr_rules::RuleEngine;
use serde_json::Value;

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = "usage: apply_rules <gauge_rules.yaml> <m2.json>";
    let rules_path = args.next().context(usage)?;
    let json_path = args.next().context(usage)?;
    ensure!(args.next().is_none(), usage);

    let engine = RuleEngine::from_yaml_file(rules_path)?;
    let mut pages: Vec<Value> = serde_json::from_reader(BufReader::new(File::open(json_path)?))?;

    for page in &mut pages {
        let regions = page
            .get_mut("regions")
            .and_then(Value::as_array_mut)
            .context("expected a regions array")?;

        let annotations: Vec<(Value, Value)> = {
            let mut parsed_regions = Vec::with_capacity(regions.len());
            for region in regions.iter() {
                let fields = region.as_object().context("expected an OCR region")?;
                ensure!(!fields.contains_key("rule_decision"), "already annotated");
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
                parsed_regions.push(parse_dimension(
                    raw,
                    score("detection_confidence")?,
                    score("recognition_confidence")?,
                ));
            }
            let decisions = engine.evaluate_page(&parsed_regions);
            parsed_regions
                .iter()
                .zip(&decisions)
                .map(|(parsed, decision)| {
                    Ok((
                        serde_json::to_value(parsed)?,
                        serde_json::to_value(decision)?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?
        };

        for (region, (dim_val, dec_val)) in regions.iter_mut().zip(annotations) {
            let fields = region.as_object_mut().context("expected an OCR region")?;
            if !fields.contains_key("dimension") {
                fields.insert("dimension".into(), dim_val);
            }
            fields.insert("rule_decision".into(), dec_val);
        }
    }

    serde_json::to_writer_pretty(io::stdout().lock(), &pages)?;
    Ok(())
}
