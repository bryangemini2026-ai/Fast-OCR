use std::{cell::Cell, io::Cursor};

use anyhow::Result;
use fastocr_ocr::{DocumentError, OcrEngine, OcrError, OcrProgress, Point, Region, recognize_tiff};
use image::{Rgb, RgbImage};
use tiff::encoder::{TiffEncoder, colortype::Gray8};

fn fixture() -> Result<Cursor<Vec<u8>>> {
    let mut buffer = Cursor::new(Vec::new());
    let mut writer = TiffEncoder::new(&mut buffer)?;
    writer.write_image::<Gray8>(2, 1, &[0, 255])?;
    writer.write_image::<Gray8>(1, 1, &[255])?;
    writer.write_image::<Gray8>(1, 2, &[64, 0])?;
    buffer.set_position(0);
    Ok(buffer)
}

#[derive(Default)]
struct TestEngine {
    calls: Cell<usize>,
    fail_on_blank: bool,
}

impl OcrEngine for TestEngine {
    fn recognize(&self, image: &RgbImage) -> Result<Vec<Region>, OcrError> {
        self.calls.set(self.calls.get() + 1);
        let first = image.get_pixel(0, 0)[0];
        if first == 255 {
            if self.fail_on_blank {
                return Err(OcrError::Prediction("fixture".into()));
            }
            return Ok(vec![]);
        }
        Ok(vec![Region {
            ocr_source: None,
            text: Some(first.to_string()),
            polygon: vec![Point { x: 0.0, y: 0.0 }],
            detection_confidence: Some(0.75),
            recognition_confidence: None,
        }])
    }
}

#[test]
fn one_engine_visits_every_page_in_order_including_blank_pages() -> Result<()> {
    let engine = TestEngine::default();
    let result = recognize_tiff(&engine, fixture()?)?;
    assert_eq!(engine.calls.get(), 3);
    assert_eq!(result.len(), 3);
    assert_eq!(
        result
            .iter()
            .map(|p| (p.page, p.width_px, p.height_px))
            .collect::<Vec<_>>(),
        [(1, 2, 1), (2, 1, 1), (3, 1, 2)]
    );
    assert_eq!(result[0].regions[0].text.as_deref(), Some("0"));
    assert!(result[1].regions.is_empty());
    assert_eq!(result[2].regions[0].text.as_deref(), Some("64"));
    let json = serde_json::to_value(&result)?;
    assert_eq!(json[0]["regions"][0]["detection_confidence"], 0.75);
    assert!(json[0]["regions"][0]["recognition_confidence"].is_null());
    Ok(())
}

#[test]
fn prediction_error_reports_page_and_stops_iteration() -> Result<()> {
    let engine = TestEngine {
        fail_on_blank: true,
        ..Default::default()
    };
    let result = recognize_tiff(&engine, fixture()?);
    assert!(matches!(
        result,
        Err(DocumentError::Recognize {
            page: 2,
            source: OcrError::Prediction(_)
        })
    ));
    assert_eq!(engine.calls.get(), 2);
    Ok(())
}

#[test]
fn decode_error_is_distinct_and_never_calls_engine_for_broken_page() -> Result<()> {
    let mut input = fixture()?.into_inner();
    input.truncate(input.len() - 16);
    let engine = TestEngine::default();
    let result = recognize_tiff(&engine, Cursor::new(input));
    assert!(matches!(result, Err(DocumentError::Decode(e)) if e.page == 3));
    assert_eq!(engine.calls.get(), 2);
    Ok(())
}

#[test]
fn default_recognize_streaming_emits_detected_and_batch() -> Result<()> {
    let engine = TestEngine::default();
    let img = RgbImage::from_pixel(4, 4, Rgb([64, 64, 64]));
    let mut events = Vec::new();
    let regions = engine.recognize_streaming(&img, &mut |ev| events.push(ev))?;
    assert_eq!(regions.len(), 1);
    assert_eq!(events.len(), 2);
    assert!(
        matches!(&events[0], OcrProgress::Detected { polygons, chunk_size } if polygons.len() == 1 && *chunk_size == 1)
    );
    assert!(
        matches!(&events[1], OcrProgress::Batch { regions, processed: 1, total: 1 } if regions.len() == 1)
    );
    Ok(())
}
