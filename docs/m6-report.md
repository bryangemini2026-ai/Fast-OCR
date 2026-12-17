# M6 · `fastocr-gui` 확인/수정 데스크톱 GUI

2026-12-18 · `feat/m6-gui` · Windows x64 MSVC · Rust stable 1.99.1

도면 OCR 및 YAML 규칙 추천 결과를 검사 담당자가 화면에서 확인·수정·확정하고 수정된 오버레이 PNG, UTF-8 BOM CSV, 검토 세션 JSON을 다시 내보내는 데스크톱 GUI `fastocr-gui`를 구현했다.

## 주요 기능과 구현 경계

- [CLI 인자 파서](../crates/fastocr-gui/src/args.rs): `--open <TIFF|results.json>`, `--rules <YAML>`, `--assets <DIR>`, `--font <TTF>`, `-h`/`--help`.
- [헤드리스 세션 상태](../crates/fastocr-gui/src/session.rs) (`ReviewSession`): UI 프레임워크와 분리되어 CI 환경에서 전체 로직을 단독 테스트할 수 있다.
  - `.tif/.tiff` 직접 열기(`from_tiff`) 및 `results.json` 재열기(`from_results_json`, `source_file` TIFF가 유효하면 원본 이미지 복원, 없을 시 오버레이 PNG 폴백 및 경고 표시).
  - YAML 규칙 재적용(`reload_rules`): 이미 `Confirmed`이거나 수동 변경(`manual_override: true`)된 항목의 계측기·상태·메모는 보존하고 미확정·비수동 항목만 재평가한다.
  - 일괄 확정(`confirm_current_page_auto`, `confirm_all_auto`): `Auto` 항목만 `Confirmed`로 승격하며 `NeedsReview`는 자동 확정하지 않는다.
  - 다각형 히트테스트(`hit_test_item`): 클릭 위치 주변 6px 여유 범위 내에서 겹칠 경우 가장 작은 바운딩 박스를 우선 선택한다.
  - 재내보내기(`export_to_dir`): `fastocr-render`로 `Confirmed`(초록)/수정 계측기가 반영된 `page-NNNN.png`, `results.csv`, `results.json`을 저장하며 부분 실패 시 새 파일을 정리한다.
- [데스크톱 UI](../crates/fastocr-gui/src/app.rs) (`FastOcrApp`, `eframe 0.38.1` / `egui 0.38.1`):
  - `%WINDIR%\Fonts\malgun.ttf`(또는 `--font`) 바이트를 런타임에 읽어 `egui::FontDefinitions`와 `FontFace`에 적용한다.
  - 상단에 항상 `"자동 판정은 참고용이며 최종 확정은 검사 담당자 승인이 필요합니다."` 배너와 실시간 통계를 표시한다.
  - `.tif/.tiff` 열기 시 `std::thread::spawn` 워커에서 `OarEngine::load` 및 추론을 수행해 UI 멈춤을 방지한다.
  - 계측기 드롭다운(`ComboBox`)은 코드 하드코딩 없이 로드된 YAML의 `RuleEngine::configured_gauges()` 목록을 그대로 표시하며 직접 입력도 지원한다.

## 공급망·폐쇄망 보안 확인

- `eframe`은 `default-features = false` + `["glow", "default_fonts", "accesskit", "clipboard"]`, `rfd`는 `default-features = false`로 구성해 `links`(웹브라우저 열기) 및 `wgpu`를 제외했다.
- `cargo +stable tree --locked -p fastocr-gui -e normal`에서 `reqwest`, `ureq`, `hyper`, `webbrowser`, `rustls`, `native-tls`, `wgpu`, `openssl`, `schannel`이 **전혀 포함되지 않음**을 확인했다.

## 실행 전 확인과 예상 오류

1. **Windows 파일 쓰기 오류 5**: 빌드 시 `CARGO_TARGET_DIR`, `TEMP`, `TMP`를 쓰기 가능한 `$env:CARGO_HOME\fastocr-m0` 하위로 지정한다.
2. **오프라인 TIFF OCR 실행**: GUI에서 `.tif/.tiff`를 열려면 실행 전 `$env:ORT_DISABLE_TELEMETRY = '1'` 설정과 `--assets`(기본 `local-assets`) 경로가 필요하다. `results.json`만 열어 검토할 때는 OCR 엔진/DLL 없이 동작한다.
3. **기존 출력 덮어쓰기**: 상단 툴바의 `덮어쓰기 허용` 체크를 끄면 비어 있지 않은 폴더로의 내보내기를 거부한다.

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
cargo +stable build --frozen -p fastocr-gui --bin fastocr-gui

# CLI 결과(results.json) 또는 TIFF 도면으로 GUI 실행
cargo +stable run --frozen -p fastocr-gui --bin fastocr-gui -- --open .\local-results\m5-bench\results.json
```

## 검증 기록

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0
fastocr-gui          2 integration passed (review_session.rs)
fastocr-cli          3 integration passed
fastocr-render       5 integration passed
fastocr-rules        11 integration passed
fastocr-parse        71 integration passed
fastocr-ocr          6 unit + 3 integration passed
fastocr-preprocess   8 integration passed
cargo +stable build --frozen -p fastocr-gui --bin fastocr-gui          exit 0
fastocr-gui.exe --help                                                 exit 0
```

## 의존성과 라이선스

`cargo +stable metadata --locked --filter-platform x86_64-pc-windows-msvc`로 확인한 `feat/m6-gui` 신규 추가 패키지(직접·전이 78개, 모두 MIT/Apache-2.0/BSL-1.0/Zlib/Unicode-3.0/OFL-1.1/Ubuntu-font-1.0 등 허용 라이선스) 목록이다.

| 패키지 | 버전 | 라이선스 | 구분 |
|---|---|---|---|
| `eframe` | 0.38.1 | MIT OR Apache-2.0 | 직접 의존성 (`glow`, `default_fonts`, `accesskit`, `clipboard`) |
| `rfd` | 0.18.0 | MIT | 직접 의존성 (`default-features = false`) |
| `egui` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `epaint` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `ecolor` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `emath` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `epaint_default_fonts` | 0.38.1 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 | 전이 의존성 |
| `egui-winit` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `egui_glow` | 0.38.1 | MIT OR Apache-2.0 | 전이 의존성 |
| `glow` | 0.17.0 | MIT OR Apache-2.0 OR Zlib | 전이 의존성 |
| `glutin` | 0.32.3 | Apache-2.0 | 전이 의존성 |
| `glutin-winit` | 0.5.0 | MIT | 전이 의존성 |
| `glutin_egl_sys` / `glutin_wgl_sys` / `gl_generator` / `khronos_api` | 0.7.1 / 0.6.1 / 0.14.0 / 3.1.0 | Apache-2.0 | 전이 의존성 |
| `winit` | 0.30.13 | Apache-2.0 | 전이 의존성 |
| `accesskit` / `accesskit_consumer` / `accesskit_windows` | 0.25.2 / 0.39.3 / 0.35.3 | MIT OR Apache-2.0 | 전이 의존성 |
| `accesskit_winit` | 0.34.3 | Apache-2.0 | 전이 의존성 |
| `arboard` | 3.7.0 | MIT OR Apache-2.0 | 전이 의존성 |
| `clipboard-win` / `error-code` | 5.5.0 / 3.4.0 | BSL-1.0 | 전이 의존성 |
| `dpi` | 0.1.2 | Apache-2.0 AND MIT | 전이 의존성 |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | 전이 의존성 |
| `cursor-icon` | 1.2.0 | MIT OR Apache-2.0 OR Zlib | 전이 의존성 |
| `document-features` / `web-time` / `parking_lot` / `parking_lot_core` / `lock_api` / `hashbrown` / `smol_str` / `litrs` | 0.2.12 / 1.1.0 / 0.12.5 / 0.9.12 / 0.4.14 / 0.17.2 / 0.2.2 / 1.1.0 | MIT OR Apache-2.0 | 전이 의존성 |
| `uuid` / `vello_common` / `vello_cpu` / `peniko` / `kurbo` / `color` / `fearless_simd` / `fearless_simd_macros` / `glifo` / `linebender_resource_handle` / `nohash-hasher` | 1.29.3 / 0.4.0 / 0.4.0 / 0.6.1 / 0.13.1 / 0.3.3 / 1.3.0 / 0.1.0 / 0.5.0 / 0.1.1 / 0.2.0 | Apache-2.0 OR MIT | 전이 의존성 |
| `font-types` / `read-fonts` / `skrifa` / `euclid` / `polycool` | 0.12.7 / 0.46.0 / 0.49.0 / 0.22.14 / 0.4.0 | MIT OR Apache-2.0 | 전이 의존성 |
| `guillotiere` | 0.7.0 | MIT/Apache-2.0 | 전이 의존성 |
| `harfrust` / `synstructure` / `cfg_aliases` / `xml-rs` | 0.15.0 / 0.14.0 / 0.2.2 / 0.8.29 | MIT | 전이 의존성 |
| `unicode-general-category` | 1.1.0 | Apache-2.0 | 전이 의존성 |
| `bytemuck_derive` | 1.12.1 | Zlib OR Apache-2.0 OR MIT | 전이 의존성 |
| `foldhash` | 0.2.0 | Zlib | 전이 의존성 |
| `self_cell` | 1.3.0 | Apache-2.0 OR GPL-2.0-only | 전이 의존성 (`Apache-2.0` 선택) |
| `yoke` / `yoke-derive` / `zerofrom` / `zerofrom-derive` | 0.8.4 / 0.8.4 / 0.1.8 / 0.1.8 | Unicode-3.0 | 전이 의존성 |
| `windows` / `windows-core` / `windows-result` / `windows-strings` / `windows-collections` / `windows-future` / `windows-implement` / `windows-interface` / `windows-numerics` / `windows-threading` / `windows-sys` (`0.61.2`, `0.52.0`) / `windows-targets` / `windows_x86_64_msvc` | 0.62.2 / 0.61.2 / 0.52.x | MIT OR Apache-2.0 | 전이 의존성 |
