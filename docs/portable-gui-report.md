# 상용 GUI 업그레이드 및 Windows 포터블 패키징 보고서

2026-12-18 · `feat/commercial-gui-portable` · Windows x64 MSVC · Rust stable 1.99.1

기존 M6 `fastocr-gui`를 현장 작업자가 별도 설정 없이 Windows에서 바로 쓸 수 있는 상용 CAD 검토 워크벤치로 고도화하고, 오프라인 OCR 자산까지 검증해 담은 Windows 포터블 패키지(`dist/Fast-OCR-Portable-v0.1.0-win64/`)를 구성했다.

## 주요 변경 내역

1. **상용 데스크톱 워크벤치 (`crates/fastocr-gui`)**:
   - **실행파일 무설치·포터블 동작 ([main.rs](../crates/fastocr-gui/src/main.rs), [args.rs](../crates/fastocr-gui/src/args.rs))**: Release 빌드에서 `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`로 콘솔 창 없이 실행되며, 단일 스레드 시작 직후 `ORT_DISABLE_TELEMETRY=1` 자동 설정, 실행 파일 옆 `config/gauge_rules.yaml`·`assets/`(또는 `local-assets/`) 자동 탐색, 탐색기 아이콘 위 파일 드롭(위치 인자)을 지원한다.
   - **브랜딩·테마 ([icon.rs](../crates/fastocr-gui/src/icon.rs), [theme.rs](../crates/fastocr-gui/src/theme.rs))**: 캘리퍼스 64×64 RGBA 창·작업표시줄 아이콘을 코드로 생성하며, 라이트/다크 테마 전환과 Okabe-Ito 색각 안전 상태 색상(`Auto` 파랑 / `검토필요` 주황 / `확정` 초록)을 제공한다.
   - **3분할 workbench ([app.rs](../crates/fastocr-gui/src/app.rs), [session.rs](../crates/fastocr-gui/src/session.rs))**:
     - **시작 대시보드**: 드래그 앤 드롭 안내와 함께 [OarEngine::missing_assets](../crates/fastocr-ocr/src/oar.rs) 기반 OCR 모델 7/7 준비 상태·YAML 규칙·맑은 고딕 폰트 상태를 3개 카드로 표시한다.
     - **좌측 페이지 필름스트립**: 멀티페이지 도면의 축소 썸네일과 페이지별 미검토/확정 배지를 표시한다.
     - **중앙 CAD 캔버스**: 커서 중심 줌/팬, 더블클릭 화면 맞춤, 치수 호버 툴팁, 클릭 선택, 선택 항목 자동 중앙 이동(`focus_selected_item`), 하단 플로팅 HUD, 배경 스레드 OCR 페이지별 진행 모달을 제공한다.
     - **우측 검토 패널**: KPI 4카드 및 확정 진행률 바, 원문/계측기/메모/`#ID` 실시간 검색, `다음 검토 항목(N)` 페이지 간 순환, YAML 규칙 기반 원클릭 계측기 칩 그리드, 한국어 검토 사유 설명([format_reason_korean](../crates/fastocr-gui/src/session.rs)), `Enter` 확정 및 검사자 메모 입력란, 미저장 종료 확인 모달, 단축키 안내 모달(`Ctrl+O`, `Ctrl+S`, `N`/`Space`, `Enter`, `F`, `V`, `0`, 방향키).
   - **신규 외부 크레이트 추가 0건**: `Cargo.lock` 변경 없이 기존 잠금 의존성만 사용했다.
2. **Windows 포터블 패키지 생성 ([scripts/build-portable.ps1](../scripts/build-portable.ps1))**:
   - `Fast-OCR.exe`(GUI, 13.87 MB), `fastocr.exe`(CLI, 5.15 MB), `config/gauge_rules.yaml`, `crates/fastocr-ocr/assets.sha256` 해시 검증을 거친 `assets/` 7개 파일, `사용설명서.txt`, `CHANGELOG.md`, `THIRD_PARTY_LICENSES.md`, 전체 `SHA256SUMS.txt`를 묶어 `dist/Fast-OCR-Portable-v0.1.0-win64/` 및 `.zip`으로 조립한다.
   - GitHub Release용 [build-dist.ps1](../scripts/build-dist.ps1) 및 [release.yml](../.github/workflows/release.yml)의 모델·DLL 미포함 보안 정책은 그대로 유지했다.

## 실제 실행 및 시각 검증

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0 (115 passed: cli 4, gui 3, render 5, rules 11, parse 71, ocr 7+3, preprocess 8, update 3)
cargo +stable tree --locked --workspace -e features (air-gap audit)    OK (zero network/auto-download crates)

.\scripts\build-portable.ps1 -Version 0.1.0 -OutRoot .\dist -AssetsDir .\local-assets   exit 0
fastocr.exe update --bundle .\dist\Fast-OCR-Portable-v0.1.0-win64 --verify-only          exit 0 (13개 파일 SHA-256 일치)
fastocr.exe run (m1-plate-pair.tif, portable assets)                                     exit 0 (2페이지 14/14 Auto)
Fast-OCR.exe (환경변수 없이 단독 실행, PrintWindow 1456x939 캡처)                     정상 (초기 대시보드 7/7 준비 완료, 5페이지 검토 화면 두부/잘림 없음)
Fast-OCR.exe m1-plate-pair.tif (위치 인자 + 배경 오프라인 OCR)                           정상 (2페이지 14/14 Auto 캔버스·목록 표시)
```
