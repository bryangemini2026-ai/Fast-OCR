//! Decode the main TIFF directory chain one page at a time, without OCR or network access.
use std::io::{Read, Seek};

use image::{DynamicImage, ImageBuffer, Rgb, RgbImage, metadata::Orientation};
use thiserror::Error;
use tiff::{
    ColorType,
    decoder::{Decoder, DecodingResult, Limits, ifd::Value},
    tags::Tag,
};

/// One-based page number and display-oriented pixels. No spatial resampling is applied.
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
#[error("TIFF page {page}: {source}")]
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
}

/// Decode in file order. A damaged page returns one error and ends the iterator.
pub fn pages<R: Read + Seek>(
    reader: R,
) -> Result<impl Iterator<Item = Result<Page, PageError>>, PageError> {
    let mut decoder = Decoder::new(reader).map_err(|err| PageError {
        page: 1,
        source: err.into(),
    })?;
    let mut number = 0;
    let mut done = false;
    Ok(std::iter::from_fn(move || {
        if done {
            return None;
        }
        number += 1;
        let result = read_page(&mut decoder, number);
        done = result.is_err() || !decoder.more_images();
        Some(result.map_err(|source| PageError {
            page: number,
            source,
        }))
    }))
}

fn read_page<R: Read + Seek>(decoder: &mut Decoder<R>, number: usize) -> Result<Page, DecodeError> {
    if number > 1 {
        decoder.next_image()?;
    }
    let (width, height) = decoder.dimensions()?;
    // Packed 1-bit scans can expand 24-fold even when the decoder's own limit is respected.
    if u64::from(width) * u64::from(height) > Limits::default().decoding_buffer_size as u64 / 3 {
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
        image: image.into_rgb8(),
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
    let mut data = DecodingResult::U8(Vec::new());
    let layout = decoder.read_image_to_buffer(&mut data)?;
    if layout.planes != 1 {
        return Err(DecodeError::Layout);
    }
    match (color, data) {
        (ColorType::Gray(bits @ (1 | 2 | 4)), DecodingResult::U8(packed)) => {
            if decoder
                .find_tag_unsigned::<u16>(Tag::FillOrder)?
                .is_some_and(|v| v != 1)
            {
                return Err(DecodeError::Layout);
            }
            let pixels = expand_gray(&packed, width as usize, height as usize, bits)?;
            ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageLuma8)
        }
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
        (ColorType::RGBA(8), DecodingResult::U8(v)) => {
            let premultiplied = decoder.find_tag_unsigned::<u16>(Tag::ExtraSamples)? == Some(1);
            image::RgbaImage::from_raw(width, height, v)
                .map(|rgba| DynamicImage::ImageRgb8(on_white(&rgba, premultiplied)))
        }
        _ => return Err(DecodeError::Unsupported(color)),
    }
    .ok_or(DecodeError::Layout)
}

fn on_white(rgba: &image::RgbaImage, premultiplied: bool) -> RgbImage {
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        Rgb([r, g, b].map(|c| {
            let value = if premultiplied {
                c
            } else {
                ((u16::from(c) * u16::from(a) + 127) / 255) as u8
            };
            value.saturating_add(255 - a)
        }))
    })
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

/// Samples are MSB-first and each row has independent byte padding.
fn expand_gray(
    bytes: &[u8],
    width: usize,
    height: usize,
    bits: u8,
) -> Result<Vec<u8>, DecodeError> {
    let per_byte = 8 / usize::from(bits);
    let stride = width.div_ceil(per_byte);
    if stride == 0 || bytes.len() != stride * height {
        return Err(DecodeError::Layout);
    }
    let mask = (1_u8 << bits) - 1;
    let mut pixels = Vec::with_capacity(width * height);
    for row in bytes.chunks_exact(stride) {
        for x in 0..width {
            let shift = (per_byte - 1 - x % per_byte) * usize::from(bits);
            pixels.push(((row[x / per_byte] >> shift) & mask) * (255 / mask));
        }
    }
    Ok(pixels)
}
