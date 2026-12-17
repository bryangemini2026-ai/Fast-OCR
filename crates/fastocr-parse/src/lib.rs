//! Conservative parsing of one OCR region at a time. No automatic character repair.
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MIN_CONFIDENCE: f32 = 0.80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Length,
    Diameter,
    Radius,
    Chamfer,
    Angle,
    Thread,
    GdtFrame,
    GeneralTolerance,
    Unknown,
}

/// Signed deviations from the nominal value, in the nominal value's units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tolerance {
    pub lower: f64,
    pub upper: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Parsed,
    NeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum ReviewReason {
    #[error("missing OCR text")]
    MissingText,
    #[error("missing or invalid confidence")]
    InvalidConfidence,
    #[error("low detection confidence")]
    LowDetectionConfidence,
    #[error("low recognition confidence")]
    LowRecognitionConfidence,
    #[error("ambiguous leading zero")]
    AmbiguousLeadingZero,
    #[error("unsupported or incomplete dimension")]
    UnsupportedFormat,
    #[error("malformed tolerance or invalid limits")]
    InvalidTolerance,
    #[error("drawing context required")]
    RequiresContext,
}

/// Parsed values are candidates, never inspection approval. Always check status.
#[derive(Debug, PartialEq, Serialize)]
pub struct ParsedDimension<'a> {
    pub raw_text: Option<&'a str>,
    pub kind: Kind,
    pub nominal: Option<f64>,
    pub tolerance: Option<Tolerance>,
    pub thread_pitch: Option<f64>,
    pub chamfer_angle_deg: Option<f64>,
    pub status: Status,
    pub review_reasons: Vec<ReviewReason>,
}

/// Parse the whole original string and flag unreliable scores independently of syntax.
pub fn parse_dimension(
    text: Option<&str>,
    detection_confidence: Option<f32>,
    recognition_confidence: Option<f32>,
) -> ParsedDimension<'_> {
    let mut result = match parse_notation(text) {
        Ok(value) => value,
        Err(reason) => {
            let mut value = empty(text);
            value.review_reasons.push(reason);
            value
        }
    };
    if matches!(result.kind, Kind::GdtFrame | Kind::GeneralTolerance) {
        result.review_reasons.push(ReviewReason::RequiresContext);
    }
    for (score, reason) in [
        (detection_confidence, ReviewReason::LowDetectionConfidence),
        (
            recognition_confidence,
            ReviewReason::LowRecognitionConfidence,
        ),
    ] {
        let issue = match score {
            Some(value) if (MIN_CONFIDENCE..=1.0).contains(&value) => continue,
            Some(value) if (0.0..MIN_CONFIDENCE).contains(&value) => reason,
            _ => ReviewReason::InvalidConfidence,
        };
        if !result.review_reasons.contains(&issue) {
            result.review_reasons.push(issue);
        }
    }
    if !result.review_reasons.is_empty() {
        result.status = Status::NeedsReview;
    }
    result
}

fn empty(text: Option<&str>) -> ParsedDimension<'_> {
    ParsedDimension {
        raw_text: text,
        kind: Kind::Unknown,
        nominal: None,
        tolerance: None,
        thread_pitch: None,
        chamfer_angle_deg: None,
        status: Status::Parsed,
        review_reasons: Vec::new(),
    }
}

fn parse_notation(text: Option<&str>) -> Result<ParsedDimension<'_>, ReviewReason> {
    use ReviewReason::UnsupportedFormat;
    let raw = text.map(str::trim).unwrap_or_default();
    if raw.is_empty() {
        return Err(ReviewReason::MissingText);
    }
    let normalized = raw
        .to_ascii_uppercase()
        .replace('−', "-")
        .replace("+/-", "±")
        .replace('×', "X");
    let s = normalized.as_str();
    let mut value = empty(text);
    if s.trim_start_matches(['|', ' ']).starts_with([
        '⌖', '⏥', '⟂', '⊥', '∥', '◎', '⌭', '○', '⌒', '⌓', '↗', '⏤', '⌯', '⌰',
    ]) {
        value.kind = Kind::GdtFrame;
        return Ok(value);
    }
    if s.starts_with('±') || s.starts_with("일반공차") {
        value.kind = Kind::GeneralTolerance;
        let spec = s.strip_prefix("일반공차").unwrap_or(s).trim();
        value.tolerance = Some(tolerance(without_suffix(spec, "MM"), false)?);
        return Ok(value);
    }

    let digits = if let Some(rest) = s.strip_prefix(['Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ']) {
        value.kind = Kind::Diameter;
        rest
    } else if let Some(rest) = s.strip_prefix('R') {
        value.kind = Kind::Radius;
        rest
    } else if let Some(rest) = s.strip_prefix('C') {
        value.kind = Kind::Chamfer;
        rest
    } else if let Some(rest) = s.strip_prefix('M') {
        value.kind = Kind::Thread;
        rest
    } else {
        value.kind = Kind::Length;
        s
    };
    let (nominal, mut rest) = decimal(digits)?;
    value.nominal = Some(nominal);

    if value.kind == Kind::Thread {
        if nominal == 0.0 {
            return Err(UnsupportedFormat);
        }
        if !rest.is_empty() {
            let (pitch, tail) = decimal(rest.strip_prefix('X').ok_or(UnsupportedFormat)?)?;
            if pitch == 0.0 || !tail.is_empty() {
                return Err(UnsupportedFormat);
            }
            value.thread_pitch = Some(pitch);
        }
        return Ok(value);
    }
    if let Some(angle) = rest.strip_prefix('X') {
        let (degrees, tail) = decimal(angle)?;
        if !matches!(value.kind, Kind::Length | Kind::Chamfer)
            || tail != "°"
            || degrees <= 0.0
            || degrees >= 180.0
        {
            return Err(UnsupportedFormat);
        }
        value.kind = Kind::Chamfer;
        value.chamfer_angle_deg = Some(degrees);
        return Ok(value);
    }
    if let Some(after_degree) = rest.strip_prefix('°') {
        if value.kind != Kind::Length {
            return Err(UnsupportedFormat);
        }
        value.kind = Kind::Angle;
        rest = after_degree.trim_start();
    } else {
        rest = rest.strip_prefix("MM").unwrap_or(rest).trim_start();
    }
    if !rest.is_empty() {
        if !rest.starts_with(['±', '+', '-', '0']) {
            return Err(UnsupportedFormat);
        }
        let angle = value.kind == Kind::Angle;
        let spec = if angle {
            rest
        } else {
            without_suffix(rest, "MM")
        };
        value.tolerance = Some(tolerance(spec, angle)?);
    }
    Ok(value)
}

fn without_suffix<'a>(s: &'a str, suffix: &str) -> &'a str {
    s.strip_suffix(suffix).unwrap_or(s).trim_end()
}

/// Read one finite unsigned decimal without collapsing spaces between digits.
fn decimal(input: &str) -> Result<(f64, &str), ReviewReason> {
    let s = input.trim_start();
    let end = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (number, tail) = s.split_at(end);
    let integer = number.split_once('.').map_or(number, |(whole, _)| whole);
    if integer.len() > 1 && integer.starts_with('0') {
        return Err(ReviewReason::AmbiguousLeadingZero);
    }
    if number.ends_with('.') || number.bytes().filter(u8::is_ascii_digit).count() > 15 {
        return Err(ReviewReason::UnsupportedFormat);
    }
    let value = number
        .parse::<f64>()
        .map_err(|_| ReviewReason::UnsupportedFormat)?;
    Ok((value, tail.trim_start()))
}

fn deviation(input: &str, angle: bool) -> Result<(f64, &str), ReviewReason> {
    let signed = input.strip_prefix(['+', '-']);
    let (value, tail) =
        decimal(signed.unwrap_or(input)).map_err(|_| ReviewReason::InvalidTolerance)?;
    if signed.is_none() && value != 0.0 {
        return Err(ReviewReason::InvalidTolerance);
    }
    let tail = if angle {
        tail.strip_prefix('°').unwrap_or(tail).trim_start()
    } else {
        tail
    };
    let value = if value == 0.0 {
        0.0
    } else if input.starts_with('-') {
        -value
    } else {
        value
    };
    Ok((value, tail))
}

fn tolerance(input: &str, angle: bool) -> Result<Tolerance, ReviewReason> {
    use ReviewReason::InvalidTolerance;
    if let Some(magnitude) = input.strip_prefix('±') {
        let magnitude = if angle {
            without_suffix(magnitude, "°")
        } else {
            magnitude
        };
        let (width, tail) = decimal(magnitude).map_err(|_| InvalidTolerance)?;
        if !tail.is_empty() || width == 0.0 {
            return Err(InvalidTolerance);
        }
        return Ok(Tolerance {
            lower: -width,
            upper: width,
        });
    }
    let (upper, rest) = deviation(input, angle)?;
    let second = match rest.strip_prefix('/') {
        Some(lower) => lower.trim_start(),
        None if input.starts_with('+') && rest.starts_with('-') => rest,
        None => return Err(InvalidTolerance),
    };
    let (lower, tail) = deviation(second, angle)?;
    if !tail.is_empty() || lower >= upper {
        return Err(InvalidTolerance);
    }
    Ok(Tolerance { lower, upper })
}
