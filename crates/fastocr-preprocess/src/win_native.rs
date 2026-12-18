//! Windows native fallbacks: WIC multi-frame image decoding and `Windows.Data.Pdf` rasterization.
#![expect(unsafe_code)]

use std::{
    ptr,
    sync::mpsc::{self, Receiver},
    thread,
};

use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage, metadata::Orientation};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::BitmapEncoder,
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
    UI::Color,
    Win32::{
        Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoder,
            IWICBitmapFrameDecode, IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone,
            WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
                StructuredStorage::{PROPVARIANT, PropVariantClear},
            },
            Variant::{VT_UI2, VT_UI4},
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{
    DecodeError, MAX_DOCUMENT_BYTES, Page, PageError, dynamic_to_rgb8_on_white, max_output_pixels,
    on_white,
};

const PDF_TARGET_DPI: f64 = 300.0;
const PDF_MAX_SIDE_PX: f64 = 8192.0;
const PDF_MAX_PIXELS: f64 = 48_000_000.0;
const ERROR_INVALID_PASSWORD_HRESULT: u32 = 0x8007_0056;
const ERROR_WRONG_PASSWORD_HRESULT: u32 = 0x8007_052B;

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_mta() -> Result<Self, DecodeError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(DecodeError::Image(format!(
                "Windows COM 초기화 실패: 0x{:08X}",
                hr.0 as u32
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct RoGuard {
    should_uninit: bool,
}

impl RoGuard {
    fn init_mta() -> Result<Self, DecodeError> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self {
                should_uninit: true,
            }),
            Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(Self {
                should_uninit: false,
            }),
            Err(err) => Err(DecodeError::Pdf(format!(
                "Windows WinRT 초기화 실패: {err}"
            ))),
        }
    }
}

impl Drop for RoGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { RoUninitialize() };
        }
    }
}

struct PropVariantGuard(PROPVARIANT);

impl PropVariantGuard {
    fn new() -> Self {
        Self(PROPVARIANT::default())
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        let _ = unsafe { PropVariantClear(&mut self.0) };
    }
}

/// Decode one or more frames starting at 1-based `start_page` via Windows Imaging Component (WIC).
pub(crate) fn wic_pages_from_page(
    bytes: Vec<u8>,
    start_page: usize,
) -> Result<Receiver<Result<Page, PageError>>, DecodeError> {
    if bytes.is_empty() {
        return Err(DecodeError::Layout);
    }
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32, DecodeError>>(1);
    let (page_tx, page_rx) = mpsc::sync_channel::<Result<Page, PageError>>(1);

    thread::spawn(move || {
        // Run WIC inside a dedicated MTA worker so eframe/rfd STA apartments never deadlock,
        // and keep `bytes` alive in this stack frame until COM objects drop.
        let owned_bytes = bytes;
        let _com = match ComGuard::init_mta() {
            Ok(guard) => guard,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        let (factory, decoder, frame_count) = match open_wic_decoder(&owned_bytes) {
            Ok(opened) => opened,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        if frame_count == 0 || usize::try_from(frame_count).unwrap_or(0) < start_page {
            let _ = init_tx.send(Err(DecodeError::Layout));
            return;
        }
        if init_tx.send(Ok(frame_count)).is_err() {
            return;
        }

        let start_idx = u32::try_from(start_page.saturating_sub(1)).unwrap_or(0);
        for idx in start_idx..frame_count {
            let page_num = idx as usize + 1;
            match decode_wic_frame(&factory, &decoder, idx, page_num) {
                Ok(page) => {
                    if page_tx.send(Ok(page)).is_err() {
                        break;
                    }
                }
                Err(source) => {
                    let _ = page_tx.send(Err(PageError {
                        page: page_num,
                        source,
                    }));
                    break;
                }
            }
        }
    });

    init_rx
        .recv()
        .map_err(|_| DecodeError::Image("WIC 디코더 스레드가 응답 없이 종료되었습니다".to_owned()))?
        .map(|_| page_rx)
}

fn open_wic_decoder(
    bytes: &[u8],
) -> Result<(IWICImagingFactory, IWICBitmapDecoder, u32), DecodeError> {
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| DecodeError::Image(format!("WIC 팩토리 생성 실패: {e}")))?;

    let stream = unsafe { factory.CreateStream() }
        .map_err(|e| DecodeError::Image(format!("WIC 스트림 생성 실패: {e}")))?;
    unsafe { stream.InitializeFromMemory(bytes) }
        .map_err(|e| DecodeError::Image(format!("WIC 메모리 초기화 실패: {e}")))?;

    let decoder = unsafe {
        factory.CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
    }
    .map_err(|e| DecodeError::Image(format!("WIC 디코더 열기 실패: {e}")))?;

    let frame_count = unsafe { decoder.GetFrameCount() }
        .map_err(|e| DecodeError::Image(format!("WIC 프레임 수 조회 실패: {e}")))?;

    Ok((factory, decoder, frame_count))
}

fn decode_wic_frame(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    frame_idx: u32,
    page_number: usize,
) -> Result<Page, DecodeError> {
    let frame = unsafe { decoder.GetFrame(frame_idx) }
        .map_err(|e| DecodeError::Image(format!("WIC 프레임 {page_number} 로드 실패: {e}")))?;

    let (mut width, mut height) = (0u32, 0u32);
    unsafe { frame.GetSize(&mut width, &mut height) }
        .map_err(|e| DecodeError::Image(format!("WIC 크기 조회 실패: {e}")))?;
    if width == 0 || height == 0 {
        return Err(DecodeError::Layout);
    }
    if u64::from(width) * u64::from(height) > max_output_pixels() {
        return Err(DecodeError::TooLarge(width, height));
    }

    let (mut dpi_x, mut dpi_y) = (0.0f64, 0.0f64);
    let mut dpi = if unsafe { frame.GetResolution(&mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x.is_finite()
        && dpi_y.is_finite()
        && dpi_x > 0.0
        && dpi_y > 0.0
    {
        Some((dpi_x, dpi_y))
    } else {
        None
    };

    let orientation_tag = read_wic_orientation_tag(&frame).unwrap_or(1);
    let orientation = u8::try_from(orientation_tag)
        .ok()
        .and_then(Orientation::from_exif)
        .ok_or(DecodeError::Orientation(orientation_tag))?;
    if orientation_tag >= 5 {
        dpi = dpi.map(|(x, y)| (y, x));
    }

    let converter = unsafe { factory.CreateFormatConverter() }
        .map_err(|e| DecodeError::Image(format!("WIC 포맷 변환기 생성 실패: {e}")))?;
    unsafe {
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppRGBA,
            WICBitmapDitherTypeNone,
            Option::<&IWICPalette>::None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .map_err(|e| DecodeError::Image(format!("WIC RGBA32 변환 실패: {e}")))?;

    let stride = width
        .checked_mul(4)
        .ok_or(DecodeError::TooLarge(width, height))?;
    let buf_len = usize::try_from(stride)
        .ok()
        .and_then(|s| s.checked_mul(height as usize))
        .ok_or(DecodeError::TooLarge(width, height))?;
    let mut rgba_bytes = vec![0u8; buf_len];
    unsafe { converter.CopyPixels(ptr::null(), stride, &mut rgba_bytes) }
        .map_err(|e| DecodeError::Image(format!("WIC 픽셀 복사 실패: {e}")))?;

    let rgba = RgbaImage::from_raw(width, height, rgba_bytes).ok_or(DecodeError::Layout)?;
    let mut dyn_img = DynamicImage::ImageRgb8(on_white(&rgba, false));
    dyn_img.apply_orientation(orientation);

    Ok(Page {
        number: page_number,
        image: dyn_img.into_rgb8(),
        dpi,
        source_orientation: orientation,
    })
}

fn read_wic_orientation_tag(frame: &IWICBitmapFrameDecode) -> Option<u16> {
    let reader = unsafe { frame.GetMetadataQueryReader() }.ok()?;
    let candidates: [&PCWSTR; 3] = [
        &w!("/ifd/{ushort=274}"),
        &w!("/app1/ifd/{ushort=274}"),
        &w!("System.Photo.Orientation"),
    ];
    for name in candidates {
        let mut prop = PropVariantGuard::new();
        if unsafe { reader.GetMetadataByName(*name, &mut prop.0) }.is_ok() {
            let inner = unsafe { &prop.0.Anonymous.Anonymous };
            if inner.vt == VT_UI2 {
                return Some(unsafe { inner.Anonymous.uiVal });
            }
            if inner.vt == VT_UI4 {
                return u16::try_from(unsafe { inner.Anonymous.ulVal }).ok();
            }
        }
    }
    None
}

/// Render all pages of a PDF via built-in `Windows.Data.Pdf` onto white paper.
pub(crate) fn pdf_pages(
    bytes: Vec<u8>,
    password: Option<String>,
) -> Result<Receiver<Result<Page, PageError>>, PageError> {
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32, DecodeError>>(1);
    let (page_tx, page_rx) = mpsc::sync_channel::<Result<Page, PageError>>(1);

    thread::spawn(move || {
        // Use a dedicated WinRT MTA worker thread so STA UI threads never deadlock.
        let _ro = match RoGuard::init_mta() {
            Ok(guard) => guard,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        let (stream, doc, page_count) = match open_winrt_pdf(&bytes, password.as_deref()) {
            Ok(opened) => opened,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };
        if page_count == 0 {
            let _ = init_tx.send(Err(DecodeError::Pdf("페이지가 없는 PDF입니다".to_owned())));
            drop(doc);
            let _ = stream.Close();
            return;
        }
        if init_tx.send(Ok(page_count)).is_err() {
            drop(doc);
            let _ = stream.Close();
            return;
        }

        for idx in 0..page_count {
            let page_num = idx as usize + 1;
            match render_pdf_page(&doc, idx, page_num) {
                Ok(page) => {
                    if page_tx.send(Ok(page)).is_err() {
                        break;
                    }
                }
                Err(source) => {
                    let _ = page_tx.send(Err(PageError {
                        page: page_num,
                        source,
                    }));
                    break;
                }
            }
        }
        drop(doc);
        let _ = stream.Close();
    });

    match init_rx.recv() {
        Ok(Ok(_page_count)) => Ok(page_rx),
        Ok(Err(source)) => Err(PageError { page: 1, source }),
        Err(_) => Err(PageError {
            page: 1,
            source: DecodeError::Pdf("PDF 디코더 스레드가 응답 없이 종료되었습니다".to_owned()),
        }),
    }
}

fn open_winrt_pdf(
    bytes: &[u8],
    password: Option<&str>,
) -> Result<(InMemoryRandomAccessStream, PdfDocument, u32), DecodeError> {
    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| DecodeError::Pdf(format!("PDF 메모리 스트림 생성 실패: {e}")))?;
    let out_stream = stream
        .GetOutputStreamAt(0)
        .map_err(|e| DecodeError::Pdf(format!("PDF 출력 스트림 열기 실패: {e}")))?;
    let writer = DataWriter::CreateDataWriter(&out_stream)
        .map_err(|e| DecodeError::Pdf(format!("PDF DataWriter 생성 실패: {e}")))?;
    writer
        .WriteBytes(bytes)
        .map_err(|e| DecodeError::Pdf(format!("PDF 바이트 쓰기 실패: {e}")))?;
    writer
        .StoreAsync()
        .map_err(|e| DecodeError::Pdf(format!("PDF 스트림 저장 시작 실패: {e}")))?
        .join()
        .map_err(|e| DecodeError::Pdf(format!("PDF 스트림 저장 실패: {e}")))?;
    writer
        .FlushAsync()
        .map_err(|e| DecodeError::Pdf(format!("PDF 스트림 플러시 시작 실패: {e}")))?
        .join()
        .map_err(|e| DecodeError::Pdf(format!("PDF 스트림 플러시 실패: {e}")))?;
    let _ = writer.DetachStream();
    stream
        .Seek(0)
        .map_err(|e| DecodeError::Pdf(format!("PDF 스트림 되감기 실패: {e}")))?;

    let load_op = if let Some(pw) = password {
        let hpw = HSTRING::from(pw);
        PdfDocument::LoadFromStreamWithPasswordAsync(&stream, &hpw)
    } else {
        PdfDocument::LoadFromStreamAsync(&stream)
    };
    let doc = load_op
        .map_err(|e| DecodeError::Pdf(format!("PDF 문서 로드 시작 실패: {e}")))?
        .join()
        .map_err(|e| {
            if matches!(
                e.code().0 as u32,
                ERROR_INVALID_PASSWORD_HRESULT | ERROR_WRONG_PASSWORD_HRESULT
            ) {
                if password.is_some() {
                    DecodeError::WrongPassword
                } else {
                    DecodeError::PasswordRequired
                }
            } else {
                DecodeError::Pdf(format!("PDF 문서를 열 수 없습니다: {e}"))
            }
        })?;

    let count = doc
        .PageCount()
        .map_err(|e| DecodeError::Pdf(format!("PDF 페이지 수 조회 실패: {e}")))?;
    Ok((stream, doc, count))
}

fn render_pdf_page(
    doc: &PdfDocument,
    page_idx: u32,
    page_number: usize,
) -> Result<Page, DecodeError> {
    let page = doc
        .GetPage(page_idx)
        .map_err(|e| DecodeError::Pdf(format!("PDF {page_number}페이지 열기 실패: {e}")))?;
    let size = page
        .Size()
        .map_err(|e| DecodeError::Pdf(format!("PDF {page_number}페이지 크기 조회 실패: {e}")))?;

    let w_dip = f64::from(size.Width).max(1.0);
    let h_dip = f64::from(size.Height).max(1.0);
    let scale = (PDF_TARGET_DPI / 96.0)
        .min(PDF_MAX_SIDE_PX / w_dip.max(h_dip))
        .min((PDF_MAX_PIXELS / (w_dip * h_dip)).sqrt())
        .max(1e-3);

    let dest_w = (w_dip * scale).round().max(1.0) as u32;
    let dest_h = (h_dip * scale).round().max(1.0) as u32;
    if u64::from(dest_w) * u64::from(dest_h) > max_output_pixels() {
        let _ = page.Close();
        return Err(DecodeError::TooLarge(dest_w, dest_h));
    }

    let dpi_x = f64::from(dest_w) * 96.0 / w_dip;
    let dpi_y = f64::from(dest_h) * 96.0 / h_dip;

    let options = PdfPageRenderOptions::new()
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 옵션 생성 실패: {e}")))?;
    options
        .SetDestinationWidth(dest_w)
        .map_err(|e| DecodeError::Pdf(format!("PDF 너비 설정 실패: {e}")))?;
    options
        .SetDestinationHeight(dest_h)
        .map_err(|e| DecodeError::Pdf(format!("PDF 높이 설정 실패: {e}")))?;
    options
        .SetBackgroundColor(Color {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        })
        .map_err(|e| DecodeError::Pdf(format!("PDF 배경색 설정 실패: {e}")))?;
    options
        .SetIsIgnoringHighContrast(true)
        .map_err(|e| DecodeError::Pdf(format!("PDF 고대비 무시 설정 실패: {e}")))?;
    let png_encoder = BitmapEncoder::PngEncoderId()
        .map_err(|e| DecodeError::Pdf(format!("PDF PNG 인코더 ID 조회 실패: {e}")))?;
    options
        .SetBitmapEncoderId(png_encoder)
        .map_err(|e| DecodeError::Pdf(format!("PDF 인코더 설정 실패: {e}")))?;

    let out_stream = InMemoryRandomAccessStream::new()
        .map_err(|e| DecodeError::Pdf(format!("PDF 출력 스트림 생성 실패: {e}")))?;
    let render_res = page
        .RenderWithOptionsToStreamAsync(&out_stream, &options)
        .and_then(|op| op.join());
    let _ = page.Close();
    render_res
        .map_err(|e| DecodeError::Pdf(format!("PDF {page_number}페이지 렌더링 실패: {e}")))?;

    let byte_len_u64 = out_stream
        .Size()
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 결과 크기 조회 실패: {e}")))?;
    if byte_len_u64 == 0 || byte_len_u64 > MAX_DOCUMENT_BYTES {
        let _ = out_stream.Close();
        return Err(DecodeError::FileTooLarge(byte_len_u64));
    }
    let byte_len =
        u32::try_from(byte_len_u64).map_err(|_| DecodeError::FileTooLarge(byte_len_u64))?;

    let input_stream = out_stream
        .GetInputStreamAt(0)
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 스트림 읽기 실패: {e}")))?;
    let reader = DataReader::CreateDataReader(&input_stream)
        .map_err(|e| DecodeError::Pdf(format!("PDF DataReader 생성 실패: {e}")))?;
    let loaded = reader
        .LoadAsync(byte_len)
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 데이터 로드 시작 실패: {e}")))?
        .join()
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 데이터 로드 실패: {e}")))?;
    let mut png_bytes = vec![0u8; loaded as usize];
    reader
        .ReadBytes(&mut png_bytes)
        .map_err(|e| DecodeError::Pdf(format!("PDF 렌더 바이트 복사 실패: {e}")))?;
    let _ = reader.DetachStream();
    let _ = out_stream.Close();

    let dyn_img = image::load_from_memory_with_format(&png_bytes, ImageFormat::Png)
        .map_err(|e| DecodeError::Pdf(format!("PDF {page_number}페이지 PNG 디코드 실패: {e}")))?;
    let image: RgbImage = dynamic_to_rgb8_on_white(dyn_img);

    Ok(Page {
        number: page_number,
        image,
        dpi: Some((dpi_x, dpi_y)),
        source_orientation: Orientation::NoTransforms,
    })
}
