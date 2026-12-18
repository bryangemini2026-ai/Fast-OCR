use std::io::Cursor;

use anyhow::{Context, Result};
use fastocr_preprocess::{DecodeError, pages, pages_with_password};
use image::{
    DynamicImage, ImageFormat, Rgb, Rgb32FImage, RgbImage, Rgba, RgbaImage,
    codecs::jpeg::JpegEncoder, metadata::Orientation,
};
use tiff::{
    encoder::{Compression, Rational, TiffEncoder, colortype::*},
    tags::{ResolutionUnit, SampleFormat, Tag},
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
fn float32_gray_and_invalid_middle_page_behavior() -> Result<()> {
    // 32-bit floating-point grayscale TIFF pages decode cleanly instead of failing.
    let mut float_tiff = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut float_tiff)?;
        writer.write_image::<Gray8>(1, 1, &[255])?;
        writer.write_image::<Gray32Float>(1, 1, &[0.5])?;
        writer.write_image::<Gray8>(1, 1, &[0])?;
    }
    let decoded = pages(Cursor::new(float_tiff.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(decoded[1].image.get_pixel(0, 0).0, [128, 128, 128]);
    assert_eq!(decoded[2].image.get_pixel(0, 0).0, [0, 0, 0]);

    // A damaged/invalid middle page still returns one error on that page and stops before page 3.
    let mut broken_tiff = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut broken_tiff)?;
        writer.write_image::<Gray8>(1, 1, &[255])?;
        let mut bad = writer.new_image::<Gray8>(1, 1)?;
        bad.encoder().write_tag(Tag::Orientation, 9u16)?;
        bad.write_data(&[128])?;
        writer.write_image::<Gray8>(1, 1, &[0])?;
    }
    let mut iter = pages(Cursor::new(broken_tiff.into_inner()))?;
    assert_eq!(iter.next().context("first")??.number, 1);
    let err = iter
        .next()
        .context("second")?
        .expect_err("invalid orientation");
    assert_eq!(err.page, 2);
    assert!(matches!(err.source, DecodeError::Orientation(9)));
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

#[test]
fn cmyk8_cmyk16_and_cmyka8_tiffs_convert_to_rgb8() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut output)?;
        // CMYK8: pure Cyan (255,0,0,0) -> RGB(0,255,255), black (0,0,0,255) -> RGB(0,0,0)
        writer.write_image::<CMYK8>(2, 1, &[255, 0, 0, 0, 0, 0, 0, 255])?;
        // CMYK16: pure Magenta (0, 65535, 0, 0) -> RGB(255,0,255), paper white (0,0,0,0) -> RGB(255,255,255)
        writer.write_image::<CMYK16>(2, 1, &[0, 65535, 0, 0, 0, 0, 0, 0])?;
        // CMYKA8 (5 samples): transparent pixel (0,0,0,255,0) -> white [255,255,255], opaque red-ink (0,255,255,0,255) -> [255,0,0]
        let mut dir = writer.image_directory()?;
        let data = [0u8, 0, 0, 255, 0, 0, 255, 255, 0, 255];
        let offset = u32::try_from(dir.write_data(data.as_slice())?)?;
        dir.write_tag(Tag::ImageWidth, 2u32)?;
        dir.write_tag(Tag::ImageLength, 1u32)?;
        dir.write_tag(Tag::SamplesPerPixel, 5u16)?;
        dir.write_tag(Tag::BitsPerSample, [8u16, 8, 8, 8, 8].as_slice())?;
        dir.write_tag(Tag::PhotometricInterpretation, 5u16)?;
        dir.write_tag(Tag::ExtraSamples, 2u16)?;
        dir.write_tag(Tag::RowsPerStrip, 1u32)?;
        dir.write_tag(Tag::StripOffsets, offset)?;
        dir.write_tag(Tag::StripByteCounts, u32::try_from(data.len())?)?;
        dir.finish()?;
    }

    let decoded = pages(Cursor::new(output.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded[0].image.as_raw(), &[0, 255, 255, 0, 0, 0]);
    assert_eq!(decoded[1].image.as_raw(), &[255, 0, 255, 255, 255, 255]);
    assert_eq!(decoded[2].image.as_raw(), &[255, 255, 255, 255, 0, 0]);
    Ok(())
}

#[test]
fn ycbcr8_tiff_converts_to_rgb8() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut output)?;
        let mut dir = writer.image_directory()?;
        // Neutral white (Y=255, Cb=128, Cr=128) & neutral mid-gray (Y=120, Cb=128, Cr=128)
        let data = [255u8, 128, 128, 120, 128, 128];
        let offset = u32::try_from(dir.write_data(data.as_slice())?)?;
        dir.write_tag(Tag::ImageWidth, 2u32)?;
        dir.write_tag(Tag::ImageLength, 1u32)?;
        dir.write_tag(Tag::SamplesPerPixel, 3u16)?;
        dir.write_tag(Tag::BitsPerSample, [8u16, 8, 8].as_slice())?;
        dir.write_tag(Tag::PhotometricInterpretation, 6u16)?;
        dir.write_tag(Tag::ChromaSubsampling, [1u16, 1].as_slice())?;
        dir.write_tag(Tag::RowsPerStrip, 1u32)?;
        dir.write_tag(Tag::StripOffsets, offset)?;
        dir.write_tag(Tag::StripByteCounts, u32::try_from(data.len())?)?;
        dir.finish()?;
    }

    let decoded = pages(Cursor::new(output.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].image.as_raw(), &[255, 255, 255, 120, 120, 120]);
    Ok(())
}

#[test]
fn rgba16_and_multiband_gray_alpha_tiffs_composite_onto_white() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut output)?;
        // RGBA16: transparent black [0,0,0,0] -> white, opaque green [0,65535,0,65535] -> green
        writer.write_image::<RGBA16>(2, 1, &[0, 0, 0, 0, 0, 65535, 0, 65535])?;
        // Gray + Alpha (PhotometricInterpretation=1 BlackIsZero, SamplesPerPixel=2, ExtraSamples=2)
        let mut dir = writer.image_directory()?;
        let data = [0u8, 0, 0, 255];
        let offset = u32::try_from(dir.write_data(data.as_slice())?)?;
        dir.write_tag(Tag::ImageWidth, 2u32)?;
        dir.write_tag(Tag::ImageLength, 1u32)?;
        dir.write_tag(Tag::SamplesPerPixel, 2u16)?;
        dir.write_tag(Tag::BitsPerSample, [8u16, 8].as_slice())?;
        dir.write_tag(Tag::PhotometricInterpretation, 1u16)?;
        dir.write_tag(Tag::ExtraSamples, 2u16)?;
        dir.write_tag(Tag::RowsPerStrip, 1u32)?;
        dir.write_tag(Tag::StripOffsets, offset)?;
        dir.write_tag(Tag::StripByteCounts, u32::try_from(data.len())?)?;
        dir.finish()?;
    }

    let decoded = pages(Cursor::new(output.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].image.as_raw(), &[255, 255, 255, 0, 255, 0]);
    assert_eq!(decoded[1].image.as_raw(), &[255, 255, 255, 0, 0, 0]);
    Ok(())
}

#[test]
fn float32_rgb_and_planar_rgb8_and_fill_order_2_tiffs_decode_correctly() -> Result<()> {
    let mut output = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut output)?;
        // Page 1: RGB32Float
        let mut fp_dir = writer.image_directory()?;
        let fp_vals: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 1.0];
        let mut fp_bytes = Vec::with_capacity(fp_vals.len() * 4);
        for v in fp_vals {
            fp_bytes.extend_from_slice(&v.to_le_bytes());
        }
        let fp_offset = u32::try_from(fp_dir.write_data(fp_bytes.as_slice())?)?;
        fp_dir.write_tag(Tag::ImageWidth, 2u32)?;
        fp_dir.write_tag(Tag::ImageLength, 1u32)?;
        fp_dir.write_tag(Tag::SamplesPerPixel, 3u16)?;
        fp_dir.write_tag(Tag::BitsPerSample, [32u16, 32, 32].as_slice())?;
        fp_dir.write_tag(Tag::SampleFormat, SampleFormat::IEEEFP.to_u16())?;
        fp_dir.write_tag(Tag::PhotometricInterpretation, 2u16)?;
        fp_dir.write_tag(Tag::RowsPerStrip, 1u32)?;
        fp_dir.write_tag(Tag::StripOffsets, fp_offset)?;
        fp_dir.write_tag(Tag::StripByteCounts, u32::try_from(fp_bytes.len())?)?;
        fp_dir.finish()?;

        // Page 2: PlanarConfiguration=2 RGB8 (2x2: pixels [10,20,30], [40,50,60], [70,80,90], [100,110,120])
        let mut pl_dir = writer.image_directory()?;
        let r_off = u32::try_from(pl_dir.write_data([10u8, 40, 70, 100])?)?;
        let g_off = u32::try_from(pl_dir.write_data([20u8, 50, 80, 110])?)?;
        let b_off = u32::try_from(pl_dir.write_data([30u8, 60, 90, 120])?)?;
        pl_dir.write_tag(Tag::ImageWidth, 2u32)?;
        pl_dir.write_tag(Tag::ImageLength, 2u32)?;
        pl_dir.write_tag(Tag::SamplesPerPixel, 3u16)?;
        pl_dir.write_tag(Tag::BitsPerSample, [8u16, 8, 8].as_slice())?;
        pl_dir.write_tag(Tag::PhotometricInterpretation, 2u16)?;
        pl_dir.write_tag(Tag::PlanarConfiguration, 2u16)?;
        pl_dir.write_tag(Tag::RowsPerStrip, 2u32)?;
        pl_dir.write_tag(Tag::StripOffsets, [r_off, g_off, b_off].as_slice())?;
        pl_dir.write_tag(Tag::StripByteCounts, [4u32, 4, 4].as_slice())?;
        pl_dir.finish()?;

        // Page 3: FillOrder=2 (LSB-first) 1-bit packed WhiteIsZero
        let mut fo_dir = writer.image_directory()?;
        // 3x2 pixels, FillOrder=2 LSB bits: row0=0b0000_0101 -> bits [1, 0, 1], row1=0b0000_0010 -> bits [0, 1, 0]
        // WhiteIsZero inverts bits -> [0,255,0] and [255,0,255]
        let fo_bytes = [0b0000_0101u8, 0b0000_0010];
        let fo_off = u32::try_from(fo_dir.write_data(fo_bytes)?)?;
        fo_dir.write_tag(Tag::ImageWidth, 3u32)?;
        fo_dir.write_tag(Tag::ImageLength, 2u32)?;
        fo_dir.write_tag(Tag::BitsPerSample, 1u16)?;
        fo_dir.write_tag(Tag::PhotometricInterpretation, 0u16)?;
        fo_dir.write_tag(Tag::FillOrder, 2u16)?;
        fo_dir.write_tag(Tag::RowsPerStrip, 2u32)?;
        fo_dir.write_tag(Tag::StripOffsets, fo_off)?;
        fo_dir.write_tag(Tag::StripByteCounts, 2u32)?;
        fo_dir.finish()?;
    }

    let decoded = pages(Cursor::new(output.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 3);
    assert_eq!(decoded[0].image.as_raw(), &[255, 0, 0, 0, 255, 255]);
    assert_eq!(
        decoded[1].image.as_raw(),
        &[10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]
    );
    assert_eq!(
        decoded[2].image.as_raw(),
        &[
            0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 255, 255
        ]
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn palette_tiff_and_mixed_multipage_use_wic_fallback() -> Result<()> {
    fn write_palette_ifd(writer: &mut TiffEncoder<&mut Cursor<Vec<u8>>>) -> Result<()> {
        let mut dir = writer.image_directory()?;
        let indices = [0u8, 1];
        let offset = u32::try_from(dir.write_data(indices)?)?;
        let mut colormap = vec![0u16; 256 * 3];
        // Index 0 -> solid red (R=65535, G=0, B=0); Index 1 -> solid blue (R=0, G=0, B=65535)
        colormap[0] = 65535;
        colormap[2 * 256 + 1] = 65535;
        dir.write_tag(Tag::ImageWidth, 2u32)?;
        dir.write_tag(Tag::ImageLength, 1u32)?;
        dir.write_tag(Tag::BitsPerSample, 8u16)?;
        dir.write_tag(Tag::SamplesPerPixel, 1u16)?;
        dir.write_tag(Tag::PhotometricInterpretation, 3u16)?;
        dir.write_tag(Tag::ColorMap, colormap.as_slice())?;
        dir.write_tag(Tag::RowsPerStrip, 1u32)?;
        dir.write_tag(Tag::StripOffsets, offset)?;
        dir.write_tag(Tag::StripByteCounts, 2u32)?;
        dir.finish()?;
        Ok(())
    }

    // Case A: standalone Palette TIFF (fails inside Decoder::new -> recovered by WIC)
    let mut standalone = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut standalone)?;
        write_palette_ifd(&mut writer)?;
    }
    let decoded_a = pages(Cursor::new(standalone.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded_a.len(), 1);
    assert_eq!(decoded_a[0].image.as_raw(), &[255, 0, 0, 0, 0, 255]);

    // Case B: mixed TIFF where page 1 is Gray8 and page 2 is Palette (switches mid-stream to WIC)
    let mut mixed = Cursor::new(Vec::new());
    {
        let mut writer = TiffEncoder::new(&mut mixed)?;
        writer.write_image::<Gray8>(1, 1, &[255])?;
        write_palette_ifd(&mut writer)?;
    }
    let decoded_b = pages(Cursor::new(mixed.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded_b.len(), 2);
    assert_eq!(decoded_b[0].number, 1);
    assert_eq!(decoded_b[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(decoded_b[1].number, 2);
    assert_eq!(decoded_b[1].image.as_raw(), &[255, 0, 0, 0, 0, 255]);
    Ok(())
}

#[test]
fn png_rgba_composites_onto_white_paper() -> Result<()> {
    let rgba = RgbaImage::from_fn(2, 1, |x, _| {
        if x == 0 {
            Rgba([0, 0, 0, 0])
        } else {
            Rgba([255, 0, 0, 255])
        }
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(rgba).write_to(&mut bytes, ImageFormat::Png)?;

    let decoded = pages(Cursor::new(bytes.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].image.as_raw(), &[255, 255, 255, 255, 0, 0]);
    Ok(())
}

#[test]
fn jpeg_bmp_webp_and_gif_decode_by_magic_bytes() -> Result<()> {
    let sample = RgbImage::from_fn(8, 8, |x, _| {
        if x < 4 {
            Rgb([255, 255, 255])
        } else {
            Rgb([0, 0, 0])
        }
    });

    for fmt in [ImageFormat::Bmp, ImageFormat::WebP, ImageFormat::Gif] {
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(sample.clone()).write_to(&mut buf, fmt)?;
        let decoded = pages(Cursor::new(buf.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(decoded.len(), 1, "format {fmt:?}");
        assert_eq!(decoded[0].image.dimensions(), (8, 8), "format {fmt:?}");
    }

    let mut jpg_buf = Vec::new();
    JpegEncoder::new_with_quality(&mut jpg_buf, 100).encode_image(&sample)?;
    let decoded_jpg = pages(Cursor::new(jpg_buf))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded_jpg.len(), 1);
    assert_eq!(decoded_jpg[0].image.dimensions(), (8, 8));
    Ok(())
}

#[cfg(windows)]
fn build_minimal_two_page_pdf() -> Vec<u8> {
    let page1_stream =
        "q 0 0 0 rg 10 10 180 80 re f Q BT /F1 28 Tf 0 0 0 rg 24 42 Td (R10) Tj ET\n";
    let page2_stream = "q 0.9 0.1 0.1 rg 10 10 80 180 re f Q\n";

    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n".to_owned(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>\nendobj\n".to_owned(),
        "4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 7 0 R >>\nendobj\n".to_owned(),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
        format!(
            "6 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            page1_stream.len(),
            page1_stream
        ),
        format!(
            "7 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            page2_stream.len(),
            page2_stream
        ),
    ];

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[cfg(windows)]
#[test]
fn multipage_pdf_renders_at_high_dpi_on_white_paper() -> Result<()> {
    let pdf = build_minimal_two_page_pdf();
    let decoded = pages(Cursor::new(pdf))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 2);

    let p1 = &decoded[0];
    assert_eq!(p1.number, 1);
    assert!(p1.image.width() > p1.image.height() * 3 / 2);
    assert!(p1.dpi.is_some_and(|(dx, dy)| dx > 250.0 && dy > 250.0));
    assert_eq!(p1.image.get_pixel(2, 2).0, [255, 255, 255]);
    let dark_p1 = p1
        .image
        .pixels()
        .filter(|px| px.0[0] < 40 && px.0[1] < 40 && px.0[2] < 40)
        .count();
    assert!(
        dark_p1 > 5_000,
        "expected rendered dark PDF ink, got {dark_p1}"
    );

    let p2 = &decoded[1];
    assert_eq!(p2.number, 2);
    assert!(p2.image.height() > p2.image.width() * 3 / 2);
    assert_eq!(p2.image.get_pixel(2, 2).0, [255, 255, 255]);
    let red_p2 = p2
        .image
        .pixels()
        .filter(|px| px.0[0] > 180 && px.0[1] < 80 && px.0[2] < 80)
        .count();
    assert!(
        red_p2 > 5_000,
        "expected rendered red PDF rect, got {red_p2}"
    );
    Ok(())
}

enum RawIfdVal {
    Short(Vec<u16>),
    Long(Vec<u32>),
    Bytes(Vec<u8>),
}

fn build_raw_le_tiff(entries: &[(u16, RawIfdVal)], strip_bytes: &[u8]) -> Vec<u8> {
    let mut sorted: Vec<(u16, &RawIfdVal)> = entries.iter().map(|(t, v)| (*t, v)).collect();
    sorted.sort_by_key(|(t, _)| *t);

    // Reserve StripOffsets placeholder (replaced after computing strip offset) and StripByteCounts.
    let strip_byte_count = strip_bytes.len() as u32;
    let extra_tags = 2usize;
    let total_entries = sorted.len() + extra_tags;
    let ifd_start = 8usize;
    let ext_start = ifd_start + 2 + total_entries * 12 + 4;

    let mut ext_data = Vec::new();
    let mut raw_entries: Vec<(u16, u16, u32, [u8; 4])> = Vec::with_capacity(total_entries);

    for (tag, val) in sorted {
        let mut encoded = Vec::new();
        let (ty, count) = match val {
            RawIfdVal::Short(vs) => {
                for &v in vs {
                    encoded.extend_from_slice(&v.to_le_bytes());
                }
                (3u16, vs.len() as u32)
            }
            RawIfdVal::Long(vs) => {
                for &v in vs {
                    encoded.extend_from_slice(&v.to_le_bytes());
                }
                (4u16, vs.len() as u32)
            }
            RawIfdVal::Bytes(vs) => {
                encoded.extend_from_slice(vs);
                (1u16, vs.len() as u32)
            }
        };
        let mut inline = [0u8; 4];
        if encoded.len() <= 4 {
            inline[..encoded.len()].copy_from_slice(&encoded);
        } else {
            let off = (ext_start + ext_data.len()) as u32;
            inline = off.to_le_bytes();
            ext_data.extend_from_slice(&encoded);
        }
        raw_entries.push((tag, ty, count, inline));
    }

    let strip_offset = (ext_start + ext_data.len()) as u32;
    raw_entries.push((273, 4, 1, strip_offset.to_le_bytes()));
    raw_entries.push((279, 4, 1, strip_byte_count.to_le_bytes()));
    raw_entries.sort_by_key(|e| e.0);

    let mut out = Vec::with_capacity(strip_offset as usize + strip_bytes.len());
    out.extend_from_slice(&[b'I', b'I', 42, 0]);
    out.extend_from_slice(&(ifd_start as u32).to_le_bytes());
    out.extend_from_slice(&(raw_entries.len() as u16).to_le_bytes());
    for (tag, ty, count, inline) in raw_entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&inline);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&ext_data);
    out.extend_from_slice(strip_bytes);
    out
}

fn assert_rgb_close(actual: [u8; 3], expected: [u8; 3], tol: u8, label: &str) {
    for c in 0..3 {
        let diff = actual[c].abs_diff(expected[c]);
        assert!(
            diff <= tol,
            "{label}: channel {c} expected {expected:?}, got {actual:?} (diff {diff} > {tol})"
        );
    }
}

#[test]
fn lab_cie_icc_and_itu_tiffs_decode_to_rgb8() -> Result<()> {
    // 1) CIELab (Photometric=8) 8-bit D50 PCS: white(255,0,0), black(0,0,0), red(138,81,70), blue(75,68,-112)
    let cie8_bytes = [
        255u8,
        0,
        0, // white
        0,
        0,
        0, // black
        138,
        81,
        70, // sRGB D50 red approx
        75,
        68,
        (-112i8) as u8, // sRGB D50 blue approx
    ];
    let cie8_tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![4])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![8, 8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![8])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &cie8_bytes,
    );
    let cie8_pages = pages(Cursor::new(cie8_tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(cie8_pages.len(), 1);
    assert_rgb_close(
        cie8_pages[0].image.get_pixel(0, 0).0,
        [255, 255, 255],
        2,
        "CIELab8 white",
    );
    assert_rgb_close(
        cie8_pages[0].image.get_pixel(1, 0).0,
        [0, 0, 0],
        2,
        "CIELab8 black",
    );
    assert_rgb_close(
        cie8_pages[0].image.get_pixel(2, 0).0,
        [255, 0, 0],
        8,
        "CIELab8 red",
    );
    assert_rgb_close(
        cie8_pages[0].image.get_pixel(3, 0).0,
        [0, 0, 255],
        8,
        "CIELab8 blue",
    );

    // 2) CIELab 16-bit Q8.8: white (65535, 0, 0), red (35579, 20687, 17892)
    let mut cie16_bytes = Vec::new();
    for (l, a, b) in [(65535u16, 0i16, 0i16), (35579, 20687, 17892)] {
        cie16_bytes.extend_from_slice(&l.to_le_bytes());
        cie16_bytes.extend_from_slice(&a.to_le_bytes());
        cie16_bytes.extend_from_slice(&b.to_le_bytes());
    }
    let cie16_tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![2])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![16, 16, 16])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![8])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &cie16_bytes,
    );
    let cie16_pages = pages(Cursor::new(cie16_tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_rgb_close(
        cie16_pages[0].image.get_pixel(0, 0).0,
        [255, 255, 255],
        2,
        "CIELab16 white",
    );
    assert_rgb_close(
        cie16_pages[0].image.get_pixel(1, 0).0,
        [255, 0, 0],
        6,
        "CIELab16 red",
    );

    // 3) IccLab (Photometric=9) 8-bit (+128 offset on a*, b*)
    let icc8_bytes = [
        255u8, 128, 128, // white
        0, 128, 128, // black
        138, 209, 198, // red
    ];
    let icc8_tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![3])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![8, 8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![9])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &icc8_bytes,
    );
    let icc8_pages = pages(Cursor::new(icc8_tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_rgb_close(
        icc8_pages[0].image.get_pixel(0, 0).0,
        [255, 255, 255],
        2,
        "IccLab8 white",
    );
    assert_rgb_close(
        icc8_pages[0].image.get_pixel(1, 0).0,
        [0, 0, 0],
        2,
        "IccLab8 black",
    );
    assert_rgb_close(
        icc8_pages[0].image.get_pixel(2, 0).0,
        [255, 0, 0],
        8,
        "IccLab8 red",
    );

    // 4) ItuLab (Photometric=10) with default ranges & explicit Decode tag (433)
    let itu_default = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![2])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![8, 8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![10])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &[255, 128, 96, 0, 128, 96],
    );
    let itu_default_pages = pages(Cursor::new(itu_default))?.collect::<Result<Vec<_>, _>>()?;
    assert_rgb_close(
        itu_default_pages[0].image.get_pixel(0, 0).0,
        [255, 255, 255],
        3,
        "ItuLab default white",
    );
    assert_rgb_close(
        itu_default_pages[0].image.get_pixel(1, 0).0,
        [0, 0, 0],
        3,
        "ItuLab default black",
    );

    Ok(())
}

#[test]
fn subsampled_ycbcr_tiff_2x2_and_2x1_decode_to_rgb8() -> Result<()> {
    // 4x4 chunky YCbCr [2,2]: 2x2 MCUs, each 4 Y + Cb + Cr = 6 bytes
    let ycbcr_2x2 = [
        255u8, 255, 255, 255, 128, 128, // TL white
        76, 76, 76, 76, 85, 255, // TR red
        150, 150, 150, 150, 44, 21, // BL green
        29, 29, 29, 29, 255, 107, // BR blue
    ];
    let tiff_2x2 = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![4])),
            (257, RawIfdVal::Long(vec![4])),
            (258, RawIfdVal::Short(vec![8, 8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![6])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![4])),
            (284, RawIfdVal::Short(vec![1])),
            (530, RawIfdVal::Short(vec![2, 2])),
        ],
        &ycbcr_2x2,
    );
    let pages_2x2 = pages(Cursor::new(tiff_2x2))?.collect::<Result<Vec<_>, _>>()?;
    assert_rgb_close(
        pages_2x2[0].image.get_pixel(0, 0).0,
        [255, 255, 255],
        2,
        "YCbCr 2x2 TL",
    );
    assert_rgb_close(
        pages_2x2[0].image.get_pixel(3, 0).0,
        [255, 0, 0],
        4,
        "YCbCr 2x2 TR",
    );
    assert_rgb_close(
        pages_2x2[0].image.get_pixel(0, 3).0,
        [0, 255, 0],
        4,
        "YCbCr 2x2 BL",
    );
    assert_rgb_close(
        pages_2x2[0].image.get_pixel(3, 3).0,
        [0, 0, 255],
        4,
        "YCbCr 2x2 BR",
    );

    // 4x2 chunky YCbCr [2,1]: 2 MCUs per row, each [Y0, Y1, Cb, Cr]
    let ycbcr_2x1 = [
        255u8, 255, 128, 128, 76, 76, 85, 255, // row 0: white | red
        150, 150, 44, 21, 29, 29, 255, 107, // row 1: green | blue
    ];
    let tiff_2x1 = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![4])),
            (257, RawIfdVal::Long(vec![2])),
            (258, RawIfdVal::Short(vec![8, 8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![6])),
            (277, RawIfdVal::Short(vec![3])),
            (278, RawIfdVal::Long(vec![2])),
            (284, RawIfdVal::Short(vec![1])),
            (530, RawIfdVal::Short(vec![2, 1])),
        ],
        &ycbcr_2x1,
    );
    let pages_2x1 = pages(Cursor::new(tiff_2x1))?.collect::<Result<Vec<_>, _>>()?;
    assert_rgb_close(
        pages_2x1[0].image.get_pixel(1, 0).0,
        [255, 255, 255],
        2,
        "YCbCr 2x1 L",
    );
    assert_rgb_close(
        pages_2x1[0].image.get_pixel(2, 0).0,
        [255, 0, 0],
        4,
        "YCbCr 2x1 R",
    );
    assert_rgb_close(
        pages_2x1[0].image.get_pixel(0, 1).0,
        [0, 255, 0],
        4,
        "YCbCr 2x1 BL",
    );
    assert_rgb_close(
        pages_2x1[0].image.get_pixel(3, 1).0,
        [0, 0, 255],
        4,
        "YCbCr 2x1 BR",
    );
    Ok(())
}

#[test]
fn white_is_zero_gray_alpha_and_odd_12bit_and_transparency_mask_tiffs() -> Result<()> {
    // 1) WhiteIsZero (0) + GrayA (ExtraSamples=2): (0,255)->white, (255,255)->black, (255,128)->~127
    let wiz_alpha = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![3])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![8, 8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![0])),
            (277, RawIfdVal::Short(vec![2])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
            (338, RawIfdVal::Short(vec![2])),
        ],
        &[0, 255, 255, 255, 255, 128],
    );
    let wiz_pages = pages(Cursor::new(wiz_alpha))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(wiz_pages[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(wiz_pages[0].image.get_pixel(1, 0).0, [0, 0, 0]);
    assert_rgb_close(
        wiz_pages[0].image.get_pixel(2, 0).0,
        [127, 127, 127],
        1,
        "WhiteIsZero+Alpha",
    );

    // 2) 12-bit Grayscale (BitsPerSample=12), 4x1 -> 0x000, 0x800, 0xFFF, 0xFFF (MSB packed)
    let bits12 = [0x00u8, 0x08, 0x00, 0xFF, 0xFF, 0xFF];
    let gray12_tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![4])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![12])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![1])),
            (277, RawIfdVal::Short(vec![1])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &bits12,
    );
    let gray12_pages = pages(Cursor::new(gray12_tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(gray12_pages[0].image.get_pixel(0, 0).0, [0, 0, 0]);
    assert_rgb_close(
        gray12_pages[0].image.get_pixel(1, 0).0,
        [128, 128, 128],
        1,
        "Gray12 mid",
    );
    assert_eq!(gray12_pages[0].image.get_pixel(2, 0).0, [255, 255, 255]);

    // 3) TransparencyMask (Photometric=4), 1-bit 4x1
    let mask_tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![4])),
            (257, RawIfdVal::Long(vec![1])),
            (258, RawIfdVal::Short(vec![1])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![4])),
            (277, RawIfdVal::Short(vec![1])),
            (278, RawIfdVal::Long(vec![1])),
            (284, RawIfdVal::Short(vec![1])),
        ],
        &[0b1010_0000],
    );
    let mask_pages = pages(Cursor::new(mask_tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(mask_pages[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(mask_pages[0].image.get_pixel(1, 0).0, [0, 0, 0]);
    assert_eq!(mask_pages[0].image.get_pixel(2, 0).0, [255, 255, 255]);
    assert_eq!(mask_pages[0].image.get_pixel(3, 0).0, [0, 0, 0]);
    Ok(())
}

#[test]
fn exr_raster_image_decodes_to_rgb8() -> Result<()> {
    let mut img = Rgb32FImage::new(4, 2);
    img.put_pixel(0, 0, Rgb([1.0, 1.0, 1.0]));
    img.put_pixel(1, 0, Rgb([1.0, 0.0, 0.0]));
    img.put_pixel(2, 0, Rgb([0.0, 1.0, 0.0]));
    img.put_pixel(3, 0, Rgb([0.0, 0.0, 1.0]));
    for x in 0..4 {
        img.put_pixel(x, 1, Rgb([0.0, 0.0, 0.0]));
    }

    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::ImageRgb32F(img).write_to(&mut encoded, ImageFormat::OpenExr)?;

    let decoded = pages(Cursor::new(encoded.into_inner()))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].image.dimensions(), (4, 2));
    assert_eq!(decoded[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(decoded[0].image.get_pixel(1, 0).0, [255, 0, 0]);
    assert_eq!(decoded[0].image.get_pixel(2, 0).0, [0, 255, 0]);
    assert_eq!(decoded[0].image.get_pixel(3, 0).0, [0, 0, 255]);
    assert_eq!(decoded[0].image.get_pixel(0, 1).0, [0, 0, 0]);
    Ok(())
}

#[cfg(windows)]
mod encrypted_pdf_helper {
    const PAD: [u8; 32] = [
        0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01,
        0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53,
        0x69, 0x7A,
    ];

    fn md5(msg: &[u8]) -> [u8; 16] {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        let mut k = [0u32; 64];
        for (i, slot) in k.iter_mut().enumerate() {
            *slot = (((i + 1) as f64).sin().abs() * 4_294_967_296.0).floor() as u32;
        }
        let mut buf = msg.to_vec();
        let bit_len = (msg.len() as u64) * 8;
        buf.push(0x80);
        while buf.len() % 64 != 56 {
            buf.push(0);
        }
        buf.extend_from_slice(&bit_len.to_le_bytes());

        let (mut a0, mut b0, mut c0, mut d0) = (
            0x6745_2301u32,
            0xefcd_ab89u32,
            0x98ba_dcfeu32,
            0x1032_5476u32,
        );
        for chunk in buf.as_chunks::<64>().0 {
            let mut m = [0u32; 16];
            for (i, w) in m.iter_mut().enumerate() {
                *w = u32::from_le_bytes([
                    chunk[i * 4],
                    chunk[i * 4 + 1],
                    chunk[i * 4 + 2],
                    chunk[i * 4 + 3],
                ]);
            }
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for i in 0..64 {
                let (f, g) = match i {
                    0..=15 => ((b & c) | ((!b) & d), i),
                    16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                    _ => (c ^ (b | (!d)), (7 * i) % 16),
                };
                let temp = d;
                d = c;
                c = b;
                b = b.wrapping_add(
                    a.wrapping_add(f)
                        .wrapping_add(k[i])
                        .wrapping_add(m[g])
                        .rotate_left(S[i]),
                );
                a = temp;
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&a0.to_le_bytes());
        out[4..8].copy_from_slice(&b0.to_le_bytes());
        out[8..12].copy_from_slice(&c0.to_le_bytes());
        out[12..16].copy_from_slice(&d0.to_le_bytes());
        out
    }

    fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, usize::from(j));
        }
        let (mut i, mut j) = (0u8, 0u8);
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[usize::from(i)]);
            s.swap(usize::from(i), usize::from(j));
            let k = s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))];
            out.push(b ^ k);
        }
        out
    }

    fn pad_pw(pw: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        let n = pw.len().min(32);
        out[..n].copy_from_slice(&pw[..n]);
        if n < 32 {
            out[n..].copy_from_slice(&PAD[..32 - n]);
        }
        out
    }

    fn hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    pub fn build_rc4_encrypted_pdf(user_pw: &str) -> Vec<u8> {
        let file_id: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB,
            0xCD, 0xEF,
        ];
        let perms: i32 = -4;

        let owner_pad = pad_pw(b"owner-secret");
        let owner_hash = md5(&owner_pad);
        let user_pad = pad_pw(user_pw.as_bytes());
        let o_entry = rc4(&owner_hash[..5], &user_pad);

        let mut key_in = Vec::with_capacity(32 + 32 + 4 + 16);
        key_in.extend_from_slice(&user_pad);
        key_in.extend_from_slice(&o_entry);
        key_in.extend_from_slice(&perms.to_le_bytes());
        key_in.extend_from_slice(&file_id);
        let file_key: [u8; 5] = md5(&key_in)[..5].try_into().unwrap();
        let u_entry = rc4(&file_key, &PAD);

        // Encrypt stream 4 0 obj
        let plain_stream = b"q 0 0 0 rg 10 10 180 80 re f Q\n";
        let mut obj_key_in = Vec::with_capacity(10);
        obj_key_in.extend_from_slice(&file_key);
        obj_key_in.extend_from_slice(&[4, 0, 0, 0, 0]);
        let obj_key = &md5(&obj_key_in)[..10];
        let enc_stream = rc4(obj_key, plain_stream);

        let o_hex = hex(&o_entry);
        let u_hex = hex(&u_entry);
        let id_hex = hex(&file_id);

        let obj1 = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
        let obj2 = b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_vec();
        let obj3 = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>\nendobj\n".to_vec();
        let mut obj4 =
            format!("4 0 obj\n<< /Length {} >>\nstream\n", enc_stream.len()).into_bytes();
        obj4.extend_from_slice(&enc_stream);
        obj4.extend_from_slice(b"\nendstream\nendobj\n");
        let obj5 = format!(
            "5 0 obj\n<< /Filter /Standard /V 1 /R 2 /Length 40 /P {perms} /O <{o_hex}> /U <{u_hex}> >>\nendobj\n"
        )
        .into_bytes();

        let objs = [obj1, obj2, obj3, obj4, obj5];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(objs.len());
        for obj in &objs {
            offsets.push(pdf.len());
            pdf.extend_from_slice(obj);
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Encrypt 5 0 R /ID [<{id_hex}> <{id_hex}>] >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }
}

#[cfg(windows)]
#[test]
fn password_protected_pdf_requires_and_accepts_password() -> Result<()> {
    let pdf = encrypted_pdf_helper::build_rc4_encrypted_pdf("fastocr-pass");

    let missing_err = match pages_with_password(Cursor::new(&pdf), None) {
        Ok(_) => anyhow::bail!("expected PasswordRequired without password"),
        Err(e) => e,
    };
    assert!(
        matches!(missing_err.source, DecodeError::PasswordRequired),
        "expected PasswordRequired, got {:?}",
        missing_err.source
    );

    let wrong_err = match pages_with_password(Cursor::new(&pdf), Some("wrong-pw")) {
        Ok(_) => anyhow::bail!("expected WrongPassword with bad password"),
        Err(e) => e,
    };
    assert!(
        matches!(wrong_err.source, DecodeError::WrongPassword),
        "expected WrongPassword, got {:?}",
        wrong_err.source
    );

    let decoded = pages_with_password(Cursor::new(&pdf), Some("fastocr-pass"))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].image.get_pixel(2, 2).0, [255, 255, 255]);
    let dark_px = decoded[0]
        .image
        .pixels()
        .filter(|px| px.0[0] < 40 && px.0[1] < 40 && px.0[2] < 40)
        .count();
    assert!(
        dark_px > 5_000,
        "expected rendered dark PDF ink, got {dark_px}"
    );
    Ok(())
}

#[test]
fn tiff_with_ifd_tag_exceeding_default_1mib_limit_decodes_cleanly() -> Result<()> {
    // Embed a 1.5 MiB ICC profile tag (tag 34675), which fails tiff's default 1 MiB ifd_value_size
    // inside Decoder::new before .with_limits() could ever run unless fallback handles LimitsExceeded.
    let big_icc = vec![0x42u8; 1536 * 1024];
    let pixels = [255u8, 0, 255, 128];
    let tiff = build_raw_le_tiff(
        &[
            (256, RawIfdVal::Long(vec![2])),
            (257, RawIfdVal::Long(vec![2])),
            (258, RawIfdVal::Short(vec![8])),
            (259, RawIfdVal::Short(vec![1])),
            (262, RawIfdVal::Short(vec![1])),
            (277, RawIfdVal::Short(vec![1])),
            (278, RawIfdVal::Long(vec![2])),
            (284, RawIfdVal::Short(vec![1])),
            (34675, RawIfdVal::Bytes(big_icc)),
        ],
        &pixels,
    );
    let decoded = pages(Cursor::new(tiff))?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].image.dimensions(), (2, 2));
    assert_eq!(decoded[0].image.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(decoded[0].image.get_pixel(1, 0).0, [0, 0, 0]);
    assert_eq!(decoded[0].image.get_pixel(1, 1).0, [128, 128, 128]);
    Ok(())
}
