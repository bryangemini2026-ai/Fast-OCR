# M3 · 보수적 치수 문자열 파서

2026-12-17 · `feat/m3-parser` · Windows x64 MSVC · Rust stable 1.99.1

[M2 산출물](m2-report.md)의 합성 TIFF 2페이지(14개 OCR 영역)에 `fastocr-parse`를 적용한 결과 **정확히 인식된 11개 치수는 모두 `Parsed`로 해석됐고, M2의 오인식 3건은 모두 `NeedsReview`로 보류됐다**. 자동 문자 보정은 적용하지 않았으며 실제 도면은 검증하지 않았다.

| 페이지 | 영역 수 | `Parsed` | `NeedsReview` | 보류 항목과 사유 |
|---|---:|---:|---:|---|
| 1 | 7 | 6 | 1 | `020` → `AmbiguousLeadingZero` (원본 `Ø20`) |
| 2 | 7 | 5 | 2 | `9` → `LowRecognitionConfidence` (0.4049, 원본 `C5`), `020` → `AmbiguousLeadingZero` (원본 `Ø20`) |

- 1쪽 `Parsed` 6건: `120.00±0.05`(Length, nominal 120.0, ±0.05), `C5`(Chamfer, 5.0), `R12`(Radius, 12.0), `60.0`(Length, 60.0), `30.0`(Length, 30.0), `60.00`(Length, 60.0).
- 2쪽 `Parsed` 5건: `30.0`, `120.00±0.05`, `60.00`, `R12`, `60.0`.
- `9`는 구문상 길이 `9.0` 후보를 유지하되 인식 신뢰도(0.4049 < 0.80)로 보류됐고, `020`은 신뢰도가 0.94~0.98로 높지만 선행 0 규칙으로 `nominal` 없이 보류됐다.

## 구현과 경계

- [파서 라이브러리](../crates/fastocr-parse/src/lib.rs)의 `parse_dimension(text, detection_confidence, recognition_confidence)`는 단일 영역 원문과 검출·인식 신뢰도를 받아 `ParsedDimension`을 반환한다.
- **유형과 표기**: `Length`, `Diameter`(`Ø`/`ø`/`⌀`/`∅`/`Φ`/`φ`/`ϕ`), `Radius`(`R`), `Chamfer`(`C`, `2×45°`, `C2x45°`), `Angle`(`°`), `Thread`(`M`, `M×피치`), `GdtFrame`, `GeneralTolerance`(`±`, `일반공차`), `Unknown`을 구분한다. 줄바꿈 공차(`10\n+0.20\n-0.10`), 유니코드 마이너스(`−`), `+/-`를 정규화한다.
- **보수적 거부와 검토 사유**:
  - 검출 또는 인식 신뢰도가 `MIN_CONFIDENCE`(0.80) 미만이면 각각 `LowDetectionConfidence`, `LowRecognitionConfidence`를 기록하고, 누락·범위 밖(0 미만 또는 1 초과)·비유한 값은 `InvalidConfidence`를 남긴다.
  - 다자리 선행 0(`020`, `0015.0`)은 `AmbiguousLeadingZero`로 거부한다.
  - 공차가 역전됐거나 폭이 0인 경우(`10±0`, `30 0/0`, `30 +0.05/+0.05`), 부호·구분자가 잘못된 경우는 `InvalidTolerance`로 거부하며 `-0`은 `0.0`으로 정규화한다.
  - GD&T 프레임과 일반공차는 단일 영역만으로 도면 맥락이 부족하므로 `RequiresContext`를 항상 추가한다. 끼워맞춤(`H7`), 나사 등급(`-6H`), mm 외 단위 등은 `UnsupportedFormat`으로 보류한다.
- [M2 주석 예제](../crates/fastocr-parse/examples/parse_m2.rs)는 저장된 M2 JSON을 읽어 각 `regions[]` 항목에 `dimension` 필드를 추가해 표준 출력으로 내보낸다. OCR 엔진이나 이미지 디코더를 호출하지 않으며 원본 파일을 덮어쓰지 않는다.

## 실행 전 확인과 예상 오류

1. **Windows 파일 쓰기 오류 5**: 이 PC에서는 프로젝트 및 기본 임시 경로에 rustc 쓰기 시 오류 5가 발생한다. 아래와 같이 `CARGO_TARGET_DIR`, `TEMP`, `TMP`를 쓰기 가능한 `$env:CARGO_HOME\fastocr-m0` 하위로 지정한다.
2. **오프라인 잠금 검사**: `--locked`, `--frozen`, `CARGO_NET_OFFLINE=true`로 실행한다. `Cargo.lock`에 없는 외부 크레이트를 요구하면 중단하고 개발 PC의 Cargo 캐시와 잠금 파일을 확인한다.
3. **`m2-plate-pair.json` 누락**: `parse_m2` 실행 전 [M2 보고서](m2-report.md) 절차로 `.\local-results\m2-plate-pair.json`이 생성돼 있어야 한다.
4. **이미 주석화된 JSON 재입력 / 잘못된 JSON 타입**: `dimension` 필드가 이미 존재하면 `"already annotated"` 오류로, `text`나 신뢰도 필드가 숫자/문자열 규격에 맞지 않으면 즉시 오류로 중단하고 부분 JSON을 출력하지 않는다. Windows PowerShell 5.1의 `Set-Content -Encoding utf8`은 UTF-8 BOM을 기록하므로 `parse_m2` 입력용 JSON 저장 시에는 UTF-8(BOM 없음)으로 저장한다.

## 재현

저장소 루트에서 PowerShell로 실행한다.

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
New-Item -ItemType Directory -Force -Path $env:TEMP, '.\local-results' | Out-Null
$env:CARGO_NET_OFFLINE = 'true'

cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace
```

저장된 M2 JSON에 치수 파싱 결과를 덧붙이려면 다음을 실행한다.

```powershell
$m3Out = cargo +stable run --frozen -q -p fastocr-parse --example parse_m2 -- .\local-results\m2-plate-pair.json
if ($LASTEXITCODE -ne 0) { throw 'parse_m2 failed' }
[System.IO.File]::WriteAllLines((Join-Path $PWD 'local-results\m3-plate-pair.json'), $m3Out, (New-Object System.Text.UTF8Encoding($false)))
```

## 검증 기록

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0
fastocr-parse        71 integration passed
fastocr-ocr          2 unit + 3 integration passed
fastocr-preprocess   8 integration passed
parse_m2 .\local-results\m2-plate-pair.json                            exit 0 (page 1: 6 Parsed / 1 NeedsReview, page 2: 5 Parsed / 2 NeedsReview)
parse_m2 .\local-results\m3-plate-pair.json                            exit 1 (Error: already annotated)
```

- [통합 테스트](../crates/fastocr-parse/tests/dimensions.rs) 71개는 길이·지름·반지름·모따기·각도·미터 나사, 대칭/비대칭/줄바꿈/0포함 공차, `-0` 정규화, 선행 0·0폭·역전 공차·미지원 수식어 거부, GD&T·일반공차 문맥 요구, 검출/인식 신뢰도 경계(0.80) 및 범위 외 값 처리를 검사한다.
- `cargo +stable tree --locked -p fastocr-parse -e normal`에서 `oar-ocr`, `ort`, `image`, `tiff`가 포함되지 않음을 확인했다.

## 의존성과 라이선스

`Cargo.lock`에 신규 외부 크레이트를 추가하지 않았다.

| 패키지 | 버전 | 라이선스 | 비고 |
|---|---|---|---|
| `serde` | 1.0.230 | MIT OR Apache-2.0 | 직접 의존성 (`derive` feature, 기존 `Cargo.lock` 유지) |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | 직접 의존성 (workspace 공유) |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 | 개발용 (`parse_m2` 예제) |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | 개발용 (`parse_m2` 예제) |
