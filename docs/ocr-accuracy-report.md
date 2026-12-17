# OCR 인식률 98%+ 고도화 보고서

2026-12-18 · `feat/ocr-accuracy-98` · Windows x64 MSVC · Rust stable 1.99.1

`oar-ocr 0.12.0`과 `OcrEngine` 경계를 유지한 채 검출·방향·다국어·지름 기호 파이프라인을 고도화해, 기존 M0(7건) 및 M2(14건)에서 **100.00%**, 신규 5페이지 기계도면 벤치마크(106라벨)에서 **검출 106/106(100.00%, 추가 검출 0), 원문 완전 일치 104/106(98.11%)**을 달성했다.

## 개선 전후 실측 비교

| 평가 대상 | 항목 수 | 개선 전 (M2 기준선) | 개선 후 (`feat/ocr-accuracy-98`) |
|---|---:|---|---|
| [M0 단일 도면](m0-report.md) (`plate.tiff`) | 7 | 검출 7/7, 일치 6/7 (85.71%) | **검출 7/7, 일치 7/7 (100.00%)** |
| [M2 멀티페이지](m2-report.md) (`m1-plate-pair.tif`) | 14 | 검출 14/14, 일치 11/14 (78.57%) | **검출 14/14, 일치 14/14 (100.00%)** |
| 5페이지 벤치마크 (`bench-5page.tif`) | 106 | 검출 106/106, 일치 55/106 (51.89%) | **검출 106/106, 일치 104/106 (98.11%)** |

### 5페이지 106라벨 상세 결과

합성 벤치마크는 시스템 `malgun.ttf`와 CAD 외형선·구멍·중심선·치수보조선을 포함하며 총 106개 라벨을 배치했다(정답 파일은 채점 전용이며 OCR 입력에 미사용). 전체 추론 시간은 39.63초였다.

| 페이지 | 규격·특성 | 검출 | 추가 검출 | 원문 일치 (전 → 후) | 잔여 불일치 |
|---|---|---:|---:|---|---|
| 1 | A4 300dpi (2480×1754, 가로 치수·지름·나사·한글) | 22/22 | 0 | 14/22 (63.64%) → **21/22 (95.45%)** | `⌀16` → `ø16` (rec 0.8224) |
| 2 | 세로·회전 집중 (1754×2480, ±90°·짧은 치수) | 22/22 | 0 | 5/22 (22.73%) → **22/22 (100.00%)** | 없음 |
| 3 | A3 고밀도 (3508×2480, 30~32px·세로 `90°`) | 24/24 | 0 | 10/24 (41.67%) → **24/24 (100.00%)** | 없음 |
| 4 | 200dpi 스캔풍 (1654×2339, 회색 용지 `RGB(242,242,242)`) | 18/18 | 0 | 12/18 (66.67%) → **18/18 (100.00%)** | 없음 |
| 5 | 복합 공차·나사·각도·한글 주석 (2480×1754) | 20/20 | 0 | 14/20 (70.00%) → **19/20 (95.00%)** | `12 +0.1/−0.3` → `12 +0.1/-0.3` (rec 0.9948) |
| **합계** | **5페이지** | **106/106** | **0** | **55/106 (51.89%) → 104/106 (98.11%)** | **2건** |

- 잔여 불일치 2건(`⌀16`→`ø16`, 유니코드 `−`→`-`)은 [fastocr-parse](../crates/fastocr-parse/src/lib.rs)에서 각각 `Diameter`와 `-`로 동일하게 해석된다.
- 개선 후 M2 결과(`m2-plate-pair.json`)에 `parse_m2`를 적용한 결과 1쪽 7/7, 2쪽 7/7 **총 14/14 전 항목 `Parsed`**를 확인했다.

## 구현 아키텍처 ([oar.rs](../crates/fastocr-ocr/src/oar.rs))

1. **PP-OCRv6 타일링 검출기 (`pp-ocrv6_small_det.onnx`)**:
   - `TextDetectionPredictor`에 `limit_side_len: 64`, `LimitType::Min`, `max_side_len: 4000`, `box_threshold: 0.55`, `unclip_ratio: 1.5`, `DetectionTiling(window: 960, overlap: 192)`을 적용해 A3 고밀도(3508×2480) 및 소형 30px 치수를 축소 손실 없이 검출한다.
2. **적응형 모서리 배경 패딩 (`pad_border`, 4px)**:
   - 크롭 4개 모서리 픽셀의 평균 RGB로 4px 테두리를 둘러 흰 배경과 회색 스캔 용지 모두에서 양끝 기호(`Ø`, `C`, `°`) 절단을 방지한다.
3. **라인 방향 분류기 결합 다방향 인식 (`pp-lcnet_x1_0_textline_ori.onnx` + `pp-ocrv6_small_rec.onnx`)**:
   - `Wide` / `Tall`(실제 크롭 가로/세로 회전 여부 포함) 박스는 `line_ori`로 `180°` 확률(`p_180 >= 0.85`)을 먼저 판별해 뒤집고, 빈 문자열이거나 `rec < 0.88`이면 반대 방향을 재확인한다.
   - `Square`(`0.75 * w <= h < 1.5 * w`) 짧은 박스는 `[0°, 270°, 90°, 180°]` 4후보에 인식기와 `line_ori`를 함께 실행해 `rec_score - 0.25 * p_180`으로 최적 방향을 고른다(예: `-90°` 회전된 `90°`가 거꾸로 `06`으로 오판되는 현상 해소). `Region::recognition_confidence`에는 페널티 적용 전 원시 인식 신뢰도를 보존한다.
4. **종횡비 인지 한글 폴백 + 픽셀 여백 공백 복원 (`korean_pp-ocrv5_mobile_rec.onnx`)**:
   - 빈 문자열, `rec < 0.90`, 비-CAD 문자(한자 등) 출력, 또는 긴 박스(`aspect >= 2.5`)인데 인식 글자 수가 부족한(`chars < 1.35 * aspect`, 한글 접두부 누락) 경우에만 한국어 인식기를 재실행한다.
   - 한글과 영숫자/기호 사이 경계는 실제 크롭의 Otsu 이진화 잉크 열 투영에서 여백(`gap >= 0.24 * ink_h`)이 확인될 때만 공백을 복원한다.
5. **픽셀 위상(Topology) 기반 사선 지름 기호 시각 검증**:
   - 정규식 기반 일괄 치환(`020→Ø20` 등)은 사용하지 않는다.
   - 대신 선행 위치에서 숫자가 뒤따르는 `'0'`/`'O'`/`'8'` 후보 글리프의 실제 이진화·연결요소 위상을 검사한다. 내부 닫힌 구멍이 1개인 일반 `'0'`과 수직 정렬 구멍 2개인 일반 `'8'`은 그대로 두고, **좌상/우하 대각 구멍 2개(`dx >= 0.14`, `dy >= 0.12`)와 중앙 사선 잉크**가 확인된 경우에만 지름 기호(`Ø`/`ø`)로 판별한다. 단위 테스트에서 실제 `"020"`과 `"88"` 음성 대조가 그대로 유지됨을 확인했다.

## 고정 로컬 자산 및 라이선스 ([assets.sha256](../crates/fastocr-ocr/assets.sha256))

신규 Cargo 크레이트 추가는 없다. 모든 모델·사전은 `oar-ocr` 공식 ModelScope 레지스트리의 Apache-2.0 자산이며, 실행 전 `ORT_DISABLE_TELEMETRY=1` 확인과 SHA-256 검증을 통과한 경우에만 로컬 파일에서 로드한다.

| 자산 | 출처 / 용도 | 라이선스 | SHA-256 |
|---|---|---|---|
| `pp-ocrv6_small_det.onnx` | `greatv/oar-ocr` (PaddleOCR PP-OCRv6 Small 검출) | Apache-2.0 | `d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e` |
| `pp-ocrv6_small_rec.onnx` | `greatv/oar-ocr` (PaddleOCR PP-OCRv6 Small 인식) | Apache-2.0 | `5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634` |
| `ppocrv6_dict.txt` | `greatv/oar-ocr` (18,708행 다국어 사전) | Apache-2.0 | `b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d` |
| `korean_pp-ocrv5_mobile_rec.onnx` | `greatv/oar-ocr` (한국어 PP-OCRv5 Mobile 인식) | Apache-2.0 | `2d7ed96308065a86103325d22af07a88c4d06afc009f21602a4882342c0cc054` |
| `ppocrv5_korean_dict.txt` | `greatv/oar-ocr` (한국어 사전) | Apache-2.0 | `a88071c68c01707489baa79ebe0405b7beb5cca229f4fc94cc3ef992328802d7` |
| `pp-lcnet_x1_0_textline_ori.onnx` | `greatv/oar-ocr` (텍스트 라인 0°/180° 방향 분류) | Apache-2.0 | `6b02efabbedd6be69e3de4c86b8dceed2d7329e75c12a796e6717bfb0d646950` |
| `onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll` | Microsoft ONNX Runtime 1.31.0 CPU | MIT | `0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c` |

## 오프라인 재현 및 한계

개발 PC에서 자산 준비 및 벤치마크 생성은 한 번만 실행한다.

```powershell
.\scripts\prepare-ocr-assets.ps1
.\scripts\new-accuracy-bench.ps1
```

오프라인 환경에서 품질 검사 및 벤치마크를 실행한다(Windows 파일 쓰기 오류 5 회피용 스테이징 경로 사용).

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
$env:CARGO_NET_OFFLINE = 'true'
$env:ORT_DISABLE_TELEMETRY = '1'

cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace

$bench = cargo +stable run --frozen -q -p fastocr-ocr --example ocr_tiff -- .\local-samples\bench-5page.tif .\local-assets
if ($LASTEXITCODE -ne 0) { throw 'OCR failed' }
[System.IO.File]::WriteAllLines((Join-Path $PWD 'local-results\bench-v6-final.json'), $bench, (New-Object System.Text.UTF8Encoding($false)))
.\scripts\measure-accuracy.ps1 -ResultPath .\local-results\bench-v6-final.json -TruthPath .\local-samples\bench-5page.truth.json
```

**한계**:
- 본 측정은 Windows x64 CPU에서 합성 CAD 도면(106라벨)과 M0/M2 합성 도면으로 수행했다. 실제 스캔 방산 도면(손상·구겨짐·다중 폰트·치수선 교차·기울어짐)에 대한 정확도는 별도 현장 샘플 검증이 필요하다.
- M0 보고서 당시 모델(`det.onnx`, `rec.onnx`)과 달리 현재 `OarEngine`은 위 7개 자산을 요구하므로 `prepare-ocr-assets.ps1`로 자산을 준비해야 한다.
