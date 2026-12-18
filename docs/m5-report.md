# M5 · `fastocr-render`, CSV 내보내기, 통합 CLI (`fastocr`)

2026-12-18 · `feat/m5-cli` · Windows x64 MSVC · Rust stable 1.99.1

멀티페이지 `.tif/.tiff` 입력을 전처리(`fastocr-preprocess`) → 오프라인 OCR(`fastocr-ocr`) → 치수 파싱(`fastocr-parse`) → YAML 계측기 규칙 평가(`fastocr-rules`) → 오버레이 PNG·검증 CSV·검토 세션 JSON(`fastocr-render`)까지 종단간으로 처리하는 `fastocr-cli`(`fastocr run`)를 구현했다.

## 실제 로컬 검증 결과

1. **5페이지 106라벨 벤치마크 (`local-samples/bench-5page.tif` → `local-results/m5-bench/`)**:
   - 산출물: `page-0001.png`~`page-0005.png`, `results.csv`(UTF-8 BOM, 헤더 포함 107행 = 데이터 106행), `results.json`(`schema_version: 1`, `"자동 판정은 참고용이며 최종 확정은 검사 담당자 승인이 필요합니다."`).
   - 상태 요약: **`Auto` 78건 / `NeedsReview` 28건** (M4 규칙 평가 결과와 100% 일치).
   - 계측기 분포: `V.C` 46건, `C.G` 17건, 미할당(빈 칸) 14건, `R.G` 12건, `M.M` 9건, `3차원` 8건.
   - `page-0001.png`, `page-0003.png`, `page-0005.png` 시각 점검에서 `malgun.ttf` 한글 배지(`3차원`, `V.C (검토)`, `M.M (검토)`, `(검토)`), 상태 색상(Auto 파랑, 검토필요 주황), 좌측 하단 범례, 인접 치수 간 배지 겹침 회피가 정상 표시됨을 확인했다.
2. **2페이지 합성 도면 (`local-samples/m1-plate-pair.tif` → `local-results/m5-plate-pair/`)**:
   - 산출물: `page-0001.png`, `page-0002.png`, `results.csv`(데이터 14행), `results.json`.
   - 상태 요약: **14건 전부 `Auto`**.
3. **YAML 단독 변경 반영 및 덮어쓰기 보호**:
   - `gauge: R.G`를 `gauge: R-CUSTOM`으로 바꾼 임시 YAML만으로 재실행 시 바이너리 수정 없이 `results.csv`에 `R-CUSTOM` 2건이 반영됐다.
   - 비어 있지 않은 출력 디렉터리에 `--force` 없이 재실행 시 exit 1로 거부했고 기존 파일을 변경하지 않았다.

## 구현과 경계

- [렌더·CSV 라이브러리](../crates/fastocr-render/src/lib.rs):
  - `DocumentAnnotation` / `PageAnnotation` / `AnnotationItem`: M5 CLI 출력과 M6 GUI 검토·수정·재내보내기가 그대로 공유하는 직렬화 모델(`schema_version = 1`, 64 MiB JSON 읽기 상한).
  - [런타임 폰트 로더](../crates/fastocr-render/src/font.rs): `%WINDIR%\Fonts\malgun.ttf`를 32 MiB 상한으로 런타임 로드한다. 저장소에 폰트 파일을 커밋하거나 바이너리에 내장하지 않는다.
  - [오버레이 렌더러](../crates/fastocr-render/src/overlay.rs): 원본 픽셀 크기(`width_px × height_px`)를 보존해 다각형 테두리·상태색 배지·가독성용 흰색 1px 테두리·인접 영역 충돌 회피·빈 모서리 자동 선택 범례를 `ab_glyph`로 래스터화한다. 계측기 이름은 하드코딩하지 않고 `AnnotationItem.gauge` 문자열을 그대로 표시한다.
  - [CSV 내보내기](../crates/fastocr-render/src/export.rs): `csv 1.4.0`으로 UTF-8 BOM과 9열(`페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태`)을 출력한다.
  - `cargo +stable tree --locked -p fastocr-render -e normal`에서 `oar-ocr`, `ort`, `tiff`, HTTP/네트워크 크레이트가 포함되지 않음을 확인했다.
- [통합 CLI](../crates/fastocr-cli/src/lib.rs):
  - `fastocr run --input <TIFF> [--input ...] --output <DIR> [--rules <YAML>] [--assets <DIR>] [--font <TTF>] [--force]`.
  - 별도 CLI 파서 크레이트 없이 `std::env::args_os`로 옵션을 해석해 공급망 의존성을 최소화했다.
  - 다중 입력 시 파일 스템 기반 하위 디렉터리(`_2`, `_3` 접미)를 사전 검증하고, 처리 중 페이지 오류 발생 시 `CleanupGuard`가 해당 실행에서 새로 생성한 PNG/CSV/JSON 파일을 정리한다.

## 실행 전 확인과 예상 오류

1. **Windows 파일 쓰기 오류 5**: 프로젝트 폴더 및 기본 임시 폴더 쓰기 거부 시 `CARGO_TARGET_DIR`, `TEMP`, `TMP`를 쓰기 가능한 `$env:CARGO_HOME\fastocr-m0` 하위로 지정한다. `fastocr run --output` 역시 쓰기 가능한 임시 디렉터리로 출력한 뒤 `local-results/`로 복사할 수 있다.
2. **원격 측정 차단 환경변수**: `ORT_DISABLE_TELEMETRY=1`이 없으면 `OarEngine::load`가 DLL 로드 전에 오류를 반환한다.
3. **시스템 한글 폰트 부재**: `--font`를 지정하지 않으면 `%WINDIR%\Fonts\malgun.ttf`를 찾으며, 없으면 `FontNotFound` 오류로 중단한다.
4. **비어 있지 않은 출력 폴더**: 기존 결과가 남은 폴더에는 `--force` 없이 실행할 수 없다.

## 재현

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

$out = Join-Path $env:TEMP 'm5-bench'
if (Test-Path $out) { Remove-Item -LiteralPath $out -Recurse -Force }
cargo +stable run --frozen -p fastocr-cli --bin fastocr -- `
  run --input .\local-samples\bench-5page.tif --output $out `
  --rules .\config\gauge_rules.yaml --assets .\local-assets
```

## 검증 기록

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0
fastocr-cli          3 integration passed
fastocr-render       5 integration passed
fastocr-rules        11 integration passed
fastocr-parse        71 integration passed
fastocr-ocr          6 unit + 3 integration passed
fastocr-preprocess   8 integration passed

fastocr run bench-5page.tif     exit 0 (페이지 5, 항목 106, Auto 78, 검토필요 28)
fastocr run m1-plate-pair.tif   exit 0 (페이지 2, 항목 14, Auto 14, 검토필요 0)
fastocr run (overwrite, no --force) exit 1 (비어 있지 않은 출력 디렉터리 거부)
fastocr run (YAML R.G->R-CUSTOM)    exit 0 (CSV R-CUSTOM 2행 반영)
```

## 의존성과 라이선스

순수 Rust 크레이트 6개만 `Cargo.lock`에 추가됐으며 기존 잠금 패키지 버전은 변경되지 않았다 (`image` 0.25.10은 `Cargo.lock`에 이미 존재). `cargo +stable metadata --locked --filter-platform x86_64-pc-windows-msvc`로 확인한 신규 라이선스 목록이다.

| 패키지 | 버전 | 라이선스 | 구분 |
|---|---|---|---|
| `ab_glyph` | 0.2.33 | Apache-2.0 | 직접 의존성 (`fastocr-render`) |
| `ab_glyph_rasterizer` | 0.1.10 | Apache-2.0 | 전이 의존성 (`ab_glyph`) |
| `owned_ttf_parser` | 0.25.3 | Apache-2.0 | 전이 의존성 (`ab_glyph`) |
| `ttf-parser` | 0.25.1 | MIT OR Apache-2.0 | 전이 의존성 (`owned_ttf_parser`) |
| `csv` | 1.4.0 | Unlicense/MIT | 직접 의존성 (`fastocr-render`) |
| `csv-core` | 0.1.13 | Unlicense/MIT | 전이 의존성 (`csv`) |
