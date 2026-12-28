//! Conservative parsing of one OCR region at a time. No automatic character repair.
mod metadata;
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
    #[error("square-bracketed critical dimension")]
    BoxedCritical,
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
    let raw = text.map(str::trim).unwrap_or_default();
    let inner = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .or_else(|| raw.strip_prefix('［').and_then(|s| s.strip_suffix('］')))
        .filter(|s| s.bytes().any(|b| b.is_ascii_digit()));
    let mut extra_requires_context = false;
    let notation_slice: Option<&str> = text.map(|raw_str| {
        let mut s = raw_str.trim();
        let unbracketed = s
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .or_else(|| s.strip_prefix('［').and_then(|v| v.strip_suffix('］')))
            .filter(|v| v.bytes().any(|b| b.is_ascii_digit()));
        if let Some(u) = unbracketed {
            s = u.trim();
        }
        if let Some((body, had_ctx)) = strip_leading_korean_depth_callout(s) {
            if had_ctx {
                extra_requires_context = true;
            }
            return body;
        }
        s
    });
    let mut result = match parse_notation(notation_slice) {
        Ok(value) => value,
        Err(reason) => {
            let mut value = empty(text);
            value.review_reasons.push(reason);
            value
        }
    };
    result.raw_text = text;
    if inner.is_some() {
        // A framed value cannot establish a tolerance for the entire sheet.
        if result.kind == Kind::GeneralTolerance {
            result = empty(text);
        }
        result.raw_text = text;
        result.review_reasons.push(ReviewReason::BoxedCritical);
    }
    if result.kind == Kind::Thread && raw.contains(',') {
        extra_requires_context = true;
    }
    if (matches!(result.kind, Kind::GdtFrame | Kind::GeneralTolerance) || extra_requires_context)
        && !result
            .review_reasons
            .contains(&ReviewReason::RequiresContext)
    {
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

fn strip_trailing_korean_dim_suffix(input: &str) -> &str {
    let mut s = input.trim_end();
    loop {
        let prev = s;
        if let Some(before) = s.strip_suffix("이하").or_else(|| s.strip_suffix("이상")) {
            s = before.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
            continue;
        }
        if let Some(before_unit) = s.strip_suffix("개소") {
            let trimmed = before_unit.trim_end();
            let digit_count = trimmed.bytes().rev().take_while(u8::is_ascii_digit).count();
            if (1..=2).contains(&digit_count) {
                let before_digits = &trimmed[..trimmed.len() - digit_count];
                s = before_digits.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
                continue;
            }
        }
        if s == prev {
            break;
        }
    }
    s
}

fn strip_leading_korean_depth_callout(input: &str) -> Option<(&str, bool)> {
    const DEPTH_PREFIXES: [&str; 4] = ["엔드밀깊이", "탭깊이", "드릴깊이", "깊이"];
    let trimmed = input.trim();
    for pref in DEPTH_PREFIXES {
        if let Some(after_pref) = trimmed.strip_prefix(pref) {
            let sep_ok = after_pref
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == ':' || c == '：');
            if !sep_ok {
                continue;
            }
            let mut body =
                after_pref.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：');
            for tail_note in [
                "관통하지 말것",
                "관통하지말것",
                "관통 금지",
                "관통금지",
                "관통",
            ] {
                if let Some(before_note) = body.trim_end().strip_suffix(tail_note) {
                    body = before_note.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
                }
            }
            if !body.is_empty() {
                return Some((body, true));
            }
        }
    }
    None
}

fn has_five_or_more_integer_digits(raw: &str, parsed: &ParsedDimension<'_>) -> bool {
    if parsed.kind == Kind::GdtFrame {
        return false;
    }
    if parsed.nominal.is_some_and(|v| v.abs() >= 10_000.0) {
        return true;
    }
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let preceded_by_dot = i > 0 && bytes[i - 1] == b'.';
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if !preceded_by_dot && (i - start) >= 5 {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn parse_notation(text: Option<&str>) -> Result<ParsedDimension<'_>, ReviewReason> {
    use ReviewReason::UnsupportedFormat;
    let raw_full = text.map(str::trim).unwrap_or_default();
    let raw = strip_trailing_korean_dim_suffix(raw_full);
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
    if is_gdt_callout(raw, s) {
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
            if let Some(after_comma) = rest.strip_prefix(',') {
                const THREAD_NOTE_KWS: [&str; 6] = ["탭", "깊이", "관통", "개소", "이상", "이하"];
                if THREAD_NOTE_KWS.iter().any(|kw| after_comma.contains(kw)) {
                    return Ok(value);
                }
                return Err(UnsupportedFormat);
            }
            let (pitch, tail) = decimal(rest.strip_prefix('X').ok_or(UnsupportedFormat)?)?;
            if pitch == 0.0 {
                return Err(UnsupportedFormat);
            }
            value.thread_pitch = Some(pitch);
            if !tail.is_empty() {
                if let Some(after_comma) = tail.strip_prefix(',') {
                    const THREAD_NOTE_KWS: [&str; 6] =
                        ["탭", "깊이", "관통", "개소", "이상", "이하"];
                    if THREAD_NOTE_KWS.iter().any(|kw| after_comma.contains(kw)) {
                        return Ok(value);
                    }
                }
                return Err(UnsupportedFormat);
            }
        }
        return Ok(value);
    }
    if let Some(after_x) = rest.strip_prefix('X') {
        // Equal-pitch chain expression: e.g. "217.0X2 = 434.0", "50×4=200"
        if value.kind == Kind::Length {
            let count_trimmed = after_x.trim_start();
            let count_len = count_trimmed.bytes().take_while(u8::is_ascii_digit).count();
            if count_len > 0
                && let Ok(count) = count_trimmed[..count_len].parse::<u64>()
                && count >= 2
            {
                let after_count = count_trimmed[count_len..].trim_start();
                if let Some(after_eq) = after_count.strip_prefix('=') {
                    let (total, tail) = decimal(after_eq)?;
                    value.nominal = Some(total);
                    rest = tail;
                } else {
                    let (degrees, tail) = decimal(after_x)?;
                    if tail != "°" || degrees <= 0.0 || degrees >= 180.0 {
                        return Err(UnsupportedFormat);
                    }
                    value.kind = Kind::Chamfer;
                    value.chamfer_angle_deg = Some(degrees);
                    return Ok(value);
                }
            } else {
                let (degrees, tail) = decimal(after_x)?;
                if tail != "°" || degrees <= 0.0 || degrees >= 180.0 {
                    return Err(UnsupportedFormat);
                }
                value.kind = Kind::Chamfer;
                value.chamfer_angle_deg = Some(degrees);
                return Ok(value);
            }
        } else {
            let (degrees, tail) = decimal(after_x)?;
            if value.kind != Kind::Chamfer || tail != "°" || degrees <= 0.0 || degrees >= 180.0 {
                return Err(UnsupportedFormat);
            }
            value.chamfer_angle_deg = Some(degrees);
            return Ok(value);
        }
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

const GDT_SYMBOLS: [char; 15] = [
    '⌖', '⏥', '⟂', '⊥', '∥', '◎', '⌭', '○', '⌒', '⌓', '↗', '⏤', '⌯', '⌰', '⊕',
];
const DIAMETER_CHARS: [char; 7] = ['Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ'];
const DIM_SYMBOLS: [char; 13] = [
    'Ø', 'ø', '⌀', '∅', 'Φ', 'φ', 'ϕ', '±', '°', '□', '⌴', '⌵', '↧',
];
const KOREAN_NON_DIM_KEYWORDS: [&str; 47] = [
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
    "투영",
    "상세",
    "비고",
    "주석",
    "주기",
    "용접",
    "피막",
    "방사선",
    "색상",
    "리스트",
    "거칠기",
    "전처리",
    "초벌",
    "육안검사",
    "대체",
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
const GDT_NON_DATUM_TOKENS: [&str; 22] = [
    "MM", "CM", "IN", "SQ", "DP", "EQ", "SP", "RA", "RZ", "RY", "NO", "ID", "OD", "PCD", "BCD",
    "MAX", "MIN", "REF", "TYP", "UNC", "UNF", "PT",
];
const NOTES_SECTION_HEADERS: [&str; 11] = [
    "주기",
    "주석",
    "비고",
    "특기사항",
    "일반사항",
    "주의사항",
    "참고사항",
    "NOTE",
    "NOTES",
    "GENERALNOTE",
    "GENERALNOTES",
];

/// Axis-aligned pixel bounding box `(x0, y0, x1, y1)`.
pub type BBox = (f32, f32, f32, f32);

/// OCR region text paired with its axis-aligned bounding box.
pub type TextRegionBox<'a> = (Option<&'a str>, BBox);

/// Axis-aligned exclusion rectangle in page pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExclusionZone {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl ExclusionZone {
    pub fn contains_center(&self, cx: f32, cy: f32) -> bool {
        cx.is_finite()
            && cy.is_finite()
            && cx >= self.x0
            && cx <= self.x1
            && cy >= self.y0
            && cy <= self.y1
    }
}

fn strip_non_modifier_parens(s: &str) -> (String, bool) {
    let mut out = String::with_capacity(s.len());
    let mut stripped = false;
    let mut rest = s;
    while let Some(open_idx) = rest.find('(') {
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 1..];
        if let Some(close_idx) = after_open.find(')') {
            let inner = after_open[..close_idx].trim();
            if matches!(inner, "M" | "L" | "P" | "S") {
                out.push('(');
                out.push_str(inner);
                out.push(')');
            } else {
                out.push(' ');
                stripped = true;
            }
            rest = &after_open[close_idx + 1..];
        } else {
            out.push('(');
            rest = after_open;
        }
    }
    out.push_str(rest);
    (out, stripped)
}

fn is_gdt_modifier_or_datum_tail(tail: &str) -> bool {
    let trimmed = tail.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut any_tok = false;
    for tok in trimmed
        .split(|c: char| c.is_whitespace() || matches!(c, '|' | '-'))
        .filter(|t| !t.is_empty())
    {
        any_tok = true;
        if matches!(tok, "(M)" | "(L)" | "(P)" | "(S)" | "Ⓜ" | "Ⓛ") {
            continue;
        }
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')'));
        if clean.is_empty()
            || clean.len() > 3
            || !clean.bytes().all(|b| b.is_ascii_uppercase())
            || GDT_NON_DATUM_TOKENS.contains(&clean)
        {
            return false;
        }
    }
    any_tok
}

fn is_gdt_tolerance_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    let num_part = trimmed
        .strip_prefix(DIAMETER_CHARS)
        .or_else(|| trimmed.strip_prefix('S'))
        .unwrap_or(trimmed)
        .trim_start();
    let end = num_part
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(num_part.len());
    let num_str = &num_part[..end];
    let tail = num_part[end..].trim();
    if !num_str.contains('.') {
        return false;
    }
    let Ok(val) = num_str.parse::<f64>() else {
        return false;
    };
    val > 0.0 && val < 5.0 && (tail.is_empty() || is_gdt_modifier_or_datum_tail(tail))
}

fn is_gdt_callout(raw: &str, s: &str) -> bool {
    if raw.chars().any(|c| GDT_SYMBOLS.contains(&c)) {
        return true;
    }
    if let Some(after_slash) = s.trim_start_matches(['|', ' ']).strip_prefix("//") {
        let rest = after_slash.trim_start();
        if rest.starts_with(DIAMETER_CHARS)
            || rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            return true;
        }
    }

    if s.contains('|') {
        let cells: Vec<&str> = s
            .split('|')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect();
        if (2..=6).contains(&cells.len()) {
            let tol_idx = cells.iter().position(|c| is_gdt_tolerance_cell(c));
            if let Some(ti) = tol_idx {
                let others_ok = cells.iter().enumerate().all(|(idx, c)| {
                    idx == ti
                        || is_gdt_modifier_or_datum_tail(c)
                        || (*c == "//")
                        || (!c.bytes().any(|b| b.is_ascii_digit()) && c.chars().count() <= 3)
                });
                if others_ok {
                    return true;
                }
            }
        }
    }

    let (cleaned, stripped_note) = strip_non_modifier_parens(s);
    let core = cleaned.trim_matches(|c: char| c.is_whitespace() || matches!(c, '|' | '[' | ']'));
    if core.is_empty() {
        return false;
    }

    // 3a / 3d: Diameter prefix + sub-5mm decimal (+ modifier/datum tail OR stripped note).
    if let Some(after_dia) = core.strip_prefix(DIAMETER_CHARS) {
        let rest = after_dia.trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let num_str = &rest[..end];
        let tail = &rest[end..];
        if num_str.contains('.')
            && let Ok(val) = num_str.parse::<f64>()
            && val > 0.0
            && val < 5.0
        {
            if !tail.trim().is_empty() && is_gdt_modifier_or_datum_tail(tail) {
                return true;
            }
            if stripped_note && val < 1.0 && tail.trim().is_empty() {
                return true;
            }
        }
    }

    // 3b: OCR 'S' replacing 'Ø' in GD&T frame (e.g. "S0.5M", "S0.1A").
    if let Some(after_s) = core.strip_prefix("S0.")
        && after_s.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        let end = after_s
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_s.len());
        let tail = &after_s[end..];
        if let Ok(val) = format!("0.{}", &after_s[..end]).parse::<f64>()
            && val > 0.0
            && val < 1.0
            && is_gdt_modifier_or_datum_tail(tail)
        {
            return true;
        }
    }

    // 3c: OCR "00.<digits>" replacing "Ø0.<digits>" inside a feature control frame (e.g. "00.4", "00.1M").
    if let Some(after_00) = core.strip_prefix("00.")
        && after_00.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        let end = after_00
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_00.len());
        let tail = after_00[end..].trim();
        if let Ok(val) = format!("0.{}", &after_00[..end]).parse::<f64>()
            && val > 0.0
            && val < 1.0
            && (tail.is_empty() || is_gdt_modifier_or_datum_tail(tail))
        {
            return true;
        }
    }

    // 3e: "0.<digits> <DATUM/MODIFIER>" (requires whitespace so bare "0.05" stays Length).
    if core.starts_with("0.") {
        let end = core
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(core.len());
        let num_str = &core[..end];
        let tail = &core[end..];
        if let Ok(val) = num_str.parse::<f64>()
            && val > 0.0
            && val < 5.0
            && tail.chars().next().is_some_and(char::is_whitespace)
            && is_gdt_modifier_or_datum_tail(tail)
        {
            return true;
        }
    }

    false
}

/// Promote standalone small tolerance regions (`0.<d>` or `Ø0.<d>`, value < 1.0, no explicit tolerance)
/// to `Kind::GdtFrame` when an adjacent left GD&T symbol compartment sits on the same baseline
/// OR when a bare sub-millimeter diameter (`Ø0.x` / `φ0.x`) sits directly below a hole/thread callout.
pub fn promote_adjacent_gdt_frames(
    regions: &[TextRegionBox<'_>],
    parsed: &mut [ParsedDimension<'_>],
) {
    let context = regions.len().min(parsed.len());
    promote_adjacent_gdt_frames_from(&regions[..context], parsed, 0);
}

/// Like [`promote_adjacent_gdt_frames`], but `parsed[k]` describes `regions[start + k]` while
/// every entry of `regions` is still used as adjacency context. Used when streaming chunks are
/// evaluated incrementally without re-parsing earlier regions.
pub fn promote_adjacent_gdt_frames_from(
    regions: &[TextRegionBox<'_>],
    parsed: &mut [ParsedDimension<'_>],
    start: usize,
) {
    let n = regions.len();
    let eligible = parsed.len().min(n.saturating_sub(start));
    let mut promote = vec![false; eligible];

    for (k, promote_flag) in promote.iter_mut().enumerate() {
        let i = start + k;
        let item = &parsed[k];
        if !matches!(item.kind, Kind::Length | Kind::Diameter)
            || item.tolerance.is_some()
            || !item.nominal.is_some_and(|v| v > 0.0 && v < 1.0)
            || !item.raw_text.is_some_and(|t| t.contains('.'))
        {
            continue;
        }
        let (x0, y0, x1, y1) = regions[i].1;
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            continue;
        }
        let h = (y1 - y0).max(8.0);
        let cy = (y0 + y1) * 0.5;

        let mut matched = false;
        for (j, (other_text, (jx0, jy0, jx1, jy1))) in regions.iter().enumerate() {
            if j == i
                || !jx0.is_finite()
                || !jy0.is_finite()
                || !jx1.is_finite()
                || !jy1.is_finite()
            {
                continue;
            }
            let ot = other_text.map(str::trim).unwrap_or_default();
            if ot.is_empty() {
                continue;
            }

            // Condition A: left GD&T symbol/frame compartment on the same baseline.
            let jcy = (jy0 + jy1) * 0.5;
            let h_gap = x0 - jx1;
            let jw = jx1 - jx0;
            let char_len = ot.chars().count();
            let is_symbol_compartment = char_len <= 3
                && (!ot.bytes().any(|b| b.is_ascii_digit())
                    || ot.chars().any(|c| !c.is_ascii_alphanumeric()));
            if is_symbol_compartment
                && (jcy - cy).abs() <= h * 0.65
                && h_gap >= -h * 0.35
                && h_gap <= h * 1.4
                && jw <= h * 2.2
            {
                matched = true;
                break;
            }

            // Condition B: bare `Kind::Diameter` < 1.0 directly under a hole/thread callout.
            if item.kind == Kind::Diameter {
                let v_gap = y0 - jy1;
                let h_overlap = x1.min(*jx1) - x0.max(*jx0);
                let min_w = (x1 - x0).min(jx1 - jx0).max(1.0);
                if v_gap >= -h * 0.35 && v_gap <= h * 1.4 && h_overlap >= min_w * 0.40 {
                    let ot_upper = ot.to_ascii_uppercase();
                    let has_hole_indicator = ot.contains("관통")
                        || ot_upper.contains("THRU")
                        || ot_upper.contains("UNC")
                        || ot_upper.contains("UNF")
                        || ot.chars().any(|c| DIAMETER_CHARS.contains(&c))
                        || ot_upper.contains('X')
                        || ot.contains('×');
                    if has_hole_indicator {
                        matched = true;
                        break;
                    }
                }
            }
        }
        *promote_flag = matched;
    }

    for (k, &should_promote) in promote.iter().enumerate() {
        if should_promote {
            let item = &mut parsed[k];
            item.kind = Kind::GdtFrame;
            item.nominal = None;
            if !item.review_reasons.contains(&ReviewReason::RequiresContext) {
                item.review_reasons.push(ReviewReason::RequiresContext);
            }
            item.status = Status::NeedsReview;
        }
    }
}

/// True when `raw_text` is a standalone drawing notes section heading (`주기`, `주석`, `비고`, `NOTES`, etc.).
pub fn is_notes_section_header(raw_text: Option<&str>) -> bool {
    let raw = raw_text.map(str::trim).unwrap_or_default();
    if raw.is_empty() {
        return false;
    }
    let normalized: String = raw
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    ':' | '.'
                        | '-'
                        | '_'
                        | '※'
                        | '*'
                        | '['
                        | ']'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '【'
                        | '】'
                        | '「'
                        | '」'
                )
        })
        .map(|c| c.to_ascii_uppercase())
        .collect();
    NOTES_SECTION_HEADERS.contains(&normalized.as_str())
}

fn is_standalone_cad_annotation_for_notes(raw: &str) -> bool {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return false;
    }
    if let Some(prefix) = compact.strip_suffix("개소")
        && (1..=2).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    let upper = compact.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    for suffix in ["PLACES", "PLC", "X"] {
        if let Some(prefix) = upper.strip_suffix(suffix)
            && (1..=2).contains(&prefix.len())
            && prefix.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if ROUGHNESS_TOKENS.contains(&upper.as_str()) {
        return true;
    }
    if (2..=6).contains(&bytes.len()) && matches!(bytes.last(), Some(b'A'..=b'C')) && {
        let num = &upper[..upper.len() - 1];
        (1..=5).contains(&num.len())
            && num.bytes().any(|b| b.is_ascii_digit())
            && num.bytes().filter(|&b| b == b'.').count() <= 1
            && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    } {
        return true;
    }
    if let Some(num) = upper
        .strip_prefix("RA")
        .or_else(|| upper.strip_prefix("RZ"))
        && !num.is_empty()
        && num.bytes().any(|b| b.is_ascii_digit())
        && num.bytes().filter(|&b| b == b'.').count() <= 1
        && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return true;
    }
    if bytes.len() == 3 && bytes[0] == b'-' && bytes[1].is_ascii_uppercase() && bytes[2] == b'-' {
        return true;
    }
    bytes.len() == 1 && bytes[0].is_ascii_uppercase()
}

fn is_likely_cad_dimension_for_notes(text: Option<&str>) -> bool {
    let raw = text.map(str::trim).unwrap_or_default();
    if raw.is_empty() || is_numbered_note(raw) {
        return false;
    }
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.contains("일반공차")
        && KOREAN_NON_DIM_KEYWORDS
            .iter()
            .any(|kw| raw.contains(kw) || compact.contains(kw))
    {
        return false;
    }
    if is_standalone_cad_annotation_for_notes(raw) {
        return true;
    }
    if raw.chars().any(|c| {
        DIAMETER_CHARS.contains(&c) || GDT_SYMBOLS.contains(&c) || matches!(c, '±' | '°' | '|')
    }) {
        return true;
    }
    let stripped = strip_trailing_korean_dim_suffix(raw);
    let upper = stripped
        .to_ascii_uppercase()
        .replace('−', "-")
        .replace('×', "X");
    let s = upper
        .trim()
        .trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')'));
    if s.is_empty() || !s.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    if ["SR", "R", "C", "M"].iter().any(|pref| {
        s.strip_prefix(pref)
            .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
    }) && !KOREAN_NON_DIM_KEYWORDS.iter().any(|kw| raw.contains(kw))
    {
        return !s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
    }
    let has_dim_marker =
        s.contains('.') || s.contains('=') || s.contains('X') || s.starts_with(['+', '-']);
    has_dim_marker
        && s.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'.' | b'+' | b'-' | b'/' | b'X' | b'=' | b'~' | b' '
            )
        })
}

/// Detect contiguous rectangular notes zones anchored at `주기` / `NOTES` section headers.
pub fn detect_notes_zones(
    regions: &[TextRegionBox<'_>],
    page_w: f32,
    page_h: f32,
) -> Vec<ExclusionZone> {
    if !page_w.is_finite() || !page_h.is_finite() || page_w <= 0.0 || page_h <= 0.0 {
        return Vec::new();
    }
    let mut zones = Vec::new();
    for (header_text, (hx0, hy0, hx1, hy1)) in regions {
        if !is_notes_section_header(*header_text)
            || !hx0.is_finite()
            || !hy0.is_finite()
            || !hx1.is_finite()
            || !hy1.is_finite()
        {
            continue;
        }
        let line_h = (hy1 - hy0).max(16.0);
        let zone_x0 = (hx0 - (page_w * 0.025).max(line_h * 1.5)).max(0.0);
        let right_side = *hx0 >= page_w * 0.55;
        let mut zone_x1 = if right_side {
            page_w
        } else {
            (hx1 + (page_w * 0.25).max(line_h * 12.0)).min(page_w)
        };
        let mut zone_y1 = hy1 + line_h * 0.35;

        let mut candidates: Vec<(Option<&str>, f32, f32, f32, f32)> = regions
            .iter()
            .filter_map(|(rtext, (rx0, ry0, rx1, ry1))| {
                if !rx0.is_finite() || !ry0.is_finite() || !rx1.is_finite() || !ry1.is_finite() {
                    return None;
                }
                let rcx = (rx0 + rx1) * 0.5;
                if *ry0 >= hy0 - line_h * 0.5
                    && ((*rx0 >= zone_x0 && *rx0 <= zone_x1) || (rcx >= zone_x0 && rcx <= zone_x1))
                {
                    Some((*rtext, *rx0, *ry0, *rx1, *ry1))
                } else {
                    None
                }
            })
            .collect();
        candidates.sort_by(|a, b| a.2.total_cmp(&b.2));

        let max_gap = (line_h * 4.5).max(page_h * 0.045);
        let bare_num_gap = (line_h * 2.5).max(page_h * 0.032);
        let note_col_limit = hx0 + (page_w * 0.06).max(line_h * 4.0);
        for (cand_text, rx0, ry0, rx1, ry1) in candidates {
            if is_likely_cad_dimension_for_notes(cand_text) {
                continue;
            }
            let trimmed = cand_text.map(str::trim).unwrap_or_default();
            let is_bare_small_int = !trimmed.is_empty()
                && trimmed.len() <= 2
                && trimmed.bytes().all(|b| b.is_ascii_digit());
            let is_aligned_note_prose = is_numbered_note(trimmed)
                || (!is_bare_small_int && trimmed.chars().count() >= 4 && rx0 <= note_col_limit);
            let allowed_gap = if is_aligned_note_prose {
                max_gap
            } else {
                bare_num_gap
            };
            if ry0 <= zone_y1 + allowed_gap {
                zone_y1 = zone_y1.max(ry1 + line_h * 0.35);
                if !right_side {
                    zone_x1 = zone_x1
                        .max(rx1 + line_h)
                        .min((hx0 + page_w * 0.45).min(page_w));
                }
            } else {
                break;
            }
        }

        zones.push(ExclusionZone {
            x0: zone_x0,
            y0: (hy0 - line_h * 0.3).max(0.0),
            x1: zone_x1,
            y1: zone_y1,
        });
    }
    metadata::metadata_zones(regions, &mut zones);
    zones
}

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
    const BORDER_FRACTION: f64 = 0.068;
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
    if raw.is_empty() || raw.bytes().all(|b| b == b'0') {
        return false;
    }
    if matches!(
        parsed.kind,
        Kind::Radius | Kind::Chamfer | Kind::Diameter | Kind::Thread
    ) && parsed.nominal == Some(0.0)
    {
        return false;
    }
    if has_five_or_more_integer_digits(raw, parsed) {
        return false;
    }
    if parsed.kind == Kind::GdtFrame || raw.chars().any(|c| GDT_SYMBOLS.contains(&c)) {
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
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.contains("일반공차")
        && (KOREAN_NON_DIM_KEYWORDS
            .iter()
            .any(|kw| raw.contains(kw) || compact.contains(kw))
            || compact.contains("회사"))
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
            ) || (b == b'=' && s.contains('X'))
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
        assert!(b(Some("8"), 8836.0, 6587.5, 9921.0, 7015.0));
        assert!(!b(Some("3"), 5000.0, 3500.0, 10000.0, 7000.0));
        assert!(!b(Some("25.4"), 500.0, 20.0, 10000.0, 7000.0));
        assert!(!b(Some("123"), 500.0, 20.0, 10000.0, 7000.0));
        assert!(!b(None, 500.0, 20.0, 10000.0, 7000.0));
    }
}
