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

const GDT_SYMBOLS: [char; 14] = [
    '⌖', '⏥', '⟂', '⊥', '∥', '◎', '⌭', '○', '⌒', '⌓', '↗', '⏤', '⌯', '⌰',
];
const DIM_SYMBOLS: [char; 13] = [
    'Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ', '±', '°', '□', '⌴', '⌵', '↧',
];
const KOREAN_NON_DIM_KEYWORDS: [&str; 35] = [
    "도면",
    "도번",
    "품명",
    "품번",
    "부품",
    "재질",
    "소재",
    "척도",
    "축척",
    "일자",
    "날짜",
    "작성",
    "설계",
    "검토",
    "승인",
    "개정",
    "버전",
    "수량",
    "중량",
    "질량",
    "표면",
    "조도",
    "열처리",
    "경도",
    "도금",
    "도장",
    "각법",
    "단면",
    "상세",
    "비고",
    "주석",
    "페이지",
    "시트",
    "규격",
    "주식회사",
];
const KOREAN_DIM_QUALIFIERS: [&str; 13] = [
    "일반공차",
    "공차",
    "깊이",
    "관통",
    "모따기",
    "반지름",
    "지름",
    "나사",
    "탭",
    "피치",
    "등간격",
    "양측",
    "대칭",
];
const ENGLISH_NON_DIM_TOKENS: [&str; 48] = [
    "SCALE", "DATE", "REV", "REVISION", "DWG", "DRW", "DRAWING", "PART", "ITEM", "SHEET", "PAGE",
    "QTY", "WEIGHT", "MASS", "MATL", "MATERIAL", "FINISH", "COATING", "HEAT", "HRC", "HRB", "HV",
    "HB", "ISO", "ASME", "ANSI", "JIS", "DIN", "ASTM", "MIL", "PN", "SN", "VER", "VERSION", "DOC",
    "SPEC", "NOTE", "NOTES", "DETAIL", "SECTION", "VIEW", "FIG", "TABLE", "ZONE", "TEL", "FAX",
    "NO", "RA",
];
const ROUGHNESS_TOKENS: [&str; 2] = ["RZ", "RY"];
const MATERIAL_PREFIXES: [&str; 15] = [
    "SPCC", "SPHC", "SECC", "SGCC", "SCM", "SKD", "SKH", "SUS", "STS", "FCD", "SS", "SM", "AL",
    "FC", "MC",
];
const PAPER_SIZES: [&str; 11] = [
    "A0", "A1", "A2", "A3", "A4", "B0", "B1", "B2", "B3", "B4", "B5",
];
const ASCII_DIM_QUALIFIERS: [&str; 18] = [
    "MM", "CM", "IN", "INCH", "MAX", "MIN", "REF", "TYP", "THRU", "DP", "DEPTH", "BCD", "PCD",
    "UNC", "UNF", "UNEF", "EQ", "SP",
];
const DIM_WORD_PREFIXES: [&str; 6] = ["DEPTH", "MAX", "MIN", "REF", "SQ", "DP"];
const PIPE_THREAD_PREFIXES: [&str; 8] = ["NPT", "PT", "PF", "PS", "RC", "RP", "TR", "G"];

/// Return `true` only when a parsed OCR region represents or plausibly depicts a drawing dimension,
/// tolerance, thread, or GD&T callout—filtering out title-block labels, notes, materials, and noise.
/// True for drawing-frame zone labels (1-2 digit numbers or 1-2 letters such as `3`, `12`, `B`)
/// whose center lies within 6% of a page edge, where border position marks are printed.
pub fn is_border_position_label(
    raw_text: Option<&str>,
    center_x: f64,
    center_y: f64,
    page_w: f64,
    page_h: f64,
) -> bool {
    const BORDER_FRACTION: f64 = 0.06;
    let raw = raw_text.map(str::trim).unwrap_or_default();
    let n = raw.chars().count();
    if n == 0
        || n > 2
        || !(raw.chars().all(|c| c.is_ascii_digit())
            || raw.chars().all(|c| c.is_ascii_alphabetic()))
        || page_w <= 0.0
        || page_h <= 0.0
    {
        return false;
    }
    center_x < page_w * BORDER_FRACTION
        || center_x > page_w * (1.0 - BORDER_FRACTION)
        || center_y < page_h * BORDER_FRACTION
        || center_y > page_h * (1.0 - BORDER_FRACTION)
}

pub fn is_dimension_related(parsed: &ParsedDimension<'_>) -> bool {
    let raw = parsed.raw_text.map(str::trim).unwrap_or_default();
    if raw.is_empty() {
        return false;
    }
    if raw.chars().any(|c| GDT_SYMBOLS.contains(&c)) {
        return true;
    }
    if !raw.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    if raw.chars().count() > 40 || is_numbered_note(raw) {
        return false;
    }

    let upper = raw
        .to_ascii_uppercase()
        .replace('−', "-")
        .replace("+/-", "±")
        .replace('×', "X");

    if is_non_dimension_metadata(raw, &upper) {
        return false;
    }
    if parsed.kind != Kind::Unknown {
        return true;
    }
    if raw.chars().any(|c| DIM_SYMBOLS.contains(&c)) {
        return true;
    }
    if KOREAN_DIM_QUALIFIERS.iter().any(|kw| raw.contains(kw)) {
        return true;
    }
    if !upper.is_ascii() {
        return false;
    }

    let s = upper.trim();
    if parsed
        .review_reasons
        .contains(&ReviewReason::AmbiguousLeadingZero)
    {
        return true;
    }
    if is_misread_zero_numeric(s) || is_signed_deviation_fragment(s) || is_bracketed_dimension(s) {
        return true;
    }
    if is_quantity_prefixed_dimension(s)
        || is_numeric_start_dimension(s)
        || is_prefixed_dimension(s)
    {
        return true;
    }
    false
}

fn is_numbered_note(raw: &str) -> bool {
    let digits = raw.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return false;
    }
    let Some(&sep) = raw.as_bytes().get(digits) else {
        return false;
    };
    if !matches!(sep, b'.' | b')') {
        return false;
    }
    let after = &raw[digits + 1..];
    if after.trim().is_empty() {
        return false;
    }
    if sep == b')' {
        return true;
    }
    after.starts_with(char::is_whitespace) || !after.as_bytes()[0].is_ascii_digit()
}

fn is_non_dimension_metadata(raw: &str, upper: &str) -> bool {
    if !raw.contains("일반공차")
        && (KOREAN_NON_DIM_KEYWORDS.iter().any(|kw| raw.contains(kw)) || raw.contains("회사"))
    {
        return true;
    }

    let tokens: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();
    if tokens.iter().any(|tok| {
        ENGLISH_NON_DIM_TOKENS.contains(tok)
            || ROUGHNESS_TOKENS.contains(tok)
            || is_material_grade_token(tok)
    }) {
        return true;
    }

    let has_explicit_dim_symbol = raw.chars().any(|c| DIM_SYMBOLS.contains(&c));
    if has_explicit_dim_symbol || raw.contains("일반공차") {
        return false;
    }

    if tokens.len() == 1 && PAPER_SIZES.contains(&tokens[0]) {
        return true;
    }
    if is_scale_ratio(upper) || is_date_like(upper) || is_hyphen_serial_code(upper) {
        return true;
    }

    let digit_only_len = upper.chars().filter(|c| c.is_ascii_digit()).count();
    if digit_only_len >= 9
        && upper
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_whitespace())
    {
        return true;
    }

    upper.contains("TI-")
}

fn is_material_grade_token(tok: &str) -> bool {
    if MATERIAL_PREFIXES.iter().any(|pref| {
        tok.strip_prefix(pref)
            .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
    }) {
        return true;
    }
    let bytes = tok.as_bytes();
    if bytes.len() == 4
        && bytes[0] == b'S'
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3] == b'C'
    {
        return true;
    }
    bytes.len() == 5 && matches!(bytes[0], b'A' | b'C') && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn is_scale_ratio(upper: &str) -> bool {
    let bytes = upper.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':'
            && i > 0
            && i + 1 < bytes.len()
            && bytes[..i].iter().rev().any(u8::is_ascii_digit)
            && bytes[i + 1..].iter().any(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn is_date_like(upper: &str) -> bool {
    for tok in upper.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';'));
        for sep in ['-', '.', '/'] {
            let parts: Vec<&str> = clean.split(sep).collect();
            if parts.len() != 3 || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
                continue;
            }
            let (Ok(y), Ok(m), Ok(d)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[2].parse::<u32>(),
            ) else {
                continue;
            };
            let four_digit_year = parts[0].len() == 4 && (1900..=2199).contains(&y);
            let two_digit_padded = parts.iter().all(|p| p.len() == 2);
            if (four_digit_year || two_digit_padded)
                && (1..=12).contains(&m)
                && (1..=31).contains(&d)
            {
                return true;
            }
        }
    }
    false
}

fn is_hyphen_serial_code(upper: &str) -> bool {
    if upper.contains('/') || upper.contains('+') {
        return false;
    }
    let trimmed = upper.trim();
    if trimmed.contains(char::is_whitespace) {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() < 3
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return false;
    }
    parts
        .iter()
        .filter(|p| p.bytes().any(|b| b.is_ascii_digit()))
        .count()
        >= 2
}

fn is_misread_zero_numeric(s: &str) -> bool {
    let repaired = s.replace('O', "0");
    let mut dots = 0usize;
    let mut digits = 0usize;
    for b in repaired.bytes() {
        if b.is_ascii_digit() {
            digits += 1;
        } else if b == b'.' {
            dots += 1;
        } else {
            return false;
        }
    }
    digits > 0 && dots <= 1
}

fn is_signed_deviation_fragment(s: &str) -> bool {
    s.starts_with(['+', '-'])
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'.' | b'+' | b'-' | b'/' | b' '))
}

fn is_bracketed_dimension(s: &str) -> bool {
    let inner = s
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .or_else(|| s.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')))
        .map(str::trim);
    let Some(body) = inner else {
        return false;
    };
    if parse_dimension(Some(body), Some(0.95), Some(0.95)).kind != Kind::Unknown {
        return true;
    }
    is_numeric_start_dimension(body)
        || is_prefixed_dimension(body)
        || is_quantity_prefixed_dimension(body)
}

fn is_quantity_prefixed_dimension(s: &str) -> bool {
    let digits_len = s.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&digits_len) {
        return false;
    }
    let Ok(qty) = s[..digits_len].parse::<u32>() else {
        return false;
    };
    if !(1..=99).contains(&qty) {
        return false;
    }
    let rest = s[digits_len..].trim_start();
    let Some(after_sep) = rest.strip_prefix(['-', 'X']).map(str::trim_start) else {
        return false;
    };
    if after_sep.is_empty() {
        return false;
    }
    if parse_dimension(Some(after_sep), Some(0.95), Some(0.95)).kind != Kind::Unknown {
        return true;
    }
    is_dim_prefix_plus_digit(after_sep)
}

fn is_dim_prefix_plus_digit(s: &str) -> bool {
    ["SR", "R", "C", "M"].iter().any(|pref| {
        s.strip_prefix(pref)
            .map(str::trim_start)
            .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
    })
}

fn is_bare_fraction(s: &str) -> bool {
    let parts: Vec<&str> = s.split('/').collect();
    parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_iso_fit_spec(tail: &str) -> bool {
    let trimmed = tail.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 2 {
        return false;
    }
    parts.iter().all(|part| {
        let p = part.trim();
        let letters = p.bytes().take_while(u8::is_ascii_alphabetic).count();
        let digits = p[letters..].len();
        (1..=2).contains(&letters)
            && (1..=2).contains(&digits)
            && p[letters..].bytes().all(|b| b.is_ascii_digit())
    })
}

fn has_only_allowed_dim_tokens(tail: &str) -> bool {
    let alpha_tokens: Vec<&str> = tail
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty() && tok.bytes().any(|b| b.is_ascii_alphabetic()))
        .collect();
    !alpha_tokens.is_empty()
        && alpha_tokens
            .iter()
            .all(|tok| *tok == "X" || ASCII_DIM_QUALIFIERS.contains(tok))
}

fn is_numeric_start_dimension(s: &str) -> bool {
    let first = s.as_bytes().first().copied().unwrap_or(0);
    if !first.is_ascii_digit() && first != b'.' {
        return false;
    }
    if !is_bare_fraction(s)
        && s.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'.' | b'+' | b'-' | b'/' | b'X' | b'~' | b' '
            )
        })
    {
        return true;
    }
    let num_end = s
        .find(|c: char| !matches!(c, '0'..='9' | '.' | '/' | '-'))
        .unwrap_or(s.len());
    let tail = s[num_end..].trim_start();
    if tail.is_empty() {
        return false;
    }
    is_iso_fit_spec(tail) || has_only_allowed_dim_tokens(tail)
}

fn is_prefixed_dimension(s: &str) -> bool {
    // Metric threads with suffixes/classes (e.g. M10X1.5-6H, M8-6G, M6 TAP)
    if let Some(after_m) = s.strip_prefix('M')
        && after_m.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return true;
    }

    // Radius / spherical radius / chamfer with trailing qualifiers or partial formats
    for pref in ["SR", "R", "C"] {
        if let Some(after) = s.strip_prefix(pref) {
            let trimmed = after.trim_start();
            if trimmed.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                let tail = trimmed.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
                if tail.is_empty()
                    || tail
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'.' | b'+' | b'-' | b'/' | b'X' | b' '))
                    || has_only_allowed_dim_tokens(tail)
                    || is_iso_fit_spec(tail)
                {
                    return true;
                }
            }
        }
    }

    // Plate thickness: T=3.2, T3.2, T=2.0MM
    if let Some(after_t) = s.strip_prefix('T') {
        let mut rest = after_t.trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start();
        }
        if let Ok((_, tail)) = decimal(rest) {
            let tail = tail.trim();
            if tail.is_empty() || tail == "MM" {
                return true;
            }
        }
    }

    // CAD qualifier prefixes: MAX 10, MIN 5, DP12, DEPTH 15, SQ 10
    for kw in DIM_WORD_PREFIXES {
        if let Some(after_kw) = s.strip_prefix(kw) {
            let valid_sep = after_kw
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || b.is_ascii_digit() || *b == b'=');
            if valid_sep {
                let rest =
                    after_kw.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '=');
                if rest.bytes().any(|b| b.is_ascii_digit())
                    && (parse_dimension(Some(rest), Some(0.95), Some(0.95)).kind != Kind::Unknown
                        || is_numeric_start_dimension(rest))
                {
                    return true;
                }
            }
        }
    }

    // Pipe & trapezoidal threads: PT 1/4, PF 3/8, G1/4, TR20X4, NPT 1/2
    for pref in PIPE_THREAD_PREFIXES {
        if let Some(after) = s.strip_prefix(pref) {
            let sep_ok = after
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || b.is_ascii_digit());
            if sep_ok {
                let rest = after.trim_start();
                if rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    && rest.bytes().all(|b| {
                        matches!(
                            b,
                            b'0'..=b'9' | b'.' | b'/' | b'-' | b'X' | b'A' | b'B' | b'G' | b' '
                        )
                    })
                {
                    return true;
                }
            }
        }
    }

    false
}

#[cfg(test)]
mod border_label_tests {
    use super::is_border_position_label as b;

    #[test]
    fn border_zone_marks_are_skipped_but_inner_numbers_are_kept() {
        assert!(b(Some("3"), 500.0, 20.0, 10000.0, 7000.0));
        assert!(b(Some("B"), 30.0, 3000.0, 10000.0, 7000.0));
        assert!(b(Some("12"), 9900.0, 3000.0, 10000.0, 7000.0));
        assert!(!b(Some("3"), 5000.0, 3500.0, 10000.0, 7000.0));
        assert!(!b(Some("25.4"), 500.0, 20.0, 10000.0, 7000.0));
        assert!(!b(Some("123"), 500.0, 20.0, 10000.0, 7000.0));
        assert!(!b(None, 500.0, 20.0, 10000.0, 7000.0));
    }
}
