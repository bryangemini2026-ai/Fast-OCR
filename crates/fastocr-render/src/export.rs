//! Inspection verification CSV export with UTF-8 BOM for spreadsheet compatibility.
use std::{fs::File, io::Write, path::Path};

use fastocr_parse::{Kind, Tolerance};

use crate::{
    AnnotationItem, DocumentAnnotation, NumberingOverlayItem, NumberingStyle, RenderError,
};

pub const CSV_HEADERS: [&str; 9] = [
    "페이지",
    "좌표",
    "원문",
    "유형",
    "공칭값",
    "공차",
    "계측기",
    "신뢰도",
    "검토상태",
];

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const SYMMETRIC_EPSILON: f64 = 1e-9;

pub fn write_csv<W: Write>(mut writer: W, doc: &DocumentAnnotation) -> Result<(), RenderError> {
    writer.write_all(UTF8_BOM)?;
    let mut csv = csv::Writer::from_writer(writer);
    csv.write_record(CSV_HEADERS)?;
    for page in &doc.pages {
        for item in &page.items {
            csv.write_record([
                item.page.to_string(),
                format_polygon(&item.polygon),
                item.raw_text.clone().unwrap_or_default(),
                kind_label(item.kind).to_owned(),
                item.nominal.map(format_number).unwrap_or_default(),
                format_tolerance(item),
                item.gauge.clone().unwrap_or_default(),
                format_confidence(item),
                item.status.as_str().to_owned(),
            ])?;
        }
    }
    csv.flush()?;
    Ok(())
}

pub fn write_csv_file(path: impl AsRef<Path>, doc: &DocumentAnnotation) -> Result<(), RenderError> {
    let file = File::create(path)?;
    write_csv(file, doc)
}

pub fn write_numbering_csv_file(
    path: impl AsRef<Path>,
    pages: &[(usize, Vec<NumberingOverlayItem>)],
) -> Result<(), RenderError> {
    let mut writer = File::create(path)?;
    writer.write_all(UTF8_BOM)?;
    let mut csv = csv::Writer::from_writer(writer);
    csv.write_record(["페이지", "번호", "그룹", "유형", "중복여부", "X", "Y"])?;
    for (page_num, items) in pages {
        for item in items {
            let num_str = item.number.map(|n| n.to_string()).unwrap_or_default();
            let style_str = match item.style {
                NumberingStyle::BoxedTransparent => "투명테두리박스",
                NumberingStyle::CircleTransparent => "원형테두리",
                NumberingStyle::PlainNoBackground => "배경없음숫자",
            };
            let dup_str = if item.is_duplicate { "중복" } else { "" };
            csv.write_record([
                page_num.to_string(),
                num_str,
                item.group.as_deref().unwrap_or("").to_owned(),
                style_str.to_owned(),
                dup_str.to_owned(),
                format!("{}", item.x.round() as i32),
                format!("{}", item.y.round() as i32),
            ])?;
        }
    }
    csv.flush()?;
    Ok(())
}

fn format_polygon(polygon: &[crate::Point]) -> String {
    polygon
        .iter()
        .filter(|pt| pt.x.is_finite() && pt.y.is_finite())
        .map(|pt| format!("{},{}", pt.x.round() as i32, pt.y.round() as i32))
        .collect::<Vec<_>>()
        .join(";")
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Length => "Length",
        Kind::Diameter => "Diameter",
        Kind::Radius => "Radius",
        Kind::Chamfer => "Chamfer",
        Kind::Angle => "Angle",
        Kind::Thread => "Thread",
        Kind::GdtFrame => "GdtFrame",
        Kind::GeneralTolerance => "GeneralTolerance",
        Kind::Unknown => "Unknown",
    }
}

fn format_number(value: f64) -> String {
    let clean = if value == 0.0 { 0.0 } else { value };
    let formatted = format!("{clean:.6}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn format_signed(value: f64) -> String {
    if value.abs() <= SYMMETRIC_EPSILON {
        "0".to_owned()
    } else if value > 0.0 {
        format!("+{}", format_number(value))
    } else {
        format!("-{}", format_number(-value))
    }
}

fn format_tolerance(item: &AnnotationItem) -> String {
    if let Some(Tolerance { lower, upper }) = item.tolerance {
        if (lower + upper).abs() <= SYMMETRIC_EPSILON {
            format!("±{}", format_number(upper))
        } else {
            format!("{}/{}", format_signed(upper), format_signed(lower))
        }
    } else if let Some(hw) = item.applied_tolerance_plus_minus {
        format!("±{} (일반공차)", format_number(hw))
    } else {
        String::new()
    }
}

fn format_confidence(item: &AnnotationItem) -> String {
    match (item.detection_confidence, item.recognition_confidence) {
        (Some(det), Some(rec)) if (0.0..=1.0).contains(&det) && (0.0..=1.0).contains(&rec) => {
            format!("{:.4}", det.min(rec))
        }
        _ => String::new(),
    }
}
