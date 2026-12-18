# Changelog

모든 주요 변경 사항은 마일스톤 단위로 기록한다. 자동 계측기 추천은 참고용이며 최종 확정은 검사 담당자 승인을 필요로 한다.

## [0.1.0] - 2026-12-18

### 추가 (Added)
- **M0 · 단일 도면 OCR 스파이크 (`m0-spike`)**: Windows x64 CPU 오프라인 `oar-ocr` 실행 및 합성 도면 측정 기준 수립.
- **M1 · 범용 도면 전처리 (`fastocr-preprocess`)**: 주 디렉터리 순서 순회, 순수 Rust raw IFD 디코더(`tiff_raw`) + Windows WIC 폴백을 통한 TIFF 전 픽셀/색공간/압축 형식(`CIELab`/`IccLab`/`ItuLab`, 서브샘플 `YCbCr`, `WhiteIsZero`+알파, 1/2/4/8/10/12/14/16/32/64비트 및 불균일 비트 깊이, GrayA/Multiband/RGBA16 흰색 합성, CMYK/CMYKA, `ColorMap` 팔레트, `TransparencyMask`, Planar=2, FillOrder=2, LZW/Deflate/PackBits/JPEG/CCITT 1D·G3·G4, Predictor=2), 일반 래스터 이미지(PNG/JPG/BMP/WebP/GIF/ICO/PNM/TGA/HDR/EXR/DDS/FF + WIC 폴백), 멀티페이지 PDF(Windows 내장 `Windows.Data.Pdf` + 비-Windows `pdftoppm` 오프라인 폴백, 암호 보호 PDF `--pdf-password`/GUI 암호 창, 300 DPI 목표·오프라인), EXIF 방향·DPI 처리, 과대·손상 파일 조기 중단.
- **M2 + 98%+ 고도화 · 오프라인 OCR 어댑터 (`fastocr-ocr`)**: `OcrEngine` 트레이트 뒤에 `oar-ocr 0.12.0` + `ort 2.0.0-rc.15` 격리, 7개 로컬 모델/사전/DLL의 SHA-256 검증, `ORT_DISABLE_TELEMETRY=1` 필수 확인, PP-OCRv6 Small 타일링 검출·라인 방향 회전 인식·한국어 폴백·픽셀 위상 지름 기호 검증으로 합성 5페이지 106라벨 104/106(98.11%) 달성.
- **M3 · 보수적 치수 파서 (`fastocr-parse`)**: 자동 문자 보정 없이 길이·지름·반지름·모따기·각도·나사·GD&T·일반공차 파싱, 검출·인식 신뢰도(0.80) 독립 검사 및 검토 사유 분류(테스트 71개).
- **M4 · YAML 계측기 규칙 엔진 (`fastocr-rules`, `config/gauge_rules.yaml`)**: 코드 하드코딩 없이 YAML 우선순위 규칙(`유형 > 대형 일반공차 > 공차폭`) 및 페이지 일반공차 충돌 감지로 `Auto` / `NeedsReview` 판정.
- **M5 · 오버레이 PNG, CSV 및 통합 CLI (`fastocr-render`, `fastocr-cli`)**: 시스템 `malgun.ttf` 런타임 로딩(내장·커밋 금지), 충돌 회피 한글 배지 오버레이 PNG, UTF-8 BOM + 9열(`페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태`) CSV, 검토 세션 JSON(`schema_version = 1`), `--force` 덮어쓰기 보호 및 부분 파일 정리.
- **M6 · 확인/수정 데스크톱 GUI (`fastocr-gui`)**: `eframe`/`egui`(glow) 기반 상용 워크벤치(자체 래스터라이즈 아이콘, 라이트/다크 테마, 시작 대시보드 및 오프라인 준비 상태 3카드, 좌측 페이지 썸네일 필름스트립, 도면 줌/팬/클릭 선택/호버 툴팁/플로팅 HUD, 검색·필터·`다음 검토 항목(N)`·YAML 기반 원클릭 계측기 칩·메모·`Auto` 일괄 확정(`NeedsReview` 자동 확정 금지)·`Confirmed`/수동 수정 보존형 YAML 규칙 재적용·단축키·미저장 종료 확인·PNG/CSV/JSON 재내보내기).
- **포터블 패키징 (`scripts/build-portable.ps1`)**: Windows 탐색기 더블클릭·드래그 앤 드롭 실행을 위한 콘솔 없는 `Fast-OCR.exe`, 인접 `config/gauge_rules.yaml` 및 SHA-256 검증된 `assets/` 자동 탐색, `사용설명서.txt` 및 `SHA256SUMS.txt` 포함 포터블 ZIP 조립.
- **M7 · 배포 패키징 및 오프라인 번들 업데이트 (`fastocr-update`, `scripts/build-dist.ps1`, `.github/workflows/release.yml`)**:
  - `SHA256SUMS.txt` 전수 커버리지·해시 검증 및 기존 `config/gauge_rules.yaml` 보존(`.new` 병행 저장)을 포함한 트랜잭션형 오프라인 번들 업데이트(`fastocr update --bundle`).
  - 기본 빌드 네트워크 코드 비포함 및 `online-update` cargo feature 격리(`#[cfg(feature = "online-update")]`).
  - `vX.Y.Z` 태그 푸시 시 Windows 릴리스 ZIP + `SHA256SUMS.txt` 자동 생성 GitHub Actions 워크플로 및 전체 크레이트 라이선스 목록(`THIRD_PARTY_LICENSES.md`).

### 보안 및 알려진 경계
- 운영 빌드(`default` feature)는 모델 자동 다운로드(`auto-download`/`download-binaries`)와 네트워크 크레이트(`reqwest`/`ureq`/`hyper`/`webbrowser`/`rustls`/`native-tls`)를 포함하지 않는다.
- 현재 정확도와 규칙 검증은 합성 도면(`bench-5page.tif` 106라벨, `m1-plate-pair.tif` 14라벨)과 초안 `config/gauge_rules.yaml` 기준이며, 실제 현장 스캔 도면 및 사내 정식 기준서 검증은 별도다.
