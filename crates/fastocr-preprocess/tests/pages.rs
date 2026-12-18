use std::io::Cursor;

use anyhow::{Context, Result};
use fastocr_preprocess::{DecodeError, pages};
use image::{
    DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage, codecs::jpeg::JpegEncoder,
    metadata::Orientation,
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
