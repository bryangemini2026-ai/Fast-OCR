//! Pure-Rust fallback decoder reading raw TIFF IFD tags, strips/tiles, and exotic color spaces.

use std::{collections::HashSet, convert::Infallible, io::Read};

use fax::{BitReader, ByteReader, Color as FaxColor, decoder as fax_decoder, maps};
use flate2::read::ZlibDecoder;
use image::{DynamicImage, Rgb, RgbImage, metadata::Orientation};
use tiff::TiffError;
use weezl::{BitOrder, decode::Decoder as LzwDecoder};
use zune_jpeg::{JpegDecoder, zune_core};

use crate::{
    DecodeError, Page, PageError, composite_channel_on_white, lab_star_to_srgb, max_output_pixels,
};

const TAG_IMAGE_WIDTH: u16 = 256;
const TAG_IMAGE_LENGTH: u16 = 257;
const TAG_BITS_PER_SAMPLE: u16 = 258;
const TAG_COMPRESSION: u16 = 259;
const TAG_PHOTOMETRIC: u16 = 262;
const TAG_FILL_ORDER: u16 = 266;
const TAG_STRIP_OFFSETS: u16 = 273;
const TAG_ORIENTATION: u16 = 274;
const TAG_SAMPLES_PER_PIXEL: u16 = 277;
const TAG_ROWS_PER_STRIP: u16 = 278;
const TAG_STRIP_BYTE_COUNTS: u16 = 279;
const TAG_X_RESOLUTION: u16 = 282;
const TAG_Y_RESOLUTION: u16 = 283;
const TAG_PLANAR_CONFIG: u16 = 284;
const TAG_RESOLUTION_UNIT: u16 = 296;
const TAG_PREDICTOR: u16 = 317;
const TAG_COLOR_MAP: u16 = 320;
const TAG_TILE_WIDTH: u16 = 322;
const TAG_TILE_LENGTH: u16 = 323;
const TAG_TILE_OFFSETS: u16 = 324;
const TAG_TILE_BYTE_COUNTS: u16 = 325;
const TAG_EXTRA_SAMPLES: u16 = 338;
const TAG_SAMPLE_FORMAT: u16 = 339;
const TAG_JPEG_TABLES: u16 = 347;
const TAG_DECODE: u16 = 433;
const TAG_YCBCR_COEFFICIENTS: u16 = 529;
const TAG_YCBCR_SUBSAMPLING: u16 = 530;

#[cfg(target_pointer_width = "64")]
const MAX_CHUNK_DECOMPRESSED_BYTES: usize = 1024 * 1024 * 1024;
#[cfg(not(target_pointer_width = "64"))]
const MAX_CHUNK_DECOMPRESSED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8]) -> Option<u16> {
        let arr: [u8; 2] = b.get(..2)?.try_into().ok()?;
        Some(match self {
            Self::Little => u16::from_le_bytes(arr),
            Self::Big => u16::from_be_bytes(arr),
        })
    }

    fn u32(self, b: &[u8]) -> Option<u32> {
        let arr: [u8; 4] = b.get(..4)?.try_into().ok()?;
        Some(match self {
            Self::Little => u32::from_le_bytes(arr),
            Self::Big => u32::from_be_bytes(arr),
        })
    }

    fn i32(self, b: &[u8]) -> Option<i32> {
        self.u32(b).map(|v| v as i32)
    }

    fn u64(self, b: &[u8]) -> Option<u64> {
        let arr: [u8; 8] = b.get(..8)?.try_into().ok()?;
        Some(match self {
            Self::Little => u64::from_le_bytes(arr),
            Self::Big => u64::from_be_bytes(arr),
        })
    }
}

struct TagEntry {
    tag: u16,
    field_type: u16,
    count: u64,
    inline_or_offset: Vec<u8>,
}

struct TiffBytes<'a> {
    data: &'a [u8],
    endian: Endian,
    bigtiff: bool,
}

impl<'a> TiffBytes<'a> {
    fn parse(data: &'a [u8]) -> Result<(Self, u64), DecodeError> {
        if data.len() < 8 {
            return Err(DecodeError::Layout);
        }
        let endian = match &data[..2] {
            b"II" => Endian::Little,
            b"MM" => Endian::Big,
            _ => return Err(DecodeError::Layout),
        };
        let magic = endian.u16(&data[2..]).ok_or(DecodeError::Layout)?;
        match magic {
            42 => {
                let first_ifd = u64::from(endian.u32(&data[4..]).ok_or(DecodeError::Layout)?);
                Ok((
                    Self {
                        data,
                        endian,
                        bigtiff: false,
                    },
                    first_ifd,
                ))
            }
            43 => {
                if data.len() < 16 {
                    return Err(DecodeError::Layout);
                }
                let offset_size = endian.u16(&data[4..]).ok_or(DecodeError::Layout)?;
                let zero = endian.u16(&data[6..]).ok_or(DecodeError::Layout)?;
                if offset_size != 8 || zero != 0 {
                    return Err(DecodeError::Layout);
                }
                let first_ifd = endian.u64(&data[8..]).ok_or(DecodeError::Layout)?;
                Ok((
                    Self {
                        data,
                        endian,
                        bigtiff: true,
                    },
                    first_ifd,
                ))
            }
            _ => Err(DecodeError::Layout),
        }
    }

    fn read_ifd(&self, offset: u64) -> Result<(Vec<TagEntry>, u64), DecodeError> {
        let off = usize::try_from(offset).map_err(|_| DecodeError::Layout)?;
        if self.bigtiff {
            let count = usize::try_from(
                self.endian
                    .u64(self.data.get(off..).ok_or(DecodeError::Layout)?)
                    .ok_or(DecodeError::Layout)?,
            )
            .map_err(|_| DecodeError::Layout)?;
            let entries_start = off.checked_add(8).ok_or(DecodeError::Layout)?;
            let entry_bytes = count.checked_mul(20).ok_or(DecodeError::Layout)?;
            let next_pos = entries_start
                .checked_add(entry_bytes)
                .ok_or(DecodeError::Layout)?;
            if next_pos.checked_add(8).ok_or(DecodeError::Layout)? > self.data.len() {
                return Err(DecodeError::Layout);
            }
            let mut entries = Vec::with_capacity(count);
            for i in 0..count {
                let e = &self.data[entries_start + i * 20..entries_start + (i + 1) * 20];
                let tag = self.endian.u16(&e[0..2]).ok_or(DecodeError::Layout)?;
                let field_type = self.endian.u16(&e[2..4]).ok_or(DecodeError::Layout)?;
                let cnt = self.endian.u64(&e[4..12]).ok_or(DecodeError::Layout)?;
                entries.push(TagEntry {
                    tag,
                    field_type,
                    count: cnt,
                    inline_or_offset: e[12..20].to_vec(),
                });
            }
            let next = self
                .endian
                .u64(&self.data[next_pos..])
                .ok_or(DecodeError::Layout)?;
            Ok((entries, next))
        } else {
            let count = usize::from(
                self.endian
                    .u16(self.data.get(off..).ok_or(DecodeError::Layout)?)
                    .ok_or(DecodeError::Layout)?,
            );
            let entries_start = off.checked_add(2).ok_or(DecodeError::Layout)?;
            let entry_bytes = count.checked_mul(12).ok_or(DecodeError::Layout)?;
            let next_pos = entries_start
                .checked_add(entry_bytes)
                .ok_or(DecodeError::Layout)?;
            if next_pos.checked_add(4).ok_or(DecodeError::Layout)? > self.data.len() {
                return Err(DecodeError::Layout);
            }
            let mut entries = Vec::with_capacity(count);
            for i in 0..count {
                let e = &self.data[entries_start + i * 12..entries_start + (i + 1) * 12];
                let tag = self.endian.u16(&e[0..2]).ok_or(DecodeError::Layout)?;
                let field_type = self.endian.u16(&e[2..4]).ok_or(DecodeError::Layout)?;
                let cnt = u64::from(self.endian.u32(&e[4..8]).ok_or(DecodeError::Layout)?);
                entries.push(TagEntry {
                    tag,
                    field_type,
                    count: cnt,
                    inline_or_offset: e[8..12].to_vec(),
                });
            }
            let next = u64::from(
                self.endian
                    .u32(&self.data[next_pos..])
                    .ok_or(DecodeError::Layout)?,
            );
            Ok((entries, next))
        }
    }

    fn tag_raw_slice<'b>(&'b self, entry: &'b TagEntry) -> Result<&'b [u8], DecodeError> {
        let elem_size: usize = match entry.field_type {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 | 16 | 17 | 18 => 8,
            13 => 4,
            _ => return Err(DecodeError::Layout),
        };
        let count = usize::try_from(entry.count).map_err(|_| DecodeError::Layout)?;
        let total = count.checked_mul(elem_size).ok_or(DecodeError::Layout)?;
        let inline_cap = if self.bigtiff { 8 } else { 4 };
        if total <= inline_cap {
            Ok(&entry.inline_or_offset[..total])
        } else {
            let offset = if self.bigtiff {
                self.endian
                    .u64(&entry.inline_or_offset)
                    .ok_or(DecodeError::Layout)?
            } else {
                u64::from(
                    self.endian
                        .u32(&entry.inline_or_offset)
                        .ok_or(DecodeError::Layout)?,
                )
            };
            let start = usize::try_from(offset).map_err(|_| DecodeError::Layout)?;
            let end = start.checked_add(total).ok_or(DecodeError::Layout)?;
            self.data.get(start..end).ok_or(DecodeError::Layout)
        }
    }

    fn read_u64_vec(
        &self,
        entries: &[TagEntry],
        tag: u16,
    ) -> Result<Option<Vec<u64>>, DecodeError> {
        let Some(entry) = entries.iter().find(|e| e.tag == tag) else {
            return Ok(None);
        };
        // Avoid allocating millions of tag elements on malformed files.
        let count = usize::try_from(entry.count).map_err(|_| DecodeError::Layout)?;
        if count > 1_000_000 {
            return Err(DecodeError::Layout);
        }
        let inline_cap = if self.bigtiff { 8 } else { 4 };
        let elem_size: usize = match entry.field_type {
            1 => 1,
            3 => 2,
            4 | 13 => 4,
            16 | 18 => 8,
            _ => return Err(DecodeError::Layout),
        };
        let total = count.checked_mul(elem_size).ok_or(DecodeError::Layout)?;
        let bytes: &[u8] = if total <= inline_cap {
            &entry.inline_or_offset[..total]
        } else {
            self.tag_raw_slice(entry)?
        };
        let mut out = Vec::with_capacity(count);
        for chunk in bytes.chunks_exact(elem_size) {
            let v = match elem_size {
                1 => u64::from(chunk[0]),
                2 => u64::from(self.endian.u16(chunk).ok_or(DecodeError::Layout)?),
                4 => u64::from(self.endian.u32(chunk).ok_or(DecodeError::Layout)?),
                8 => self.endian.u64(chunk).ok_or(DecodeError::Layout)?,
                _ => return Err(DecodeError::Layout),
            };
            out.push(v);
        }
        Ok(Some(out))
    }

    fn read_u16_vec(
        &self,
        entries: &[TagEntry],
        tag: u16,
    ) -> Result<Option<Vec<u16>>, DecodeError> {
        Ok(self.read_u64_vec(entries, tag)?.map(|vals| {
            vals.into_iter()
                .filter_map(|v| u16::try_from(v).ok())
                .collect()
        }))
    }

    fn read_u32_one(&self, entries: &[TagEntry], tag: u16) -> Result<Option<u32>, DecodeError> {
        Ok(self
            .read_u64_vec(entries, tag)?
            .and_then(|v| v.first().copied())
            .and_then(|v| u32::try_from(v).ok()))
    }

    fn read_u16_one(&self, entries: &[TagEntry], tag: u16) -> Result<Option<u16>, DecodeError> {
        Ok(self
            .read_u64_vec(entries, tag)?
            .and_then(|v| v.first().copied())
            .and_then(|v| u16::try_from(v).ok()))
    }

    fn read_f64_rationals(&self, entries: &[TagEntry], tag: u16) -> Option<Vec<f64>> {
        let entry = entries.iter().find(|e| e.tag == tag)?;
        if !matches!(entry.field_type, 5 | 10) {
            return None;
        }
        let raw = self.tag_raw_slice(entry).ok()?;
        let mut out = Vec::new();
        for chunk in raw.as_chunks::<8>().0 {
            if entry.field_type == 5 {
                let n = self.endian.u32(&chunk[0..4])?;
                let d = self.endian.u32(&chunk[4..8])?;
                if d == 0 {
                    out.push(0.0);
                } else {
                    out.push(f64::from(n) / f64::from(d));
                }
            } else {
                let n = self.endian.i32(&chunk[0..4])?;
                let d = self.endian.i32(&chunk[4..8])?;
                if d == 0 {
                    out.push(0.0);
                } else {
                    out.push(f64::from(n) / f64::from(d));
                }
            }
        }
        Some(out)
    }

    fn read_bytes(&self, entries: &[TagEntry], tag: u16) -> Option<Vec<u8>> {
        let entry = entries.iter().find(|e| e.tag == tag)?;
        self.tag_raw_slice(entry).ok().map(<[u8]>::to_vec)
    }
}

/// Decode all TIFF pages starting at 1-based `start_page` directly from raw TIFF bytes.
pub(crate) fn decode_tiff_pages_from(
    bytes: &[u8],
    start_page: usize,
) -> Result<Vec<Page>, PageError> {
    let (tiff, first_ifd) =
        TiffBytes::parse(bytes).map_err(|source| PageError { page: 1, source })?;
    let mut visited = HashSet::new();
    let mut next_ifd = first_ifd;
    let mut page_num = 0usize;
    let mut pages_out = Vec::new();

    while next_ifd != 0 {
        if !visited.insert(next_ifd) {
            return Err(PageError {
                page: page_num + 1,
                source: DecodeError::Layout,
            });
        }
        page_num += 1;
        let (entries, following) = tiff.read_ifd(next_ifd).map_err(|source| PageError {
            page: page_num,
            source,
        })?;
        next_ifd = following;

        if page_num < start_page {
            continue;
        }
        let page = decode_ifd_page(&tiff, &entries, page_num).map_err(|source| PageError {
            page: page_num,
            source,
        })?;
        pages_out.push(page);
    }

    if pages_out.is_empty() {
        return Err(PageError {
            page: start_page.max(1),
            source: DecodeError::Layout,
        });
    }
    Ok(pages_out)
}

fn decode_ifd_page(
    tiff: &TiffBytes<'_>,
    entries: &[TagEntry],
    page_number: usize,
) -> Result<Page, DecodeError> {
    let width = tiff
        .read_u32_one(entries, TAG_IMAGE_WIDTH)?
        .ok_or(DecodeError::Layout)?;
    let height = tiff
        .read_u32_one(entries, TAG_IMAGE_LENGTH)?
        .ok_or(DecodeError::Layout)?;
    if width == 0 || height == 0 {
        return Err(DecodeError::Layout);
    }
    if u64::from(width) * u64::from(height) > max_output_pixels() {
        return Err(DecodeError::TooLarge(width, height));
    }

    let orientation_tag = tiff.read_u16_one(entries, TAG_ORIENTATION)?.unwrap_or(1);
    let orientation = u8::try_from(orientation_tag)
        .ok()
        .and_then(Orientation::from_exif)
        .ok_or(DecodeError::Orientation(orientation_tag))?;
    let mut dpi = read_dpi_raw(tiff, entries);
    if orientation_tag >= 5 {
        dpi = dpi.map(|(x, y)| (y, x));
    }

    let samples_per_pixel = usize::from(
        tiff.read_u16_one(entries, TAG_SAMPLES_PER_PIXEL)?
            .unwrap_or(1)
            .max(1),
    );
    let mut bits_per_sample = tiff
        .read_u16_vec(entries, TAG_BITS_PER_SAMPLE)?
        .unwrap_or_else(|| vec![1]);
    if bits_per_sample.len() == 1 && samples_per_pixel > 1 {
        bits_per_sample = vec![bits_per_sample[0]; samples_per_pixel];
    }
    if bits_per_sample.len() != samples_per_pixel || bits_per_sample.contains(&0) {
        return Err(DecodeError::Layout);
    }

    let photometric = tiff
        .read_u16_one(entries, TAG_PHOTOMETRIC)?
        .ok_or(DecodeError::Layout)?;
    let compression = tiff.read_u16_one(entries, TAG_COMPRESSION)?.unwrap_or(1);
    let fill_order = tiff.read_u16_one(entries, TAG_FILL_ORDER)?.unwrap_or(1);
    if !matches!(fill_order, 1 | 2) {
        return Err(DecodeError::Layout);
    }
    let planar_config = tiff.read_u16_one(entries, TAG_PLANAR_CONFIG)?.unwrap_or(1);
    let predictor = tiff.read_u16_one(entries, TAG_PREDICTOR)?.unwrap_or(1);
    let extra_samples = tiff
        .read_u16_vec(entries, TAG_EXTRA_SAMPLES)?
        .unwrap_or_default();
    let sample_formats = tiff
        .read_u16_vec(entries, TAG_SAMPLE_FORMAT)?
        .unwrap_or_else(|| vec![1; samples_per_pixel]);
    let jpeg_tables = tiff.read_bytes(entries, TAG_JPEG_TABLES);

    let ycbcr_subsampling = match tiff.read_u16_vec(entries, TAG_YCBCR_SUBSAMPLING)? {
        Some(v) if v.len() >= 2 => (v[0].max(1), v[1].max(1)),
        _ => (2, 2),
    };
    let ycbcr_coeffs = match tiff.read_f64_rationals(entries, TAG_YCBCR_COEFFICIENTS) {
        Some(v) if v.len() >= 3 && v[0] > 0.0 && v[1] > 0.0 && v[2] > 0.0 => [v[0], v[1], v[2]],
        _ => [0.299, 0.587, 0.114],
    };

    let chunk_spec = read_chunk_spec(
        tiff,
        entries,
        width,
        height,
        samples_per_pixel,
        planar_config,
    )?;

    // JPEG-compressed YCbCr can let zune-jpeg handle subsampling and YCbCr->RGB directly.
    let jpeg_direct_rgb =
        compression == 7 && matches!(photometric, 2 | 6) && samples_per_pixel == 3;
    let decode_plan = ChunkDecodeParams {
        endian: tiff.endian,
        compression,
        fill_order,
        predictor,
        samples_per_pixel,
        planar_config,
        bits_per_sample: &bits_per_sample,
        jpeg_tables: jpeg_tables.as_deref(),
        jpeg_direct_rgb,
    };

    let canvas = assemble_chunks(
        tiff.data,
        &chunk_spec,
        &decode_plan,
        width,
        height,
        photometric,
        ycbcr_subsampling,
    )?;

    let effective_photometric = if jpeg_direct_rgb { 2 } else { photometric };
    let rgb = render_to_rgb8(RenderSpec {
        tiff,
        entries,
        canvas: &canvas,
        width: width as usize,
        height: height as usize,
        photometric: effective_photometric,
        samples_per_pixel,
        bits_per_sample: &bits_per_sample,
        sample_formats: &sample_formats,
        extra_samples: &extra_samples,
        fill_order: if matches!(compression, 2..=4) || jpeg_direct_rgb {
            1
        } else {
            fill_order
        },
        planar_config,
        ycbcr_subsampling,
        ycbcr_coeffs,
    })?;

    let mut dyn_img = DynamicImage::ImageRgb8(rgb);
    dyn_img.apply_orientation(orientation);
    Ok(Page {
        number: page_number,
        image: dyn_img.into_rgb8(),
        dpi,
        source_orientation: orientation,
    })
}

enum ChunkKind {
    Strip { rows_per_strip: usize },
    Tile { tile_w: usize, tile_h: usize },
}

struct ChunkSpec {
    kind: ChunkKind,
    offsets: Vec<u64>,
    counts: Vec<u64>,
    chunks_per_plane: usize,
    tiles_across: usize,
}

fn read_chunk_spec(
    tiff: &TiffBytes<'_>,
    entries: &[TagEntry],
    width: u32,
    height: u32,
    samples_per_pixel: usize,
    planar_config: u16,
) -> Result<ChunkSpec, DecodeError> {
    let planes = if planar_config == 2 {
        samples_per_pixel
    } else if planar_config == 1 {
        1
    } else {
        return Err(DecodeError::Layout);
    };

    if let (Some(offsets), Some(counts)) = (
        tiff.read_u64_vec(entries, TAG_STRIP_OFFSETS)?,
        tiff.read_u64_vec(entries, TAG_STRIP_BYTE_COUNTS)?,
    ) {
        let rps = usize::try_from(
            tiff.read_u32_one(entries, TAG_ROWS_PER_STRIP)?
                .unwrap_or(height)
                .max(1),
        )
        .map_err(|_| DecodeError::Layout)?;
        let strips_per_plane = (height as usize).div_ceil(rps);
        if offsets.len() != counts.len() || offsets.len() < strips_per_plane * planes {
            return Err(DecodeError::Layout);
        }
        return Ok(ChunkSpec {
            kind: ChunkKind::Strip {
                rows_per_strip: rps,
            },
            offsets,
            counts,
            chunks_per_plane: strips_per_plane,
            tiles_across: 1,
        });
    }

    if let (Some(offsets), Some(counts), Some(tw), Some(th)) = (
        tiff.read_u64_vec(entries, TAG_TILE_OFFSETS)?,
        tiff.read_u64_vec(entries, TAG_TILE_BYTE_COUNTS)?,
        tiff.read_u32_one(entries, TAG_TILE_WIDTH)?,
        tiff.read_u32_one(entries, TAG_TILE_LENGTH)?,
    ) {
        if tw == 0 || th == 0 {
            return Err(DecodeError::Layout);
        }
        let tile_w = tw as usize;
        let tile_h = th as usize;
        let tiles_across = (width as usize).div_ceil(tile_w);
        let tiles_down = (height as usize).div_ceil(tile_h);
        let per_plane = tiles_across * tiles_down;
        if offsets.len() != counts.len() || offsets.len() < per_plane * planes {
            return Err(DecodeError::Layout);
        }
        return Ok(ChunkSpec {
            kind: ChunkKind::Tile { tile_w, tile_h },
            offsets,
            counts,
            chunks_per_plane: per_plane,
            tiles_across,
        });
    }

    Err(DecodeError::Layout)
}

struct ChunkDecodeParams<'a> {
    endian: Endian,
    compression: u16,
    fill_order: u16,
    predictor: u16,
    samples_per_pixel: usize,
    planar_config: u16,
    bits_per_sample: &'a [u16],
    jpeg_tables: Option<&'a [u8]>,
    jpeg_direct_rgb: bool,
}

enum AssembledCanvas {
    /// Standard per-pixel byte/bit-packed image bytes (`plane 0`, `plane 1`, ...).
    Planes(Vec<Vec<u8>>),
    /// Direct subsampled YCbCr chunky macroblock bytes concatenated cleanly by row-strip/tile.
    RawChunkyYCbCr {
        chunks: Vec<(usize, usize, usize, usize, Vec<u8>)>,
    },
}

fn assemble_chunks(
    file: &[u8],
    spec: &ChunkSpec,
    params: &ChunkDecodeParams<'_>,
    width: u32,
    height: u32,
    photometric: u16,
    ycbcr_sub: (u16, u16),
) -> Result<AssembledCanvas, DecodeError> {
    let w = width as usize;
    let h = height as usize;
    let planes = if params.planar_config == 2 {
        params.samples_per_pixel
    } else {
        1
    };

    // Subsampled chunky YCbCr packs multiple pixels into each (h_sub x v_sub) MCU block,
    // so keep each strip/tile's decompressed bytes tagged with its exact pixel rectangle.
    if photometric == 6
        && !params.jpeg_direct_rgb
        && params.planar_config == 1
        && ycbcr_sub != (1, 1)
    {
        let mut chunks = Vec::with_capacity(spec.chunks_per_plane);
        for chunk_idx in 0..spec.chunks_per_plane {
            let (ox, oy, cw, ch) = chunk_rect(&spec.kind, chunk_idx, spec.tiles_across, w, h);
            let raw = slice_chunk(file, spec.offsets[chunk_idx], spec.counts[chunk_idx])?;
            let decoded = decompress_chunk(raw, cw as u32, ch as u32, params, 0)?;
            chunks.push((ox, oy, cw, ch, decoded));
        }
        return Ok(AssembledCanvas::RawChunkyYCbCr { chunks });
    }

    let mut out_planes = Vec::with_capacity(planes);
    for plane_idx in 0..planes {
        let bits_for_plane: Vec<u16> = if params.jpeg_direct_rgb {
            vec![8, 8, 8]
        } else if params.planar_config == 2 {
            vec![params.bits_per_sample[plane_idx]]
        } else {
            params.bits_per_sample.to_vec()
        };

        let (pw, ph) = if photometric == 6
            && params.planar_config == 2
            && !params.jpeg_direct_rgb
            && plane_idx > 0
        {
            (
                w.div_ceil(usize::from(ycbcr_sub.0)),
                h.div_ceil(usize::from(ycbcr_sub.1)),
            )
        } else {
            (w, h)
        };

        let pixel_bits: usize = bits_for_plane.iter().map(|&b| usize::from(b)).sum();
        let dst_row_bytes = pw
            .checked_mul(pixel_bits)
            .ok_or(DecodeError::TooLarge(width, height))?
            .div_ceil(8);
        let plane_len = dst_row_bytes
            .checked_mul(ph)
            .ok_or(DecodeError::TooLarge(width, height))?;
        if plane_len > MAX_CHUNK_DECOMPRESSED_BYTES {
            return Err(DecodeError::TooLarge(width, height));
        }
        let mut plane_buf = vec![0u8; plane_len];

        for local_idx in 0..spec.chunks_per_plane {
            let global_idx = plane_idx * spec.chunks_per_plane + local_idx;
            let (ox, oy, cw, ch) = chunk_rect(&spec.kind, local_idx, spec.tiles_across, pw, ph);
            if cw == 0 || ch == 0 {
                continue;
            }
            let (chunk_w, chunk_h) = match spec.kind {
                ChunkKind::Strip { .. } => (cw, ch),
                ChunkKind::Tile { tile_w, tile_h } => (tile_w, tile_h),
            };
            let raw = slice_chunk(file, spec.offsets[global_idx], spec.counts[global_idx])?;
            let mut decoded =
                decompress_chunk(raw, chunk_w as u32, chunk_h as u32, params, plane_idx)?;

            if !params.jpeg_direct_rgb {
                normalize_chunk_endian_and_predictor(
                    &mut decoded,
                    params,
                    &bits_for_plane,
                    chunk_w,
                    chunk_h,
                )?;
            }

            let src_row_bytes = (chunk_w * pixel_bits).div_ceil(8);
            let copy_row_bytes = (cw * pixel_bits).div_ceil(8);
            if pixel_bits.is_multiple_of(8) {
                let bytes_per_pixel = pixel_bits / 8;
                for r in 0..ch {
                    let src_off = r * src_row_bytes;
                    let dst_off = (oy + r) * dst_row_bytes + ox * bytes_per_pixel;
                    let Some(src_slice) = decoded.get(src_off..src_off + copy_row_bytes) else {
                        return Err(DecodeError::Layout);
                    };
                    let Some(dst_slice) = plane_buf.get_mut(dst_off..dst_off + copy_row_bytes)
                    else {
                        return Err(DecodeError::Layout);
                    };
                    dst_slice.copy_from_slice(src_slice);
                }
            } else {
                // Non-byte-aligned strips (or sub-byte tiles): handle full-width strips cleanly,
                // or bit-blit rows for sub-byte tiles.
                let bit_shift = (ox * pixel_bits) % 8;
                if bit_shift == 0 {
                    for r in 0..ch {
                        let src_off = r * src_row_bytes;
                        let dst_off = (oy + r) * dst_row_bytes + (ox * pixel_bits) / 8;
                        let avail = copy_row_bytes.min(decoded.len().saturating_sub(src_off));
                        let Some(dst_slice) = plane_buf.get_mut(dst_off..dst_off + avail) else {
                            return Err(DecodeError::Layout);
                        };
                        dst_slice.copy_from_slice(&decoded[src_off..src_off + avail]);
                    }
                } else {
                    return Err(DecodeError::Layout);
                }
            }
        }
        out_planes.push(plane_buf);
    }

    Ok(AssembledCanvas::Planes(out_planes))
}

fn chunk_rect(
    kind: &ChunkKind,
    local_idx: usize,
    tiles_across: usize,
    img_w: usize,
    img_h: usize,
) -> (usize, usize, usize, usize) {
    match *kind {
        ChunkKind::Strip { rows_per_strip } => {
            let oy = local_idx * rows_per_strip;
            let ch = img_h.saturating_sub(oy).min(rows_per_strip);
            (0, oy, img_w, ch)
        }
        ChunkKind::Tile { tile_w, tile_h } => {
            let tx = local_idx % tiles_across.max(1);
            let ty = local_idx / tiles_across.max(1);
            let ox = tx * tile_w;
            let oy = ty * tile_h;
            let cw = img_w.saturating_sub(ox).min(tile_w);
            let ch = img_h.saturating_sub(oy).min(tile_h);
            (ox, oy, cw, ch)
        }
    }
}

fn slice_chunk(file: &[u8], offset: u64, count: u64) -> Result<&[u8], DecodeError> {
    let start = usize::try_from(offset).map_err(|_| DecodeError::Layout)?;
    let len = usize::try_from(count).map_err(|_| DecodeError::Layout)?;
    let end = start.checked_add(len).ok_or(DecodeError::Layout)?;
    file.get(start..end).ok_or(DecodeError::Layout)
}

fn decompress_chunk(
    raw: &[u8],
    width: u32,
    height: u32,
    params: &ChunkDecodeParams<'_>,
    _plane_idx: usize,
) -> Result<Vec<u8>, DecodeError> {
    match params.compression {
        1 => Ok(raw.to_vec()),
        5 => {
            let mut lzw = LzwDecoder::with_tiff_size_switch(BitOrder::Msb, 8);
            match lzw.decode(raw) {
                Ok(v) => Ok(v),
                Err(_) => LzwDecoder::new(BitOrder::Msb, 8)
                    .decode(raw)
                    .map_err(|_| DecodeError::Layout),
            }
        }
        8 | 32946 => {
            let mut decoder = ZlibDecoder::new(raw);
            let mut out = Vec::new();
            decoder
                .by_ref()
                .take(MAX_CHUNK_DECOMPRESSED_BYTES as u64 + 1)
                .read_to_end(&mut out)
                .map_err(TiffError::IoError)?;
            if out.len() > MAX_CHUNK_DECOMPRESSED_BYTES {
                return Err(DecodeError::TooLarge(width, height));
            }
            Ok(out)
        }
        32773 => decode_packbits(raw),
        7 => decode_jpeg_chunk(raw, params.jpeg_tables, params.jpeg_direct_rgb),
        2 => decode_ccitt_1d(raw, width, height, params.fill_order),
        3 => decode_ccitt_g3(raw, width, height, params.fill_order),
        4 => decode_ccitt_g4(raw, width, height, params.fill_order),
        _ => Err(DecodeError::Layout),
    }
}

fn decode_packbits(raw: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let header = raw[i] as i8;
        i += 1;
        if header == -128 {
            continue;
        } else if header >= 0 {
            let len = usize::from(header as u8) + 1;
            let end = i.checked_add(len).ok_or(DecodeError::Layout)?;
            out.extend_from_slice(raw.get(i..end).ok_or(DecodeError::Layout)?);
            i = end;
        } else {
            let count = usize::from((-header) as u8) + 1;
            let val = *raw.get(i).ok_or(DecodeError::Layout)?;
            i += 1;
            if out.len() + count > MAX_CHUNK_DECOMPRESSED_BYTES {
                return Err(DecodeError::Layout);
            }
            out.resize(out.len() + count, val);
        }
    }
    Ok(out)
}

fn decode_jpeg_chunk(
    raw: &[u8],
    jpeg_tables: Option<&[u8]>,
    to_rgb: bool,
) -> Result<Vec<u8>, DecodeError> {
    let mut assembled = Vec::new();
    let payload: &[u8] = if let Some(tables) = jpeg_tables {
        if tables.len() < 2 || raw.len() < 2 {
            return Err(DecodeError::Layout);
        }
        assembled.extend_from_slice(&tables[..tables.len() - 2]);
        assembled.extend_from_slice(&raw[2..]);
        &assembled
    } else {
        raw
    };

    let mut decoder = JpegDecoder::new(zune_core::bytestream::ZCursor::new(payload));
    decoder.decode_headers().map_err(|_| DecodeError::Layout)?;
    let mut opts = zune_core::options::DecoderOptions::default();
    if to_rgb {
        opts = opts.jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    } else if let Some(cs) = decoder.input_colorspace() {
        opts = opts.jpeg_set_out_colorspace(cs);
    }
    decoder.set_options(opts);
    decoder.decode().map_err(|_| DecodeError::Layout)
}

fn ccitt_byte_iter(raw: &[u8], fill_order: u16) -> impl Iterator<Item = u8> + '_ {
    raw.iter()
        .map(move |&b| if fill_order == 2 { b.reverse_bits() } else { b })
}

fn pack_fax_transitions(transitions: &[u16], width: usize, out: &mut Vec<u8>) {
    let stride = width.div_ceil(8);
    let start = out.len();
    out.resize(start + stride, 0u8);
    let row = &mut out[start..start + stride];
    for (x, color) in fax_decoder::pels(transitions, u16::try_from(width).unwrap_or(u16::MAX))
        .take(width)
        .enumerate()
    {
        if matches!(color, FaxColor::Black) {
            row[x / 8] |= 1 << (7 - (x % 8));
        }
    }
}

fn decode_ccitt_g3(
    raw: &[u8],
    width: u32,
    height: u32,
    fill_order: u16,
) -> Result<Vec<u8>, DecodeError> {
    let w = usize::try_from(width).map_err(|_| DecodeError::TooLarge(width, height))?;
    let h = usize::try_from(height).map_err(|_| DecodeError::TooLarge(width, height))?;
    let mut out = Vec::with_capacity(w.div_ceil(8) * h);
    let mut rows = 0usize;
    fax_decoder::decode_g3(ccitt_byte_iter(raw, fill_order), |transitions| {
        if rows < h {
            pack_fax_transitions(transitions, w, &mut out);
            rows += 1;
        }
    });
    if rows == 0 {
        return Err(DecodeError::Layout);
    }
    out.resize(w.div_ceil(8) * h, 0u8);
    Ok(out)
}

fn decode_ccitt_g4(
    raw: &[u8],
    width: u32,
    height: u32,
    fill_order: u16,
) -> Result<Vec<u8>, DecodeError> {
    let w16 = u16::try_from(width).map_err(|_| DecodeError::TooLarge(width, height))?;
    let h16 = u16::try_from(height).map_err(|_| DecodeError::TooLarge(width, height))?;
    let w = usize::from(w16);
    let h = usize::from(h16);
    let mut out = Vec::with_capacity(w.div_ceil(8) * h);
    let mut rows = 0usize;
    fax_decoder::decode_g4(
        ccitt_byte_iter(raw, fill_order),
        w16,
        Some(h16),
        |transitions| {
            if rows < h {
                pack_fax_transitions(transitions, w, &mut out);
                rows += 1;
            }
        },
    );
    if rows == 0 {
        return Err(DecodeError::Layout);
    }
    out.resize(w.div_ceil(8) * h, 0u8);
    Ok(out)
}

fn decode_ccitt_1d(
    raw: &[u8],
    width: u32,
    height: u32,
    fill_order: u16,
) -> Result<Vec<u8>, DecodeError> {
    let w = usize::try_from(width).map_err(|_| DecodeError::TooLarge(width, height))?;
    let h = usize::try_from(height).map_err(|_| DecodeError::TooLarge(width, height))?;
    let ordered: Vec<u8> = ccitt_byte_iter(raw, fill_order).collect();
    let mut reader = ByteReader::new(ordered.into_iter().map(Ok::<u8, Infallible>))
        .map_err(|_| DecodeError::Layout)?;

    let stride = w.div_ceil(8);
    let mut out = Vec::with_capacity(stride * h);
    let mut transitions = Vec::new();
    for _row in 0..h {
        transitions.clear();
        let mut x = 0usize;
        let mut white = true;
        while x < w {
            let run = if white {
                maps::white::decode(&mut reader)
            } else {
                maps::black::decode(&mut reader)
            }
            .ok_or(DecodeError::Layout)?;
            x = (x + usize::from(run)).min(w);
            if run < 64 {
                transitions.push(u16::try_from(x).unwrap_or(u16::MAX));
                white = !white;
            }
        }
        pack_fax_transitions(&transitions, w, &mut out);
        let pad = reader.bits_to_byte_boundary();
        if pad > 0 {
            let _ = reader.consume(pad);
        }
    }
    Ok(out)
}

fn normalize_chunk_endian_and_predictor(
    buf: &mut [u8],
    params: &ChunkDecodeParams<'_>,
    bits_for_plane: &[u16],
    chunk_w: usize,
    chunk_h: usize,
) -> Result<(), DecodeError> {
    let uniform_bits = bits_for_plane
        .first()
        .copied()
        .filter(|&b| bits_for_plane.iter().all(|&x| x == b));
    let Some(bits) = uniform_bits else {
        return Ok(());
    };
    let spp = bits_for_plane.len();
    if bits == 8 && params.predictor == 2 {
        let row_bytes = chunk_w * spp;
        for row in buf.chunks_mut(row_bytes).take(chunk_h) {
            for i in spp..row.len() {
                row[i] = row[i].wrapping_add(row[i - spp]);
            }
        }
    } else if bits == 16 {
        if params.endian == Endian::Big {
            for pair in buf.as_chunks_mut::<2>().0 {
                let v = u16::from_be_bytes(*pair);
                *pair = v.to_le_bytes();
            }
        }
        if params.predictor == 2 {
            let row_bytes = chunk_w * spp * 2;
            let stride = spp * 2;
            for row in buf.chunks_mut(row_bytes).take(chunk_h) {
                for i in (stride..row.len()).step_by(2) {
                    let prev = u16::from_le_bytes([row[i - stride], row[i - stride + 1]]);
                    let cur = u16::from_le_bytes([row[i], row[i + 1]]);
                    let sum = cur.wrapping_add(prev);
                    row[i..i + 2].copy_from_slice(&sum.to_le_bytes());
                }
            }
        }
    } else if bits == 32 && params.endian == Endian::Big {
        for quad in buf.as_chunks_mut::<4>().0 {
            let v = u32::from_be_bytes(*quad);
            *quad = v.to_le_bytes();
        }
    } else if bits == 64 && params.endian == Endian::Big {
        for oct in buf.as_chunks_mut::<8>().0 {
            let v = u64::from_be_bytes(*oct);
            *oct = v.to_le_bytes();
        }
    }
    Ok(())
}

struct RenderSpec<'a> {
    tiff: &'a TiffBytes<'a>,
    entries: &'a [TagEntry],
    canvas: &'a AssembledCanvas,
    width: usize,
    height: usize,
    photometric: u16,
    samples_per_pixel: usize,
    bits_per_sample: &'a [u16],
    sample_formats: &'a [u16],
    extra_samples: &'a [u16],
    fill_order: u16,
    planar_config: u16,
    ycbcr_subsampling: (u16, u16),
    ycbcr_coeffs: [f64; 3],
}

fn render_to_rgb8(spec: RenderSpec<'_>) -> Result<RgbImage, DecodeError> {
    let w_u32 = u32::try_from(spec.width).map_err(|_| DecodeError::Layout)?;
    let h_u32 = u32::try_from(spec.height).map_err(|_| DecodeError::Layout)?;
    let px_count = spec.width * spec.height;
    let premul = spec.extra_samples.first() == Some(&1);

    if spec.photometric == 6 && spec.ycbcr_subsampling != (1, 1) {
        return render_subsampled_ycbcr(&spec, w_u32, h_u32);
    }

    let planes = match spec.canvas {
        AssembledCanvas::Planes(p) => p,
        AssembledCanvas::RawChunkyYCbCr { .. } => return Err(DecodeError::Layout),
    };

    // Unpack every sample as f64 in addition to normalized u8 so signed/16-bit Lab and Decode tags remain exact.
    let unpacked_pixels = unpack_all_pixels(
        planes,
        spec.width,
        spec.height,
        spec.samples_per_pixel,
        spec.bits_per_sample,
        spec.sample_formats,
        spec.fill_order,
        spec.planar_config,
        spec.tiff.endian,
    )?;

    let mut out = Vec::with_capacity(px_count * 3);
    match spec.photometric {
        // WhiteIsZero (0) or BlackIsZero (1) or TransparencyMask (4)
        0 | 1 | 4 => {
            let invert = spec.photometric == 0;
            let has_alpha =
                matches!(spec.extra_samples.first(), Some(1 | 2)) || (spec.samples_per_pixel == 2);
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let mut l = s[0].to_u8();
                if invert {
                    l = 255 - l;
                }
                let gray = if has_alpha && spec.samples_per_pixel >= 2 {
                    composite_channel_on_white(l, s[1].to_u8(), premul)
                } else {
                    l
                };
                out.extend_from_slice(&[gray, gray, gray]);
            }
        }
        // RGB (2)
        2 => {
            if spec.samples_per_pixel < 3 {
                return Err(DecodeError::Layout);
            }
            let has_alpha = matches!(spec.extra_samples.first(), Some(1 | 2))
                || (spec.samples_per_pixel >= 4 && spec.extra_samples.is_empty());
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let (r, g, b) = (s[0].to_u8(), s[1].to_u8(), s[2].to_u8());
                if has_alpha && spec.samples_per_pixel >= 4 {
                    let a = s[3].to_u8();
                    out.extend_from_slice(&[
                        composite_channel_on_white(r, a, premul),
                        composite_channel_on_white(g, a, premul),
                        composite_channel_on_white(b, a, premul),
                    ]);
                } else {
                    out.extend_from_slice(&[r, g, b]);
                }
            }
        }
        // RGBPalette (3)
        3 => {
            let cmap = spec
                .tiff
                .read_u16_vec(spec.entries, TAG_COLOR_MAP)?
                .ok_or(DecodeError::Layout)?;
            let bits = usize::from(spec.bits_per_sample[0]);
            if bits > 16 {
                return Err(DecodeError::Layout);
            }
            let table_entries = 1usize << bits;
            if cmap.len() != table_entries * 3 {
                return Err(DecodeError::Layout);
            }
            let has_alpha =
                matches!(spec.extra_samples.first(), Some(1 | 2)) || (spec.samples_per_pixel >= 2);
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let idx = usize::try_from(s[0].raw_uint).unwrap_or(0);
                if idx >= table_entries {
                    return Err(DecodeError::Layout);
                }
                let r = (cmap[idx] >> 8) as u8;
                let g = (cmap[table_entries + idx] >> 8) as u8;
                let b = (cmap[2 * table_entries + idx] >> 8) as u8;
                if has_alpha && spec.samples_per_pixel >= 2 {
                    let a = s[1].to_u8();
                    out.extend_from_slice(&[
                        composite_channel_on_white(r, a, premul),
                        composite_channel_on_white(g, a, premul),
                        composite_channel_on_white(b, a, premul),
                    ]);
                } else {
                    out.extend_from_slice(&[r, g, b]);
                }
            }
        }
        // CMYK (5)
        5 => {
            if spec.samples_per_pixel < 4 {
                return Err(DecodeError::Layout);
            }
            let has_alpha = matches!(spec.extra_samples.first(), Some(1 | 2))
                || (spec.samples_per_pixel >= 5 && spec.extra_samples.is_empty());
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let [c, m, y, k] = [s[0].to_u8(), s[1].to_u8(), s[2].to_u8(), s[3].to_u8()];
                let [r, g, b] = crate::cmyk_pixel_to_rgb(c, m, y, k);
                if has_alpha && spec.samples_per_pixel >= 5 {
                    let a = s[4].to_u8();
                    out.extend_from_slice(&[
                        composite_channel_on_white(r, a, premul),
                        composite_channel_on_white(g, a, premul),
                        composite_channel_on_white(b, a, premul),
                    ]);
                } else {
                    out.extend_from_slice(&[r, g, b]);
                }
            }
        }
        // YCbCr (6) [1,1]
        6 => {
            if spec.samples_per_pixel < 3 {
                return Err(DecodeError::Layout);
            }
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let rgb = ycbcr_sample_to_rgb(
                    f64::from(s[0].to_u8()),
                    f64::from(s[1].to_u8()),
                    f64::from(s[2].to_u8()),
                    spec.ycbcr_coeffs,
                );
                out.extend_from_slice(&rgb);
            }
        }
        // CIELab (8), IccLab (9), ItuLab (10)
        8..=10 => {
            if spec.samples_per_pixel < 3 {
                return Err(DecodeError::Layout);
            }
            let decode_tag = spec.tiff.read_f64_rationals(spec.entries, TAG_DECODE);
            let has_alpha =
                matches!(spec.extra_samples.first(), Some(1 | 2)) && spec.samples_per_pixel >= 4;
            for s in unpacked_pixels.chunks_exact(spec.samples_per_pixel) {
                let (l_star, a_star, b_star) =
                    lab_samples_to_star(&s[..3], spec.photometric, decode_tag.as_deref());
                let [r, g, b] = lab_star_to_srgb(l_star, a_star, b_star);
                if has_alpha {
                    let a = s[3].to_u8();
                    out.extend_from_slice(&[
                        composite_channel_on_white(r, a, premul),
                        composite_channel_on_white(g, a, premul),
                        composite_channel_on_white(b, a, premul),
                    ]);
                } else {
                    out.extend_from_slice(&[r, g, b]);
                }
            }
        }
        _ => return Err(DecodeError::Layout),
    }

    RgbImage::from_raw(w_u32, h_u32, out).ok_or(DecodeError::Layout)
}

fn render_subsampled_ycbcr(
    spec: &RenderSpec<'_>,
    w_u32: u32,
    h_u32: u32,
) -> Result<RgbImage, DecodeError> {
    let sh = usize::from(spec.ycbcr_subsampling.0.max(1));
    let sv = usize::from(spec.ycbcr_subsampling.1.max(1));
    let w = spec.width;
    let h = spec.height;
    let mut img = RgbImage::new(w_u32, h_u32);

    match spec.canvas {
        AssembledCanvas::RawChunkyYCbCr { chunks } => {
            for (ox, oy, cw, ch, bytes) in chunks {
                let mcu_cols = cw.div_ceil(sh);
                let mcu_rows = ch.div_ceil(sv);
                let luma_per_mcu = sh * sv;
                let samples_per_mcu = luma_per_mcu + 2;
                let bits = usize::from(spec.bits_per_sample[0]);
                let vals = unpack_flat_u8(
                    bytes,
                    mcu_cols * mcu_rows * samples_per_mcu,
                    bits,
                    spec.fill_order,
                    spec.tiff.endian,
                )?;
                for my in 0..mcu_rows {
                    for mx in 0..mcu_cols {
                        let base = (my * mcu_cols + mx) * samples_per_mcu;
                        let cb = f64::from(vals[base + luma_per_mcu]);
                        let cr = f64::from(vals[base + luma_per_mcu + 1]);
                        for dy in 0..sv {
                            let py = oy + my * sv + dy;
                            if py >= h {
                                continue;
                            }
                            for dx in 0..sh {
                                let px = ox + mx * sh + dx;
                                if px >= w {
                                    continue;
                                }
                                let y = f64::from(vals[base + dy * sh + dx]);
                                let rgb = ycbcr_sample_to_rgb(y, cb, cr, spec.ycbcr_coeffs);
                                img.put_pixel(px as u32, py as u32, Rgb(rgb));
                            }
                        }
                    }
                }
            }
            Ok(img)
        }
        AssembledCanvas::Planes(planes) => {
            if planes.len() < 3 {
                return Err(DecodeError::Layout);
            }
            let cw = w.div_ceil(sh);
            let ch = h.div_ceil(sv);
            let y_vals = unpack_flat_u8(
                &planes[0],
                w * h,
                usize::from(spec.bits_per_sample[0]),
                spec.fill_order,
                Endian::Little,
            )?;
            let cb_vals = unpack_flat_u8(
                &planes[1],
                cw * ch,
                usize::from(spec.bits_per_sample[1]),
                spec.fill_order,
                Endian::Little,
            )?;
            let cr_vals = unpack_flat_u8(
                &planes[2],
                cw * ch,
                usize::from(spec.bits_per_sample[2]),
                spec.fill_order,
                Endian::Little,
            )?;
            for py in 0..h {
                for px in 0..w {
                    let y = f64::from(y_vals[py * w + px]);
                    let ci = (py / sv) * cw + (px / sh);
                    let cb = f64::from(cb_vals[ci]);
                    let cr = f64::from(cr_vals[ci]);
                    img.put_pixel(
                        px as u32,
                        py as u32,
                        Rgb(ycbcr_sample_to_rgb(y, cb, cr, spec.ycbcr_coeffs)),
                    );
                }
            }
            Ok(img)
        }
    }
}

fn unpack_flat_u8(
    bytes: &[u8],
    count: usize,
    bits: usize,
    fill_order: u16,
    endian: Endian,
) -> Result<Vec<u8>, DecodeError> {
    if bits == 8 {
        return if bytes.len() >= count {
            Ok(bytes[..count].to_vec())
        } else {
            Err(DecodeError::Layout)
        };
    }
    if bits == 16 && bytes.len() >= count * 2 {
        let mut out = Vec::with_capacity(count);
        for c in bytes[..count * 2].as_chunks::<2>().0 {
            let v = endian.u16(c).ok_or(DecodeError::Layout)?;
            out.push((v >> 8) as u8);
        }
        return Ok(out);
    }
    let samples =
        unpack_single_plane_bits(bytes, count, 1, &[bits as u16], &[1], fill_order, endian)?;
    Ok(samples.into_iter().map(|s| s.to_u8()).collect())
}

fn ycbcr_sample_to_rgb(y: f64, cb: f64, cr: f64, coeffs: [f64; 3]) -> [u8; 3] {
    let [luma_r, luma_g, luma_b] = coeffs;
    let d_cb = cb - 128.0;
    let d_cr = cr - 128.0;
    let r = y + d_cr * (2.0 - 2.0 * luma_r);
    let b = y + d_cb * (2.0 - 2.0 * luma_b);
    let g = (y - luma_r * r - luma_b * b) / luma_g;
    [r, g, b].map(|v| v.round().clamp(0.0, 255.0) as u8)
}

#[derive(Clone, Copy)]
struct UnpackedSample {
    bits: u16,
    format: u16,
    raw_uint: u64,
    float_val: f64,
}

impl UnpackedSample {
    fn to_u8(self) -> u8 {
        match self.format {
            3 => crate::float_to_u8(self.float_val),
            2 => {
                if self.bits == 0 || self.bits > 64 {
                    return 0;
                }
                let shift = 64 - self.bits;
                let signed = ((self.raw_uint as i64) << shift) >> shift;
                let shifted = (signed as i128) - (-(1i128 << (self.bits - 1)));
                let max_val = (1i128 << self.bits) - 1;
                ((shifted * 255) / max_val.max(1)).clamp(0, 255) as u8
            }
            _ => match self.bits {
                1..=8 => {
                    let max_val = (1u64 << self.bits) - 1;
                    ((self.raw_uint * 255) / max_val.max(1)) as u8
                }
                9..=64 => (self.raw_uint >> (self.bits - 8)) as u8,
                _ => 0,
            },
        }
    }

    fn signed_val(self) -> i64 {
        if self.bits == 0 || self.bits > 64 {
            return 0;
        }
        let shift = 64 - self.bits;
        ((self.raw_uint as i64) << shift) >> shift
    }
}

fn lab_samples_to_star(
    samples: &[UnpackedSample],
    photometric: u16,
    decode: Option<&[f64]>,
) -> (f64, f64, f64) {
    let l_star = match samples[0].bits {
        16 => f64::from(samples[0].raw_uint as u16) * (100.0 / 65535.0),
        _ => f64::from(samples[0].to_u8()) * (100.0 / 255.0),
    };

    if photometric == 10 {
        let [d0, d1, d2, d3, d4, d5] = if let Some(d) = decode
            && d.len() >= 6
        {
            [d[0], d[1], d[2], d[3], d[4], d[5]]
        } else {
            [
                0.0,
                100.0,
                -21760.0 / 255.0,
                21590.0 / 255.0,
                -19200.0 / 255.0,
                31875.0 / 255.0,
            ]
        };
        let norm = |s: UnpackedSample, min_v: f64, max_v: f64| {
            let denom = if s.bits == 16 { 65535.0 } else { 255.0 };
            let raw = (s.raw_uint as f64) / denom;
            min_v + raw * (max_v - min_v)
        };
        return (
            norm(samples[0], d0, d1),
            norm(samples[1], d2, d3),
            norm(samples[2], d4, d5),
        );
    }

    if photometric == 8 {
        // CIELab: signed a* and b* (8-bit two's complement, or 16-bit Q8.8)
        let (a_star, b_star) = match samples[1].bits {
            16 => (
                samples[1].signed_val() as f64 / 256.0,
                samples[2].signed_val() as f64 / 256.0,
            ),
            _ => (
                samples[1].signed_val() as f64,
                samples[2].signed_val() as f64,
            ),
        };
        return (l_star, a_star, b_star);
    }

    // IccLab (9): unsigned offset (+128 for 8-bit, +32768 / 256.0 for 16-bit)
    let (a_star, b_star) = match samples[1].bits {
        16 => (
            (f64::from(samples[1].raw_uint as u16) - 32768.0) / 256.0,
            (f64::from(samples[2].raw_uint as u16) - 32768.0) / 256.0,
        ),
        _ => (
            f64::from(samples[1].to_u8()) - 128.0,
            f64::from(samples[2].to_u8()) - 128.0,
        ),
    };
    (l_star, a_star, b_star)
}

#[expect(clippy::too_many_arguments)]
fn unpack_all_pixels(
    planes: &[Vec<u8>],
    width: usize,
    height: usize,
    samples_per_pixel: usize,
    bits_per_sample: &[u16],
    sample_formats: &[u16],
    fill_order: u16,
    planar_config: u16,
    endian: Endian,
) -> Result<Vec<UnpackedSample>, DecodeError> {
    if planar_config == 1 {
        let Some(buf) = planes.first() else {
            return Err(DecodeError::Layout);
        };
        unpack_single_plane_bits(
            buf,
            width,
            height,
            bits_per_sample,
            sample_formats,
            fill_order,
            endian,
        )
    } else {
        if planes.len() < samples_per_pixel {
            return Err(DecodeError::Layout);
        }
        let px_count = width * height;
        let mut per_plane = Vec::with_capacity(samples_per_pixel);
        for p in 0..samples_per_pixel {
            let fmt = sample_formats.get(p).copied().unwrap_or(1);
            per_plane.push(unpack_single_plane_bits(
                &planes[p],
                width,
                height,
                &[bits_per_sample[p]],
                &[fmt],
                fill_order,
                endian,
            )?);
        }
        let mut out = Vec::with_capacity(px_count * samples_per_pixel);
        for i in 0..px_count {
            for plane_samples in &per_plane {
                out.push(plane_samples[i]);
            }
        }
        Ok(out)
    }
}

fn unpack_single_plane_bits(
    bytes: &[u8],
    width: usize,
    height: usize,
    bits_per_sample: &[u16],
    sample_formats: &[u16],
    fill_order: u16,
    endian: Endian,
) -> Result<Vec<UnpackedSample>, DecodeError> {
    let spp = bits_per_sample.len();
    let total_px = width * height;
    let uniform_byte_bits = bits_per_sample
        .first()
        .copied()
        .filter(|&b| matches!(b, 8 | 16 | 32 | 64) && bits_per_sample.iter().all(|&x| x == b));

    let mut out = Vec::with_capacity(total_px * spp);
    if let Some(bits) = uniform_byte_bits {
        let byte_step = usize::from(bits) / 8;
        let needed = total_px
            .checked_mul(spp)
            .and_then(|n| n.checked_mul(byte_step))
            .ok_or(DecodeError::Layout)?;
        if bytes.len() < needed {
            return Err(DecodeError::Layout);
        }
        for i in 0..(total_px * spp) {
            let slice = &bytes[i * byte_step..(i + 1) * byte_step];
            let fmt = sample_formats.get(i % spp).copied().unwrap_or(1);
            let (raw_uint, float_val) = match byte_step {
                1 => (u64::from(slice[0]), f64::from(slice[0]) / 255.0),
                2 => {
                    // Notice: assemble_chunks already normalized 16/32/64-bit chunks to LE.
                    let u = u16::from_le_bytes([slice[0], slice[1]]);
                    let fv = if fmt == 3 {
                        f64::from(half_bits_to_f32(u))
                    } else {
                        f64::from(u) / 65535.0
                    };
                    (u64::from(u), fv)
                }
                4 => {
                    let u = u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
                    let fv = if fmt == 3 {
                        f64::from(f32::from_bits(u))
                    } else {
                        f64::from(u) / f64::from(u32::MAX)
                    };
                    (u64::from(u), fv)
                }
                8 => {
                    let u = u64::from_le_bytes([
                        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6],
                        slice[7],
                    ]);
                    let fv = if fmt == 3 {
                        f64::from_bits(u)
                    } else {
                        (u as f64) / (u64::MAX as f64)
                    };
                    (u, fv)
                }
                _ => return Err(DecodeError::Layout),
            };
            out.push(UnpackedSample {
                bits,
                format: fmt,
                raw_uint,
                float_val,
            });
        }
        return Ok(out);
    }

    // General packed bitstream row-by-row (handles arbitrary bit widths like 1, 2, 4, 10, 12, [5,6,5]).
    let pixel_bits: usize = bits_per_sample.iter().map(|&b| usize::from(b)).sum();
    let row_bytes = width
        .checked_mul(pixel_bits)
        .ok_or(DecodeError::Layout)?
        .div_ceil(8);
    if bytes.len() < row_bytes * height {
        return Err(DecodeError::Layout);
    }
    let _ = endian;
    for row in bytes[..row_bytes * height].chunks_exact(row_bytes) {
        let mut bit_cursor = 0usize;
        for _x in 0..width {
            for (s_idx, &bits) in bits_per_sample.iter().enumerate() {
                let raw_uint = read_bits_from_row(row, bit_cursor, usize::from(bits), fill_order);
                bit_cursor += usize::from(bits);
                let fmt = sample_formats.get(s_idx).copied().unwrap_or(1);
                out.push(UnpackedSample {
                    bits,
                    format: fmt,
                    raw_uint,
                    float_val: 0.0,
                });
            }
        }
    }
    Ok(out)
}

fn half_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mant = u32::from(bits & 0x03FF);
    if exp == 0 {
        if mant == 0 {
            f32::from_bits(sign)
        } else {
            let val = (mant as f32) / 1024.0 * 2.0f32.powi(-14);
            if sign != 0 { -val } else { val }
        }
    } else if exp == 31 {
        let f_bits = sign | 0x7F80_0000 | (mant << 13);
        f32::from_bits(f_bits)
    } else {
        let f_exp = (exp + 112) << 23;
        f32::from_bits(sign | f_exp | (mant << 13))
    }
}

fn read_bits_from_row(row: &[u8], bit_offset: usize, count: usize, fill_order: u16) -> u64 {
    let mut val = 0u64;
    for i in 0..count {
        let pos = bit_offset + i;
        let byte = row[pos / 8];
        let bit_in_byte = pos % 8;
        let bit = if fill_order == 2 {
            (byte >> bit_in_byte) & 1
        } else {
            (byte >> (7 - bit_in_byte)) & 1
        };
        val = (val << 1) | u64::from(bit);
    }
    val
}

fn read_dpi_raw(tiff: &TiffBytes<'_>, entries: &[TagEntry]) -> Option<(f64, f64)> {
    let unit = tiff
        .read_u16_one(entries, TAG_RESOLUTION_UNIT)
        .ok()
        .flatten();
    let scale = match unit {
        Some(2) | None => 1.0,
        Some(3) => 2.54,
        _ => return None,
    };
    let xr = tiff
        .read_f64_rationals(entries, TAG_X_RESOLUTION)
        .and_then(|v| v.first().copied())
        .filter(|&v| v.is_finite() && v > 0.0)?;
    let yr = tiff
        .read_f64_rationals(entries, TAG_Y_RESOLUTION)
        .and_then(|v| v.first().copied())
        .filter(|&v| v.is_finite() && v > 0.0)?;
    Some((xr * scale, yr * scale))
}
