//! Decode drawings (all TIFF pixel formats, raster images, and PDFs) one page at a time.
mod tiff_raw;
#[cfg(windows)]
mod win_native;

use std::{
    io::{Cursor, Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};

use image::{
    DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Limits as ImageLimits, Rgb, RgbImage,
    RgbaImage, metadata::Orientation,
};
use thiserror::Error;
use tiff::{
    ColorType, TiffError,
    decoder::{BufferLayoutPreference, Decoder, DecodingResult, Limits, ifd::Value},
    tags::Tag,
};

#[cfg(windows)]
use std::sync::mpsc::Receiver;

pub(crate) const MAX_DOCUMENT_BYTES: u64 = 1024 * 1024 * 1024;
const HEADER_PEEK_BYTES: usize = 1024;
const MAX_OUTPUT_PIXELS: u64 = 300_000_000;

pub(crate) fn max_output_pixels() -> u64 {
    MAX_OUTPUT_PIXELS
}

fn tiff_decoder_limits() -> Limits {
    let mut limits = Limits::default();
    #[cfg(target_pointer_width = "64")]
    {
        limits.decoding_buffer_size = 1536 * 1024 * 1024;
        limits.intermediate_buffer_size = 1024 * 1024 * 1024;
        limits.ifd_value_size = 64 * 1024 * 1024;
    }
    #[cfg(not(target_pointer_width = "64"))]
    {
        limits.decoding_buffer_size = 256 * 1024 * 1024;
        limits.intermediate_buffer_size = 128 * 1024 * 1024;
        limits.ifd_value_size = 16 * 1024 * 1024;
    }
    limits
}

/// One-based page number and display-oriented pixels. No spatial resampling is applied for TIFF/rasters.
#[derive(Debug)]
pub struct Page {
    pub number: usize,
    pub image: RgbImage,
    /// Horizontal and vertical DPI in display order, when both are known.
    pub dpi: Option<(f64, f64)>,
    /// Transformation already applied to the stored pixel grid.
    pub source_orientation: Orientation,
}

#[derive(Debug, Error)]
#[error("page {page}: {source}")]
pub struct PageError {
    pub page: usize,
    #[source]
    pub source: DecodeError,
}

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error(transparent)]
    Tiff(#[from] tiff::TiffError),
    #[error("unsupported TIFF pixel format: {0:?}")]
    Unsupported(ColorType),
    #[error("invalid TIFF orientation {0}")]
    Orientation(u16),
    #[error("invalid or unsupported pixel layout")]
    Layout,
    #[error("RGB output too large: {0} x {1}")]
    TooLarge(u32, u32),
    #[error("image decode error: {0}")]
    Image(String),
    #[error("PDF decode error: {0}")]
    Pdf(String),
    #[error("input file exceeds size limit ({0} bytes)")]
    FileTooLarge(u64),
    #[error("암호로 보호된 PDF입니다. 암호를 입력해 주세요.")]
    PasswordRequired,
    #[error("PDF 암호가 올바르지 않습니다.")]
    WrongPassword,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Tiff,
    Pdf,
    Raster,
}

struct SharedReader<R>(Arc<Mutex<R>>);

impl<R> Clone for SharedReader<R> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<R: Read> Read for SharedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("reader lock poisoned"))?;
        guard.read(buf)
    }
}

impl<R: Seek> Seek for SharedReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("reader lock poisoned"))?;
        guard.seek(pos)
    }
}

enum FallbackPages {
    Decoded(Vec<Page>),
    #[cfg(windows)]
    Wic(Box<Page>, Receiver<Result<Page, PageError>>),
}

enum PageIter<R: Read + Seek> {
    Tiff {
        decoder: Box<Decoder<SharedReader<R>>>,
        shared: SharedReader<R>,
        number: usize,
        done: bool,
        raw_iter: Option<std::vec::IntoIter<Page>>,
        #[cfg(windows)]
        wic_rx: Option<Receiver<Result<Page, PageError>>>,
    },
    Single(Option<Result<Page, PageError>>),
    List(std::vec::IntoIter<Result<Page, PageError>>),
    #[cfg(windows)]
    Channel {
        first: Option<Result<Page, PageError>>,
        rx: Receiver<Result<Page, PageError>>,
        done: bool,
    },
}

impl<R: Read + Seek> Iterator for PageIter<R> {
    type Item = Result<Page, PageError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Single(slot) => slot.take(),
            Self::List(iter) => iter.next(),
            #[cfg(windows)]
            Self::Channel { first, rx, done } => {
                if *done {
                    return None;
                }
                if let Some(item) = first.take() {
                    if item.is_err() {
                        *done = true;
                    }
                    return Some(item);
                }
                match rx.recv() {
                    Ok(item) => {
                        if item.is_err() {
                            *done = true;
                        }
                        Some(item)
                    }
                    Err(_) => {
                        *done = true;
                        None
                    }
                }
            }
            Self::Tiff {
                decoder,
                shared,
                number,
                done,
                raw_iter,
                #[cfg(windows)]
                wic_rx,
            } => {
                if let Some(iter) = raw_iter.as_mut() {
                    let next_item = iter.next().map(Ok);
                    if next_item.is_none() {
                        *done = true;
                    }
                    return next_item;
                }

                #[cfg(windows)]
                if let Some(rx) = wic_rx.as_ref() {
                    if *done {
                        return None;
                    }
                    return match rx.recv() {
                        Ok(item) => {
                            if item.is_err() {
                                *done = true;
                            }
                            Some(item)
                        }
                        Err(_) => {
                            *done = true;
                            None
                        }
                    };
                }

                if *done {
                    return None;
                }
                *number += 1;
                let current_page = *number;
                let result = read_page(decoder, current_page);
                match result {
                    Ok(page) => {
                        *done = !decoder.more_images();
                        Some(Ok(page))
                    }
                    Err(err) => {
                        if is_fallback_eligible(&err) {
                            match try_tiff_fallback(shared, current_page) {
                                Ok(Some(FallbackPages::Decoded(pages_vec))) => {
                                    let mut it = pages_vec.into_iter();
                                    if let Some(first_page) = it.next() {
                                        *raw_iter = Some(it);
                                        return Some(Ok(first_page));
                                    }
                                }
                                #[cfg(windows)]
                                Ok(Some(FallbackPages::Wic(first_page, rx))) => {
                                    *wic_rx = Some(rx);
                                    return Some(Ok(*first_page));
                                }
                                Err(fatal_err) => {
                                    *done = true;
                                    return Some(Err(fatal_err));
                                }
                                Ok(None) => {}
                            }
                        }
                        *done = true;
                        Some(Err(PageError {
                            page: current_page,
                            source: err,
                        }))
                    }
                }
            }
        }
    }
}

/// Decode in file order (TIFF, PDF, or raster images). A damaged page returns one error and ends iteration.
pub fn pages<R: Read + Seek>(
    reader: R,
) -> Result<impl Iterator<Item = Result<Page, PageError>>, PageError> {
    pages_with_password(reader, None)
}

/// Decode in file order with an optional PDF user/owner password.
pub fn pages_with_password<R: Read + Seek>(
    mut reader: R,
    password: Option<&str>,
) -> Result<impl Iterator<Item = Result<Page, PageError>>, PageError> {
    let kind = sniff_container(&mut reader).map_err(|source| PageError { page: 1, source })?;
    match kind {
        ContainerKind::Tiff => open_tiff_pages(reader),
        ContainerKind::Pdf => open_pdf_pages(reader, password),
        ContainerKind::Raster => open_raster_pages(reader),
    }
}

fn sniff_container<R: Read + Seek>(reader: &mut R) -> Result<ContainerKind, DecodeError> {
    let mut header = [0u8; HEADER_PEEK_BYTES];
    let mut filled = 0usize;
    while filled < header.len() {
        let n = reader
            .read(&mut header[filled..])
            .map_err(TiffError::IoError)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(TiffError::IoError)?;

    let head = &header[..filled];
    if is_tiff_header(head) {
        Ok(ContainerKind::Tiff)
    } else if head.windows(5).any(|w| w == b"%PDF-") {
        Ok(ContainerKind::Pdf)
    } else {
        Ok(ContainerKind::Raster)
    }
}

fn is_tiff_header(head: &[u8]) -> bool {
    head.starts_with(&[b'I', b'I', 42, 0])
        || head.starts_with(&[b'M', b'M', 0, 42])
        || head.starts_with(&[b'I', b'I', 43, 0])
        || head.starts_with(&[b'M', b'M', 0, 43])
}

fn open_tiff_pages<R: Read + Seek>(reader: R) -> Result<PageIter<R>, PageError> {
    let shared = SharedReader(Arc::new(Mutex::new(reader)));
    match Decoder::new(shared.clone()).map(|d| d.with_limits(tiff_decoder_limits())) {
        Ok(decoder) => Ok(PageIter::Tiff {
            decoder: Box::new(decoder),
            shared,
            number: 0,
            done: false,
            raw_iter: None,
            #[cfg(windows)]
            wic_rx: None,
        }),
        Err(err) => {
            let source = DecodeError::Tiff(err);
            if is_fallback_eligible(&source)
                && let Some(fallback) = try_tiff_fallback(&shared, 1)?
            {
                match fallback {
                    FallbackPages::Decoded(pages_vec) => {
                        return Ok(PageIter::List(
                            pages_vec
                                .into_iter()
                                .map(Ok)
                                .collect::<Vec<_>>()
                                .into_iter(),
                        ));
                    }
                    #[cfg(windows)]
                    FallbackPages::Wic(first_page, rx) => {
                        return Ok(PageIter::Channel {
                            first: Some(Ok(*first_page)),
                            rx,
                            done: false,
                        });
                    }
                }
            }
            Err(PageError { page: 1, source })
        }
    }
}

#[cfg(windows)]
fn open_pdf_pages<R: Read + Seek>(
    mut reader: R,
    password: Option<&str>,
) -> Result<PageIter<R>, PageError> {
    let bytes = read_bounded_bytes(&mut reader).map_err(|source| PageError { page: 1, source })?;
    let rx = win_native::pdf_pages(bytes, password.map(str::to_owned))?;
    Ok(PageIter::Channel {
        first: None,
        rx,
        done: false,
    })
}

#[cfg(not(windows))]
fn open_pdf_pages<R: Read + Seek>(
    mut reader: R,
    password: Option<&str>,
) -> Result<PageIter<R>, PageError> {
    use std::process::Command;

    let bytes = read_bounded_bytes(&mut reader).map_err(|source| PageError { page: 1, source })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("fastocr-pdf-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| PageError {
        page: 1,
        source: DecodeError::Pdf(format!("PDF 임시 폴더 생성 실패: {e}")),
    })?;
    struct TmpCleanup(std::path::PathBuf);
    impl Drop for TmpCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TmpCleanup(tmp_dir.clone());
    let in_pdf = tmp_dir.join("input.pdf");
    std::fs::write(&in_pdf, &bytes).map_err(|e| PageError {
        page: 1,
        source: DecodeError::Pdf(format!("PDF 임시 저장 실패: {e}")),
    })?;

    let prefix = tmp_dir.join("page");
    let mut cmd = Command::new("pdftoppm");
    cmd.arg("-png").arg("-r").arg("300");
    if let Some(pw) = password {
        cmd.arg("-upw").arg(pw);
    }
    cmd.arg(&in_pdf).arg(&prefix);
    let output = cmd.output().map_err(|e| PageError {
        page: 1,
        source: DecodeError::Pdf(format!(
            "비-Windows 환경에서는 오프라인 Poppler(`pdftoppm`)가 필요합니다: {e}"
        )),
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let source = if stderr.to_ascii_lowercase().contains("password") {
            if password.is_some() {
                DecodeError::WrongPassword
            } else {
                DecodeError::PasswordRequired
            }
        } else {
            DecodeError::Pdf(format!("pdftoppm 실패: {}", stderr.trim()))
        };
        return Err(PageError { page: 1, source });
    }

    let mut png_files: Vec<std::path::PathBuf> = std::fs::read_dir(&tmp_dir)
        .map_err(|e| PageError {
            page: 1,
            source: DecodeError::Pdf(format!("렌더 결과 탐색 실패: {e}")),
        })?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
        .collect();
    png_files.sort();
    if png_files.is_empty() {
        return Err(PageError {
            page: 1,
            source: DecodeError::Pdf("페이지가 없는 PDF입니다".to_owned()),
        });
    }

    let mut rendered = Vec::with_capacity(png_files.len());
    for (idx, png_path) in png_files.iter().enumerate() {
        let dyn_img = image::open(png_path).map_err(|e| PageError {
            page: idx + 1,
            source: DecodeError::Pdf(format!("PDF {}페이지 PNG 로드 실패: {e}", idx + 1)),
        })?;
        rendered.push(Ok(Page {
            number: idx + 1,
            image: dynamic_to_rgb8_on_white(dyn_img),
            dpi: Some((300.0, 300.0)),
            source_orientation: Orientation::NoTransforms,
        }));
    }
    Ok(PageIter::List(rendered.into_iter()))
}

fn open_raster_pages<R: Read + Seek>(mut reader: R) -> Result<PageIter<R>, PageError> {
    let bytes = read_bounded_bytes(&mut reader).map_err(|source| PageError { page: 1, source })?;
    match decode_raster_with_image(&bytes) {
        Ok(page) => Ok(PageIter::Single(Some(Ok(page)))),
        Err(err) => {
            #[cfg(windows)]
            if !matches!(
                err,
                DecodeError::TooLarge(..)
                    | DecodeError::Orientation(_)
                    | DecodeError::FileTooLarge(_)
            ) && let Ok(rx) = win_native::wic_pages_from_page(bytes, 1)
                && let Ok(first_res) = rx.recv()
            {
                match first_res {
                    Ok(page) => {
                        return Ok(PageIter::Channel {
                            first: Some(Ok(page)),
                            rx,
                            done: false,
                        });
                    }
                    Err(wic_err)
                        if matches!(
                            wic_err.source,
                            DecodeError::TooLarge(..) | DecodeError::Orientation(_)
                        ) =>
                    {
                        return Err(wic_err);
                    }
                    Err(_) => {}
                }
            }
            Err(PageError {
                page: 1,
                source: err,
            })
        }
    }
}

fn read_bounded_bytes<R: Read + Seek>(reader: &mut R) -> Result<Vec<u8>, DecodeError> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(TiffError::IoError)?;
    let mut bytes = Vec::new();
    reader
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(TiffError::IoError)?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(DecodeError::FileTooLarge(bytes.len() as u64));
    }
    Ok(bytes)
}

fn decode_raster_with_image(bytes: &[u8]) -> Result<Page, DecodeError> {
    let guessed = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(TiffError::IoError)?;
    let format = guessed.format();
    let mut limits = ImageLimits::default();
    limits.max_alloc = Some(
        u64::try_from(tiff_decoder_limits().decoding_buffer_size).unwrap_or(256 * 1024 * 1024),
    );
    let mut limited = guessed;
    limited.limits(limits);

    let mut decoder = limited
        .into_decoder()
        .map_err(|e| DecodeError::Image(e.to_string()))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(DecodeError::Layout);
    }
    if u64::from(width) * u64::from(height) > max_output_pixels() {
        return Err(DecodeError::TooLarge(width, height));
    }

    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(decoder).map_err(|e| {
        if format.is_none() {
            DecodeError::Image("지원되지 않는 파일 형식입니다".to_owned())
        } else {
            DecodeError::Image(e.to_string())
        }
    })?;
    dyn_img.apply_orientation(orientation);

    Ok(Page {
        number: 1,
        image: dynamic_to_rgb8_on_white(dyn_img),
        dpi: None,
        source_orientation: orientation,
    })
}

pub(crate) fn dynamic_to_rgb8_on_white(image: DynamicImage) -> RgbImage {
    match image {
        DynamicImage::ImageLumaA8(la) => RgbImage::from_fn(la.width(), la.height(), |x, y| {
            let [l, a] = la.get_pixel(x, y).0;
            let v = composite_channel_on_white(l, a, false);
            Rgb([v, v, v])
        }),
        DynamicImage::ImageLumaA16(la) => RgbImage::from_fn(la.width(), la.height(), |x, y| {
            let [l16, a16] = la.get_pixel(x, y).0;
            let v = composite_channel_on_white((l16 >> 8) as u8, (a16 >> 8) as u8, false);
            Rgb([v, v, v])
        }),
        DynamicImage::ImageRgba8(rgba) => on_white(&rgba, false),
        DynamicImage::ImageRgba16(rgba) => {
            RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                let [r16, g16, b16, a16] = rgba.get_pixel(x, y).0;
                let a = (a16 >> 8) as u8;
                Rgb([r16, g16, b16].map(|c| composite_channel_on_white((c >> 8) as u8, a, false)))
            })
        }
        DynamicImage::ImageRgba32F(rgba) => {
            RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                let [r, g, b, a] = rgba.get_pixel(x, y).0;
                let au8 = float_to_u8(f64::from(a));
                Rgb([r, g, b]
                    .map(|c| composite_channel_on_white(float_to_u8(f64::from(c)), au8, false)))
            })
        }
        other => other.into_rgb8(),
    }
}

fn is_fallback_eligible(err: &DecodeError) -> bool {
    matches!(
        err,
        DecodeError::Unsupported(_)
            | DecodeError::Layout
            | DecodeError::Tiff(
                TiffError::UnsupportedError(_)
                    | TiffError::FormatError(_)
                    | TiffError::LimitsExceeded
            )
    )
}

fn try_tiff_fallback<R: Read + Seek>(
    shared: &SharedReader<R>,
    start_page: usize,
) -> Result<Option<FallbackPages>, PageError> {
    let mut reader = shared.clone();
    let Ok(bytes) = read_bounded_bytes(&mut reader) else {
        return Ok(None);
    };

    match tiff_raw::decode_tiff_pages_from(&bytes, start_page) {
        Ok(pages_vec) if !pages_vec.is_empty() => {
            return Ok(Some(FallbackPages::Decoded(pages_vec)));
        }
        Err(err)
            if matches!(
                err.source,
                DecodeError::TooLarge(..) | DecodeError::Orientation(_)
            ) =>
        {
            return Err(err);
        }
        _ => {}
    }

    #[cfg(windows)]
    if let Ok(rx) = win_native::wic_pages_from_page(bytes, start_page)
        && let Ok(first_res) = rx.recv()
    {
        match first_res {
            Ok(page) => return Ok(Some(FallbackPages::Wic(Box::new(page), rx))),
            Err(wic_err)
                if matches!(
                    wic_err.source,
                    DecodeError::TooLarge(..) | DecodeError::Orientation(_)
                ) =>
            {
                return Err(wic_err);
            }
            Err(_) => {}
        }
    }

    Ok(None)
}

fn read_page<R: Read + Seek>(decoder: &mut Decoder<R>, number: usize) -> Result<Page, DecodeError> {
    if number > 1 {
        decoder.next_image()?;
    }
    let (width, height) = decoder.dimensions()?;
    // Packed 1-bit scans can expand 24-fold even when the decoder's own limit is respected.
    if u64::from(width) * u64::from(height) > max_output_pixels() {
        return Err(DecodeError::TooLarge(width, height));
    }
    let tag = decoder
        .find_tag_unsigned::<u16>(Tag::Orientation)?
        .unwrap_or(1);
    let orientation = u8::try_from(tag)
        .ok()
        .and_then(Orientation::from_exif)
        .ok_or(DecodeError::Orientation(tag))?;
    let mut dpi = read_dpi(decoder)?;
    if tag >= 5 {
        dpi = dpi.map(|(x, y)| (y, x));
    }

    let mut image = read_pixels(decoder, width, height)?;
    image.apply_orientation(orientation);
    Ok(Page {
        number,
        image: dynamic_to_rgb8_on_white(image),
        dpi,
        source_orientation: orientation,
    })
}

fn read_pixels<R: Read + Seek>(
    decoder: &mut Decoder<R>,
    width: u32,
    height: u32,
) -> Result<DynamicImage, DecodeError> {
    let color = decoder.colortype()?;
    let photometric = decoder
        .find_tag_unsigned::<u16>(Tag::PhotometricInterpretation)
        .ok()
        .flatten();
    let route_to_raw = matches!(photometric, Some(8..=10))
        || (photometric == Some(0)
            && matches!(color, ColorType::GrayA(_) | ColorType::Multiband { .. }))
        || (photometric == Some(6)
            && decoder
                .find_tag_unsigned::<u16>(Tag::Compression)
                .ok()
                .flatten()
                != Some(7)
            && decoder
                .find_tag_unsigned_vec::<u16>(Tag::Unknown(530))
                .ok()
                .flatten()
                .as_deref()
                != Some(&[1, 1]));
    if route_to_raw {
        return Err(DecodeError::Layout);
    }
    let mut data = DecodingResult::U8(Vec::new());
    let layout = decoder.read_image_to_buffer(&mut data)?;

    if layout.planes == 0 {
        return Err(DecodeError::Layout);
    }
    if layout.planes > 1 && data.as_buffer(0).as_bytes().len() < layout.complete_len {
        return Err(DecodeError::TooLarge(width, height));
    }

    let extra_samples = decoder
        .find_tag_unsigned_vec::<u16>(Tag::ExtraSamples)
        .ok()
        .flatten()
        .unwrap_or_default();
    let premultiplied = extra_samples.first() == Some(&1);

    if layout.planes == 1 {
        match (color, &data) {
            (ColorType::Gray(bits @ (1 | 2 | 4)), DecodingResult::U8(packed)) => {
                let fill_order = decoder
                    .find_tag_unsigned::<u16>(Tag::FillOrder)?
                    .unwrap_or(1);
                let pixels =
                    expand_gray(packed, width as usize, height as usize, bits, fill_order)?;
                return ImageBuffer::from_raw(width, height, pixels)
                    .map(DynamicImage::ImageLuma8)
                    .ok_or(DecodeError::Layout);
            }
            (ColorType::Palette(bits @ (1 | 2 | 4 | 8)), DecodingResult::U8(packed)) => {
                let fill_order = decoder
                    .find_tag_unsigned::<u16>(Tag::FillOrder)?
                    .unwrap_or(1);
                let indices = if bits < 8 {
                    expand_palette_indices(
                        packed,
                        width as usize,
                        height as usize,
                        bits,
                        fill_order,
                    )?
                } else {
                    if packed.len() != width as usize * height as usize {
                        return Err(DecodeError::Layout);
                    }
                    packed.clone()
                };
                let cmap = decoder
                    .find_tag_unsigned_vec::<u16>(Tag::ColorMap)?
                    .ok_or(DecodeError::Layout)?;
                return palette_to_rgb8(width, height, &indices, &cmap, bits)
                    .map(DynamicImage::ImageRgb8);
            }
            _ => {}
        }

        match (color, data) {
            (ColorType::Gray(8), DecodingResult::U8(v)) => {
                ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLuma8)
            }
            (ColorType::Gray(16), DecodingResult::U16(v)) => {
                ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLuma16)
            }
            (ColorType::RGB(8), DecodingResult::U8(v)) => {
                ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgb8)
            }
            (ColorType::RGB(16), DecodingResult::U16(v)) => {
                ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgb16)
            }
            (ColorType::RGBA(8), DecodingResult::U8(v)) => RgbaImage::from_raw(width, height, v)
                .map(|rgba| DynamicImage::ImageRgb8(on_white(&rgba, premultiplied))),
            (other_color, other_data) => {
                let (_sb, samples) = samples_to_u8(other_data);
                return normalized_samples_to_dynamic(
                    other_color,
                    width,
                    height,
                    samples,
                    &extra_samples,
                    premultiplied,
                );
            }
        }
        .ok_or(DecodeError::Layout)
    } else {
        if matches!(
            color,
            ColorType::Gray(1 | 2 | 4) | ColorType::Palette(1 | 2 | 4)
        ) {
            return Err(DecodeError::Layout);
        }
        let samples = deplanarize_to_u8(data, width as usize, height as usize, &layout)?;
        normalized_samples_to_dynamic(color, width, height, samples, &extra_samples, premultiplied)
    }
}

fn normalized_samples_to_dynamic(
    color: ColorType,
    width: u32,
    height: u32,
    samples: Vec<u8>,
    extra_samples: &[u16],
    premultiplied: bool,
) -> Result<DynamicImage, DecodeError> {
    match color {
        ColorType::Gray(_) => ImageBuffer::from_raw(width, height, samples)
            .map(DynamicImage::ImageLuma8)
            .ok_or(DecodeError::Layout),
        ColorType::GrayA(_) => {
            gray_alpha_on_white(width, height, &samples, premultiplied).map(DynamicImage::ImageRgb8)
        }
        ColorType::RGB(_) => ImageBuffer::from_raw(width, height, samples)
            .map(DynamicImage::ImageRgb8)
            .ok_or(DecodeError::Layout),
        ColorType::RGBA(_) => RgbaImage::from_raw(width, height, samples)
            .map(|rgba| DynamicImage::ImageRgb8(on_white(&rgba, premultiplied)))
            .ok_or(DecodeError::Layout),
        ColorType::CMYK(_) => cmyk_to_rgb(width, height, &samples).map(DynamicImage::ImageRgb8),
        ColorType::CMYKA(_) => {
            cmyka_to_rgb(width, height, &samples, premultiplied).map(DynamicImage::ImageRgb8)
        }
        ColorType::YCbCr(_) => ycbcr_to_rgb(width, height, &samples).map(DynamicImage::ImageRgb8),
        ColorType::Lab(_) => lab_to_rgb(width, height, &samples).map(DynamicImage::ImageRgb8),
        ColorType::Multiband { num_samples, .. } => multiband_to_rgb(
            width,
            height,
            &samples,
            usize::from(num_samples),
            extra_samples,
            premultiplied,
        )
        .map(DynamicImage::ImageRgb8),
        other => Err(DecodeError::Unsupported(other)),
    }
}

fn deplanarize_to_u8(
    data: DecodingResult,
    width: usize,
    height: usize,
    layout: &BufferLayoutPreference,
) -> Result<Vec<u8>, DecodeError> {
    let planes = layout.planes;
    let plane_stride_bytes = layout.plane_stride.ok_or(DecodeError::Layout)?.get();
    let row_stride_bytes = layout.row_stride.ok_or(DecodeError::Layout)?.get();

    let (sample_bytes, flat) = samples_to_u8(data);
    if !plane_stride_bytes.is_multiple_of(sample_bytes)
        || !row_stride_bytes.is_multiple_of(sample_bytes)
    {
        return Err(DecodeError::Layout);
    }

    let plane_stride = plane_stride_bytes / sample_bytes;
    let row_stride = row_stride_bytes / sample_bytes;
    if row_stride < width || plane_stride < row_stride.saturating_mul(height) {
        return Err(DecodeError::Layout);
    }

    let needed = (planes - 1)
        .checked_mul(plane_stride)
        .and_then(|v| v.checked_add((height.saturating_sub(1)).saturating_mul(row_stride)))
        .and_then(|v| v.checked_add(width))
        .ok_or(DecodeError::Layout)?;
    if flat.len() < needed {
        return Err(DecodeError::Layout);
    }

    let out_len = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(planes))
        .ok_or(DecodeError::Layout)?;
    let mut out = Vec::with_capacity(out_len);
    for y in 0..height {
        let row_off = y * row_stride;
        for x in 0..width {
            for p in 0..planes {
                out.push(flat[p * plane_stride + row_off + x]);
            }
        }
    }
    Ok(out)
}

fn samples_to_u8(data: DecodingResult) -> (usize, Vec<u8>) {
    match data {
        DecodingResult::U8(v) => (1, v),
        DecodingResult::U16(v) => (2, v.into_iter().map(|x| (x >> 8) as u8).collect()),
        DecodingResult::U32(v) => (4, v.into_iter().map(|x| (x >> 24) as u8).collect()),
        DecodingResult::U64(v) => (8, v.into_iter().map(|x| (x >> 56) as u8).collect()),
        DecodingResult::I8(v) => (
            1,
            v.into_iter()
                .map(|x| x.wrapping_sub(i8::MIN) as u8)
                .collect(),
        ),
        DecodingResult::I16(v) => (
            2,
            v.into_iter()
                .map(|x| ((i32::from(x) - i32::from(i16::MIN)) >> 8) as u8)
                .collect(),
        ),
        DecodingResult::I32(v) => (
            4,
            v.into_iter()
                .map(|x| ((i64::from(x) - i64::from(i32::MIN)) >> 24) as u8)
                .collect(),
        ),
        DecodingResult::I64(v) => (
            8,
            v.into_iter()
                .map(|x| ((x as u64).wrapping_sub(i64::MIN as u64) >> 56) as u8)
                .collect(),
        ),
        DecodingResult::F16(v) => (
            2,
            v.into_iter()
                .map(|x| float_to_u8(f64::from(f32::from(x))))
                .collect(),
        ),
        DecodingResult::F32(v) => (
            4,
            v.into_iter().map(|x| float_to_u8(f64::from(x))).collect(),
        ),
        DecodingResult::F64(v) => (8, v.into_iter().map(float_to_u8).collect()),
    }
}

pub(crate) fn float_to_u8(value: f64) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub(crate) fn on_white(rgba: &RgbaImage, premultiplied: bool) -> RgbImage {
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        Rgb([r, g, b].map(|c| composite_channel_on_white(c, a, premultiplied)))
    })
}

pub(crate) fn composite_channel_on_white(channel: u8, alpha: u8, premultiplied: bool) -> u8 {
    let fg = if premultiplied {
        channel
    } else {
        ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
    };
    fg.saturating_add(255 - alpha)
}

fn gray_alpha_on_white(
    width: u32,
    height: u32,
    samples: &[u8],
    premultiplied: bool,
) -> Result<RgbImage, DecodeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(2))
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for &[l, a] in samples.as_chunks::<2>().0 {
        let v = composite_channel_on_white(l, a, premultiplied);
        rgb.extend_from_slice(&[v, v, v]);
    }
    RgbImage::from_raw(width, height, rgb).ok_or(DecodeError::Layout)
}

fn cmyk_to_rgb(width: u32, height: u32, samples: &[u8]) -> Result<RgbImage, DecodeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }
    let mut out = Vec::with_capacity(width as usize * height as usize * 3);
    for &[c, m, y, k] in samples.as_chunks::<4>().0 {
        let [r, g, b] = cmyk_pixel_to_rgb(c, m, y, k);
        out.extend_from_slice(&[r, g, b]);
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

fn cmyka_to_rgb(
    width: u32,
    height: u32,
    samples: &[u8],
    premultiplied: bool,
) -> Result<RgbImage, DecodeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(5))
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }
    let mut out = Vec::with_capacity(width as usize * height as usize * 3);
    for &[c, m, y, k, a] in samples.as_chunks::<5>().0 {
        let [r, g, b] = cmyk_pixel_to_rgb(c, m, y, k);
        out.extend_from_slice(&[
            composite_channel_on_white(r, a, premultiplied),
            composite_channel_on_white(g, a, premultiplied),
            composite_channel_on_white(b, a, premultiplied),
        ]);
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

pub(crate) fn cmyk_pixel_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let inv_k = 255 - u16::from(k);
    [c, m, y].map(|ink| (((255 - u16::from(ink)) * inv_k + 127) / 255) as u8)
}

fn ycbcr_to_rgb(width: u32, height: u32, samples: &[u8]) -> Result<RgbImage, DecodeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }
    let mut out = Vec::with_capacity(expected);
    for &[yc, cbc, crc] in samples.as_chunks::<3>().0 {
        let y = f64::from(yc);
        let cb = f64::from(cbc) - 128.0;
        let cr = f64::from(crc) - 128.0;
        let r = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
        let g = (y - 0.344_136 * cb - 0.714_136 * cr)
            .round()
            .clamp(0.0, 255.0) as u8;
        let b = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
        out.extend_from_slice(&[r, g, b]);
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

pub(crate) fn lab_star_to_srgb(l_star: f64, a_star: f64, b_star: f64) -> [u8; 3] {
    let fy = (l_star + 16.0) / 116.0;
    let fx = fy + a_star / 500.0;
    let fz = fy - b_star / 200.0;
    let lab_inv = |t: f64| {
        let delta = 6.0 / 29.0;
        if t > delta {
            t.powi(3)
        } else {
            3.0 * delta * delta * (t - 4.0 / 29.0)
        }
    };
    // D50 illuminant white point -> Bradford adaptation to D65 -> linear sRGB
    let x50 = 0.964_22 * lab_inv(fx);
    let y50 = 1.000_00 * lab_inv(fy);
    let z50 = 0.825_21 * lab_inv(fz);

    let x65 = 0.955_576_6 * x50 - 0.023_039_3 * y50 + 0.063_163_6 * z50;
    let y65 = -0.028_289_5 * x50 + 1.009_941_6 * y50 + 0.021_007_7 * z50;
    let z65 = 0.012_298_2 * x50 - 0.020_483_0 * y50 + 1.329_909_8 * z50;

    let r_lin = 3.240_454_2 * x65 - 1.537_138_5 * y65 - 0.498_531_4 * z65;
    let g_lin = -0.969_266_0 * x65 + 1.876_010_8 * y65 + 0.041_556_0 * z65;
    let b_lin = 0.055_643_4 * x65 - 0.204_025_9 * y65 + 1.057_225_2 * z65;

    let gamma = |c: f64| -> u8 {
        let clamped = c.clamp(0.0, 1.0);
        let srgb = if clamped <= 0.003_130_8 {
            12.92 * clamped
        } else {
            1.055 * clamped.powf(1.0 / 2.4) - 0.055
        };
        (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    [gamma(r_lin), gamma(g_lin), gamma(b_lin)]
}

fn lab_to_rgb(width: u32, height: u32, samples: &[u8]) -> Result<RgbImage, DecodeError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }
    let mut out = Vec::with_capacity(expected);
    for &[lc, ac, bc] in samples.as_chunks::<3>().0 {
        let l_star = f64::from(lc) * (100.0 / 255.0);
        let a_star = f64::from(ac) - 128.0;
        let b_star = f64::from(bc) - 128.0;
        out.extend_from_slice(&lab_star_to_srgb(l_star, a_star, b_star));
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

fn multiband_to_rgb(
    width: u32,
    height: u32,
    samples: &[u8],
    num_samples: usize,
    extra_samples: &[u16],
    premultiplied: bool,
) -> Result<RgbImage, DecodeError> {
    if num_samples == 0 {
        return Err(DecodeError::Layout);
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(DecodeError::TooLarge(width, height))?;
    let expected = pixel_count
        .checked_mul(num_samples)
        .ok_or(DecodeError::TooLarge(width, height))?;
    if samples.len() != expected {
        return Err(DecodeError::Layout);
    }

    let has_alpha_second_band = matches!(extra_samples.first(), Some(1 | 2))
        || (num_samples == 2 && extra_samples.is_empty());

    let mut out = Vec::with_capacity(pixel_count * 3);
    for px in samples.chunks_exact(num_samples) {
        let gray = if num_samples >= 2 && has_alpha_second_band {
            composite_channel_on_white(px[0], px[1], premultiplied)
        } else {
            px[0]
        };
        out.extend_from_slice(&[gray, gray, gray]);
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

fn palette_to_rgb8(
    width: u32,
    height: u32,
    indices: &[u8],
    colormap: &[u16],
    bits: u8,
) -> Result<RgbImage, DecodeError> {
    let entries = 1usize << bits;
    if colormap.len() != entries * 3 || indices.len() != width as usize * height as usize {
        return Err(DecodeError::Layout);
    }
    let mut out = Vec::with_capacity(indices.len() * 3);
    for &idx in indices {
        let i = usize::from(idx);
        if i >= entries {
            return Err(DecodeError::Layout);
        }
        out.push((colormap[i] >> 8) as u8);
        out.push((colormap[entries + i] >> 8) as u8);
        out.push((colormap[2 * entries + i] >> 8) as u8);
    }
    RgbImage::from_raw(width, height, out).ok_or(DecodeError::Layout)
}

fn read_dpi<R: Read + Seek>(decoder: &mut Decoder<R>) -> tiff::TiffResult<Option<(f64, f64)>> {
    let scale = match decoder.find_tag_unsigned::<u16>(Tag::ResolutionUnit)? {
        Some(2) | None => 1.0,
        Some(3) => 2.54,
        _ => return Ok(None),
    };
    let mut axis = |tag| -> tiff::TiffResult<Option<f64>> {
        Ok(match decoder.find_tag(tag)? {
            Some(Value::Rational(n, d)) if n > 0 && d > 0 => {
                Some(f64::from(n) / f64::from(d) * scale)
            }
            _ => None,
        })
    };
    Ok(axis(Tag::XResolution)?.zip(axis(Tag::YResolution)?))
}

fn unpack_packed_samples(
    bytes: &[u8],
    width: usize,
    height: usize,
    bits: u8,
    fill_order: u16,
    scale: u8,
) -> Result<Vec<u8>, DecodeError> {
    if !matches!(fill_order, 1 | 2) || !matches!(bits, 1 | 2 | 4) {
        return Err(DecodeError::Layout);
    }
    let per_byte = 8 / usize::from(bits);
    let stride = width.div_ceil(per_byte);
    if stride == 0 || bytes.len() != stride * height {
        return Err(DecodeError::Layout);
    }
    let mut pixels = Vec::with_capacity(width * height);
    if bits == 1 {
        let mut lut = [[0u8; 8]; 256];
        for (byte_val, slot) in lut.iter_mut().enumerate() {
            let b = byte_val as u8;
            for (bit_idx, out_px) in slot.iter_mut().enumerate() {
                let shift = if fill_order == 1 {
                    7 - bit_idx
                } else {
                    bit_idx
                };
                *out_px = ((b >> shift) & 1) * scale;
            }
        }
        let full_bytes = width / 8;
        let rem = width % 8;
        for row in bytes.chunks_exact(stride) {
            for &b in &row[..full_bytes] {
                pixels.extend_from_slice(&lut[usize::from(b)]);
            }
            if rem > 0 {
                pixels.extend_from_slice(&lut[usize::from(row[full_bytes])][..rem]);
            }
        }
        return Ok(pixels);
    }

    let mask = (1_u8 << bits) - 1;
    for row in bytes.chunks_exact(stride) {
        for x in 0..width {
            let pos_in_byte = x % per_byte;
            let shift = if fill_order == 1 {
                (per_byte - 1 - pos_in_byte) * usize::from(bits)
            } else {
                pos_in_byte * usize::from(bits)
            };
            pixels.push(((row[x / per_byte] >> shift) & mask) * scale);
        }
    }
    Ok(pixels)
}

/// Samples follow TIFF FillOrder (1=MSB-first, 2=LSB-first) and each row has independent byte padding.
fn expand_gray(
    bytes: &[u8],
    width: usize,
    height: usize,
    bits: u8,
    fill_order: u16,
) -> Result<Vec<u8>, DecodeError> {
    let mask = (1_u8 << bits) - 1;
    unpack_packed_samples(bytes, width, height, bits, fill_order, 255 / mask)
}

fn expand_palette_indices(
    bytes: &[u8],
    width: usize,
    height: usize,
    bits: u8,
    fill_order: u16,
) -> Result<Vec<u8>, DecodeError> {
    unpack_packed_samples(bytes, width, height, bits, fill_order, 1)
}
