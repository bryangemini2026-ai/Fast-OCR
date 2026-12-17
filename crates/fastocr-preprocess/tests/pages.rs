use std::io::Cursor;

use anyhow::{Context, Result};
use fastocr_preprocess::{DecodeError, pages};
use image::metadata::Orientation;
use tiff::{
    encoder::{Compression, Rational, TiffEncoder, colortype::*},
    tags::{ResolutionUnit, Tag},
};

fn mixed_tiff() -> Result<Vec<u8>> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut output)?.with_compression(Compression::Lzw);
    let mut first = writer.new_image::<Gray8>(3, 1)?;
    first.resolution(ResolutionUnit::Inch, Rational { n: 300, d: 1 });
    first.write_data(&[0, 127, 255])?;
    let mut second = writer.new_image::<RGB8>(2, 1)?;
    second.encoder().write_tag(Tag::Orientation, 6u16)?;
    second.resolution_unit(ResolutionUnit::Centimeter);
    second.x_resolution(Rational { n: 100, d: 1 });
    second.y_resolution(Rational { n: 200, d: 1 });
    second.write_data(&[255, 0, 0, 0, 0, 255])?;
    writer.write_image::<Gray16>(1, 2, &[0, 65535])?;
    Ok(output.into_inner())
}

#[test]
fn mixed_pages_keep_order_color_orientation_and_independent_dpi() -> Result<()> {
    let decoded = pages(Cursor::new(mixed_tiff()?))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 3);
    let first = &decoded[0];
    assert_eq!((first.number, first.image.dimensions()), (1, (3, 1)));
    assert_eq!(first.dpi, Some((300.0, 300.0)));
    assert_eq!(
        first.image.as_raw(),
        &[0, 0, 0, 127, 127, 127, 255, 255, 255]
    );
    let second = &decoded[1];
    assert_eq!((second.number, second.image.dimensions()), (2, (1, 2)));
    assert_eq!(second.source_orientation, Orientation::Rotate90);
    assert_eq!(second.dpi, Some((508.0, 254.0)));
    assert_eq!(second.image.as_raw(), &[255, 0, 0, 0, 0, 255]);
    let third = &decoded[2];
    assert_eq!((third.number, third.image.dimensions()), (3, (1, 2)));
    assert_eq!(third.source_orientation, Orientation::NoTransforms);
    assert_eq!(third.dpi, None);
    assert_eq!(third.image.as_raw(), &[0, 0, 0, 255, 255, 255]);
    Ok(())
}

#[test]
fn corrupt_tail_is_not_silently_treated_as_end_of_file() -> Result<()> {
    let mut bytes = mixed_tiff()?;
    bytes.truncate(bytes.len() - 16);
    let mut iter = pages(Cursor::new(bytes))?;
    assert_eq!(iter.next().context("first")??.number, 1);
    assert_eq!(iter.next().context("second")??.number, 2);
    let err = iter
        .next()
        .context("missing error")?
        .expect_err("truncated third directory");
    assert_eq!(err.page, 3);
    assert!(iter.next().is_none());
    Ok(())
}

#[test]
fn invalid_header_reports_page_one() {
    let Err(err) = pages(Cursor::new(b"not a tiff")) else {
        panic!("invalid header accepted");
    };
    assert_eq!(err.page, 1);
}

#[test]
fn mirrored_rgb16_preserves_channel_order_and_rejects_invalid_orientation() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut output)?;
    for orientation in [2u16, 9] {
        let mut image = writer.new_image::<RGB16>(2, 1)?;
        image.encoder().write_tag(Tag::Orientation, orientation)?;
        image.write_data(&[65535, 0, 0, 0, 32896, 65535])?;
    }
    let mut iter = pages(Cursor::new(output.into_inner()))?;
    let first = iter.next().context("first")??;
    assert_eq!(first.image.as_raw(), &[0, 128, 255, 255, 0, 0]);
    let err = iter.next().context("second")?.expect_err("orientation 9");
    assert_eq!(err.page, 2);
    assert!(matches!(err.source, DecodeError::Orientation(9)));
    Ok(())
}

#[test]
fn unsupported_middle_page_stops_before_page_three() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut output)?;
    writer.write_image::<Gray8>(1, 1, &[255])?;
    writer.write_image::<Gray32Float>(1, 1, &[0.5])?;
    writer.write_image::<Gray8>(1, 1, &[0])?;
    let mut iter = pages(Cursor::new(output.into_inner()))?;
    assert_eq!(iter.next().context("first")??.number, 1);
    let err = iter.next().context("second")?.expect_err("float page");
    assert_eq!(err.page, 2);
    assert!(matches!(err.source, DecodeError::Unsupported(_)));
    assert!(iter.next().is_none());
    Ok(())
}

#[test]
fn alpha_composites_onto_white_paper() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut output)?;
    writer.write_image::<RGBA8>(3, 1, &[0, 0, 0, 0, 255, 0, 0, 128, 0, 0, 0, 255])?;
    let mut premul = writer.new_image::<RGBA8>(1, 1)?;
    premul.encoder().write_tag(Tag::ExtraSamples, 1u16)?;
    premul.write_data(&[128, 0, 0, 128])?;
    let mut iter = pages(Cursor::new(output.into_inner()))?;
    let straight = iter.next().context("normal")??;
    assert_eq!(
        straight.image.as_raw(),
        &[255, 255, 255, 255, 127, 127, 0, 0, 0]
    );
    let associated = iter.next().context("associated")??;
    assert_eq!(associated.image.as_raw(), &[255, 127, 127]);
    Ok(())
}

// Encode packed scanlines directly so the test includes row padding and WhiteIsZero.
fn packed_tiff(width: u32, height: u32, bits: u16, data: &[u8]) -> Result<Vec<u8>> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut output)?;
    let mut dir = writer.image_directory()?;
    let offset = u32::try_from(dir.write_data(data)?)?;
    dir.write_tag(Tag::ImageWidth, width)?;
    dir.write_tag(Tag::ImageLength, height)?;
    dir.write_tag(Tag::BitsPerSample, bits)?;
    dir.write_tag(Tag::PhotometricInterpretation, 0u16)?;
    dir.write_tag(Tag::RowsPerStrip, height)?;
    dir.write_tag(Tag::StripOffsets, offset)?;
    dir.write_tag(Tag::StripByteCounts, u32::try_from(data.len())?)?;
    dir.finish()?;
    Ok(output.into_inner())
}

#[test]
fn packed_grayscale_rows_ignore_padding_and_honor_polarity() -> Result<()> {
    for (bits, data, expected) in [
        (1, vec![0b10100000, 0b01011111], [0, 255, 0, 255, 0, 255]),
        (2, vec![0b00011011, 0b11010011], [255, 170, 85, 0, 170, 255]),
        (4, vec![0x0f, 0x1f, 0x8a, 0x30], [255, 0, 238, 119, 85, 204]),
    ] {
        let mut iter = pages(Cursor::new(packed_tiff(3, 2, bits, &data)?))?;
        let page = iter.next().context("packed page")??;
        assert_eq!(page.image.as_raw(), &expected.map(|v| [v; 3]).concat());
        assert!(iter.next().is_none());
    }
    Ok(())
}

#[test]
fn oversized_packed_scan_is_rejected_before_pixel_allocation() -> Result<()> {
    let data = packed_tiff(100_000, 100_000, 1, &[0])?;
    let err = pages(Cursor::new(data))?
        .next()
        .context("oversize page")?
        .expect_err("allocation limit");
    assert!(matches!(err.source, DecodeError::TooLarge(..)));
    Ok(())
}
