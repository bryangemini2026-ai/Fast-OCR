# MetroMark AI

## v1.1.5 · 중심선과 경사 소수 판독

끊긴 중심선과 숫자를 구분하고 잘린 소수 끝자리를 원본에서 다시 읽는다. CLI와 GUI에서 같은 무손실 PNG 저장 경로를 사용한다. [변경 범위와 측정 방법](docs/fragment-review.md)

## v1.1.4 · 기울어진 지름과 분리된 소수 판독

기호의 획과 주변 숫자 방향을 대조하고, 분리된 세로 소수는 결합한 영역을 다시 읽어 확인한다. 데이텀 상자와 기하공차 기호가 치수로 중복 집계되는 경우를 줄였다. [적용 범위와 검증 방법](docs/fragment-review.md)

## v1.1.3 · 치수선 주변의 짧은 표기 복구

세로 치수와 선 사이 두 자리 숫자를 원본에서 재판독하고 나사 호칭의 숫자 누락을 검사한다. 복구 결과는 검토 대상으로 남긴다. [분석과 검증 기준](docs/dimension-recovery.md)

## v1.1.2 · OCR 초기 지연과 메모리 개선

CPU 표본을 검사하는 동안 GPU를 준비하고 검출 표본의 CPU 작업 버퍼를 먼저 해제한다. 큰 고신뢰도 상자의 미세한 좌표 차이와 일시적인 속도 편차를 구분한다. [적용 범위와 안전 전환](docs/acceleration-and-check.md) · [19장 비교](https://github.com/bryangemini2026-ai/Fast-OCR/releases/tag/v1.1.2)

## v1.1.1 · 도면별 CPU와 GPU 자동 선택

문자 검출, 방향 판별, 1차 판독에 필요한 시간을 PC에서 직접 측정한다. 해당 도면의 작업량과 초기화 비용을 반영해 각 단계의 실행 장치를 정한다. 작은 작업과 오류가 발생한 단계는 CPU로 처리한다. [자동 선택 기준과 성능 분석](docs/acceleration-and-check.md)

## v1.1.0 · Windows GPU 자동 검출과 Ocr-Check

- 기본 설정에서 Intel 내장 GPU 등 DirectX 12 지원 장치에 DirectML 검출을 시도한다. GPU 미지원 또는 검출 오류 시 CPU로 처리한다. 강제 CPU 모드는 PowerShell에서 `$env:FASTOCR_DEVICE='cpu'`로 지정한다.
- 내보내기 완료 창에서 **Ocr-Check로 결과 검사** 또는 **측정값 CSV와 대조**를 선택한다. 저장한 결과의 형식과 공차 논리를 확인하며 검사원 확정 상태는 유지한다.
- [준비·빌드·사용법 및 검증 범위](docs/acceleration-and-check.md) · [단계별 측정](docs/ocr-profiling.md)

## v1.0.1 직관적 UI/UX · 초보자 사용 가이드 강화

처음 접하는 작업자도 별도 교육 없이 바로 익힐 수 있도록 시작 화면에 **4단계 사용 흐름 보드**(열기 → 자동 마킹 → 검토·수정 → 저장·인쇄), 도면 열기 직후 비차단 안내 배너, 상단 `? 도움말` 버튼과 **4탭 대화형 사용 가이드(`F1`: 시작 가이드 / 화면·기능 설명 / 계측기·상태 안내 / 단축키)**, 하단 상태바 실시간 다음 단계 힌트 및 한글 상세 툴팁을 강화했다.

## v0.2.34 MetroMark AI 명칭 변경

GUI 창·정보·단축키·파일 대화상자·CLI 도움말·포터블 실행 파일(`MetroMark-AI.exe`)·배포 패키지(`MetroMark-AI-Portable-v<ver>-win64[-online]`, `metromark-ai-v<ver>-windows-x64[-online].zip`) 명칭을 `MetroMark AI`로 전환했다. 기존 `Fast-OCR.exe` 포터블 설치본의 인앱 자가 업데이트 호환성도 함께 유지한다.

`MetroMark-AI.exe` 포터블 설치 환경에서도 인앱 온라인 업데이트(`--features online-update`) 시 `MetroMark-AI.exe`(구 `Fast-OCR.exe` 포함)가 직접 교체되고 이전 `.fastocr-update-backup-*` 백업 폴더가 자동 정리된다. 기본(방산 에어갭) 빌드와 별도로 [scripts/build-dist.ps1](scripts/build-dist.ps1) · [scripts/build-portable.ps1](scripts/build-portable.ps1) `-OnlineUpdate` 옵션 및 GitHub Releases `-online.zip` 에셋을 통해 온라인 업데이트 지원 배포본을 함께 생성·유지한다.

Windows 기본 이미지 연결 프로그램과 무관하게 `WIA.CommonDialog` 사진 인쇄 마법사(폴백: `Shell.Application` / `Start-Process -FilePath`)로 인쇄 대화상자를 실행한다. 인쇄 시 계측기 표시 크기 기본값을 2배(`200%`, `50~500%` 조절 및 저장)로 키웠고, 계측기 배경 채움 없이 색상 테두리·글자만 표시하는 테두리 모드를 화면·내보내기·인쇄에 추가했다.

양측공차의 공칭값이 한 자리로 읽혀도 앞에 두 글자의 획이 보이면 원도면에서 재판독하고 검토를 요청한다. 기울어진 지름 기호와 인접 숫자의 방향을 이용해 검출에서 빠진 치수도 찾는다. 기울어진 공차 프레임은 기호 칸과 수치 칸의 경계가 확인돼야 기하공차로 처리한다.

세로로 쓴 두 자리 치수의 잘린 획을 확인하고, 같은 공차 프레임의 기호와 수치를 한 항목으로 처리한다. 화살촉 일부가 숫자로 읽히면 주변의 치수선을 확인한다.

기하공차 기호를 숫자로 읽은 경우 양쪽 획의 기울기를 확인한다. 표제란의 개정 번호는 단위 열과 행이 맞을 때만 제외한다.

기하공차의 기호 칸과 수치 칸을 함께 확인하고, 지름과 방향이 의심되는 숫자 및 최초 검출에서 빠진 짧은 치수를 원도면에서 재판독한다. [적용 조건과 한계](docs/scan-robustness.md) 보정 전 문자는 상세 화면과 JSON의 `ocr_source`에 남는다. [판독 기준과 한계](docs/scan-precision.md)

스캔 치수 복구와 기하공차 검토, 세션 분석 최적화, 앱의 버전 표시를 통합했다. 기본 GUI와 CLI는 온라인 업데이트를 포함하지 않는다. GitHub 릴리스 ZIP은 모델·사전·ONNX Runtime을 별도로 준비해야 한다. 사내용 포터블에는 검증한 자산을 포함한다.

## 품질 관리

학습은 기본 꺼짐이다. 개별 확정한 수정값을 등록해도 추천 계측기는 자동으로 바뀌지 않는다. 사각 박스 중요치수는 한 건씩 검토한다.

기본 제공 규칙은 바로 사용할 수 있다. **기존 사내 YAML을 쓰는 PC**는 이전 파일을 백업하고 [품질 승인과 복구](docs/quality-approval.md)에 따라 Windows 품질 담당자 권한과 변경 규칙 승인을 준비한다. [품질 보완 작업과 검증](docs/quality-report.md)에 재현 절차와 적용 범위를 기록했다.

## Windows 포터블 데스크톱 앱 (`MetroMark-AI.exe`)

[scripts/build-portable.ps1](scripts/build-portable.ps1)는 별도 설치나 콘솔 창·환경변수 설정 없이 Windows 탐색기에서 `MetroMark-AI.exe`를 더블클릭해 바로 실행할 수 있는 포터블 폴더(`dist/MetroMark-AI-Portable-v1.0.1-win64/`, `-OnlineUpdate` 시 `-online`)와 ZIP을 생성한다.

- **포함 구성**: `MetroMark-AI.exe`(GUI), `fastocr.exe`(CLI), `config/gauge_rules.yaml`, SHA-256 검증된 `assets/`(PP-OCRv6/v5 모델·사전·`onnxruntime.dll`), `사용설명서.txt`, `THIRD_PARTY_LICENSES.md`, `SHA256SUMS.txt`.
- **주요 GUI 기능**: 상단 메뉴바·도구 모음(보기 토글 `마킹`/`테두리`/`원문`/`집중`, 확대·선택확대·마킹크기, `? 도움말`) + 중앙 도면 작업 캔버스(4단계 시작 가이드·스캔선/마킹 애니메이션·`Alt+드래그` 수동 마킹 추가·`Ctrl+드래그` 다중 선택) + 우측 3개 탭(`치수·계측기`·`넘버링`·`페이지`·확대 미리보기 루페·원클릭 계측기/상태 편집), `F1` 4탭 대화형 사용 가이드, `Ctrl+P` 200%(50~500%) 인쇄, 다크/라이트 테마, 미저장 종료 확인.
- [상용 GUI 및 포터블 패키징 보고서](docs/portable-gui-report.md)

## M7 · Windows 릴리스 번들 및 오프라인 업데이트

[scripts/build-dist.ps1](scripts/build-dist.ps1)는 `fastocr.exe`, `fastocr-gui.exe`, [계측기 규칙 초안](config/gauge_rules.yaml), [자산 SHA-256](crates/fastocr-ocr/assets.sha256), [CHANGELOG](CHANGELOG.md), [서드파티 라이선스](THIRD_PARTY_LICENSES.md)를 묶어 `dist/metromark-ai-v<버전>-windows-x64.zip`(및 `-OnlineUpdate` 시 `-online.zip`)과 `SHA256SUMS.txt`를 생성한다 (`v*.*.*` 태그 푸시 시 [릴리스 워크플로](.github/workflows/release.yml) 자동 실행).
폐쇄망 PC에서는 `fastocr update --bundle <번들폴더> --target <설치폴더>`로 전체 SHA-256 검증 후 기존 `config/gauge_rules.yaml`을 보존하며 안전하게 업데이트할 수 있다. [M7 실행 방법과 검증 결과](docs/m7-report.md)

### 인앱 업데이트 확인 (GitHub Releases)

상단 메뉴 바 우측 끝에 현재 버전(`v1.0.1`)이 표시되고, 새 릴리스가 있으면 메뉴바·`도움말(H) ●`·도구모음에 주황색 `● 업데이트 vX.Y.Z` 알림 배지가 표시된다. 버전·배지 또는 `도움말 → 업데이트 확인...`을 누르면 자동으로 최신 릴리스를 재확인하며 현재→최신 버전, 릴리스 이름·배포일·변경 사항(릴리스 노트)과 `다운로드 및 업데이트` / `릴리스 페이지 열기` / `다시 확인` 버튼이 있는 팝업이 열린다.

- 기본(방산 에어갭) 빌드에는 온라인 확인 코드가 컴파일되지 않는다. 팝업은 "온라인 업데이트 비활성화" 상태만 안내한다.
- 온라인 확인을 포함해 빌드하려면 `cargo build --release -p fastocr-gui --features online-update` 또는 `.\scripts\build-portable.ps1 -OnlineUpdate` / `.\scripts\build-dist.ps1 -OnlineUpdate`를 사용한다. 앱 시작 시 백그라운드 스레드에서 GitHub Releases `/releases/latest`를 1회 조회하고, 실패(오프라인·타임아웃·Rate limit·파싱 오류)하면 조용히 무시한다.
- `다운로드 및 업데이트`는 배포/포터블 폴더(`fastocr.exe` + `SHA256SUMS.txt`가 있는 설치 폴더)에서 실행 중일 때만 활성화되며, `metromark-ai-vX.Y.Z-windows-x64-online.zip`(구 `fastocr-v*` 릴리스 폴백)과 `SHA256SUMS.txt`를 받아 SHA-256 검증 → 압축 해제 → `verify_bundle` 검증 → `apply_offline_bundle`로 적용한다(`MetroMark-AI.exe` 및 구 `Fast-OCR.exe` 직접 교체, `config/gauge_rules.yaml` 보존 및 `.new` 저장). 전송은 별도 HTTP 크레이트 없이 OS 기본 `curl.exe`를 사용한다.

## M6 · 확인/수정 데스크톱 GUI (`fastocr-gui`)

[fastocr-gui](crates/fastocr-gui)는 모든 메뉴·제어·치수 편집기·확대 미리보기를 좌측 사이드바에 두고 우측 전체를 순수 도면 작업 캔버스로 제공합니다. 도면을 먼저 우측에 표시한 뒤 좌측 `계측기 마킹 시작` 버튼으로 페이지별 실시간 스캔 및 마킹 애니메이션을 실행하고, 호버 연동 선택, YAML 기반 계측기·상태·메모 수정, 규칙 재적용, 오버레이 PNG/CSV/JSON 내보내기를 수행한다.
[M6 실행 방법과 검증 결과](docs/m6-report.md)

## M5 · 오버레이 PNG, CSV 및 통합 CLI

[fastocr-render](crates/fastocr-render)는 시스템 `malgun.ttf`를 런타임에 읽어 도면 위에 계측기 배지와 상태 색상을 겹쳐 그린 PNG와 UTF-8 BOM CSV(`페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태`), GUI 연계용 `results.json`을 생성한다.
[fastocr-cli](crates/fastocr-cli) (`fastocr run`)는 멀티페이지 TIFF · PDF · 이미지 입력부터 전처리·오프라인 OCR·파싱·YAML 규칙 평가·오버레이/CSV/JSON 생성까지 한 번에 실행한다.
[M5 실행 방법과 검증 결과](docs/m5-report.md)

## M4 · YAML 계측기 규칙 엔진

[fastocr-rules](crates/fastocr-rules)는 [계측기 규칙 초안](config/gauge_rules.yaml)을 로드해 `fastocr-parse` 결과에 계측기 후보(`V.C`, `줄자`, `3차원`, `M.M`, `R.G`, `C.G`)와 검토 상태를 산정한다.
예제 `apply_rules`는 저장된 OCR JSON에 `dimension`과 `rule_decision`을 추가해 출력하며, OCR·이미지 의존성을 포함하지 않는다.
[M4 실행 방법과 검증 결과](docs/m4-report.md)

## M3 · 치수 문자열 파서

[fastocr-parse](crates/fastocr-parse)는 단일 OCR 영역의 원문과 검출·인식 신뢰도를 보수적으로 해석해 치수 유형, 공칭값, 공차와 검토 사유를 반환한다.
예제 `parse_m2`는 저장된 M2 JSON에 파싱 결과(`dimension`)를 덧붙여 출력하며, OCR 엔진과 이미지 디코더를 포함하지 않는다.
[M3 실행 방법과 검증 결과](docs/m3-report.md)

## M2 · 오프라인 멀티페이지 OCR

[fastocr-ocr](crates/fastocr-ocr)는 `OcrEngine`을 통해 TIFF 페이지별 텍스트와 픽셀 좌표, 검출·인식 신뢰도를 반환한다.
검증 예제 `ocr_tiff`는 로컬 자산만 사용하며 모든 페이지가 성공한 뒤 JSON을 출력한다.
`feat/ocr-accuracy-98`에서 PP-OCRv6 Small 타일링 검출, 라인 방향 분류(`pp-lcnet_x1_0_textline_ori`), 한국어 폴백 및 픽셀 위상 지름 검증을 적용해 M0 7/7, M2 14/14, 5페이지 106라벨 벤치마크 104/106(98.11%)을 달성했다.
[M2 실행 방법과 측정 결과](docs/m2-report.md) · [OCR 인식률 98%+ 고도화 보고서](docs/ocr-accuracy-report.md) · [고정 자산 SHA-256](crates/fastocr-ocr/assets.sha256)

## M1 · 멀티페이지 TIFF / 범용 이미지 · PDF 전처리

[fastocr-preprocess](crates/fastocr-preprocess)는 매직 바이트로 형식을 자동 판별해 TIFF(순수 Rust raw IFD 디코더 + Windows WIC 폴백으로 `CIELab`/`IccLab`/`ItuLab`, 서브샘플 `YCbCr`, `WhiteIsZero`+알파, 12비트/불균일 비트, `ColorMap`/`TransparencyMask`, CMYK·Planar·FillOrder=2·CCITT 1D/G3/G4 포함 전 형식), PNG/JPG/BMP/WebP/GIF/EXR 등 일반 이미지, 멀티페이지 PDF(Windows 내장 `Windows.Data.Pdf` + 암호 보호 PDF `--pdf-password`/GUI 암호 창, 비-Windows `pdftoppm` 오프라인 폴백)를 순서대로 읽어 방향과 DPI, 흰 배경 알파 합성을 처리하고 RGB8로 변환한다.
전처리는 단독으로 사용할 수 있으며 모델과 ONNX Runtime이 필요 없다.
[M1 작업 기록과 재현 절차](docs/m1-report.md) · [Windows CI](.github/workflows/ci.yml) · [진행 상황](PLANS.md)

## M0 · 단일 도면 OCR 실험

Windows x64에서 Rust와 oar-ocr로 단일 이미지의 글자 영역을 검출하고 인식한다.
[실측 결과와 라이선스, ONNX Runtime 의존 방식](docs/m0-report.md)을 참고한다.

### 실행 전 확인

- Rust stable MSVC 1.95 이상, Visual Studio C++ 빌드 도구와 Windows SDK, PowerShell 7, 시스템 `malgun.ttf`가 필요하다. Clippy나 rustfmt가 없으면 stable에 해당 구성요소를 추가한다.
- 이 PC에서 Cargo와 rustc는 프로젝트 및 기본 임시 경로 쓰기에 오류 5를 반환했다. 아래처럼 빌드와 임시 파일만 쓰기 가능한 Cargo 홈에 둔다. 저장소의 `Cargo.lock`을 그대로 사용한다.
- 최초 의존성 준비 중 네트워크나 해시 검증이 실패하면 중단한다. 폐쇄망에서는 동일 대상의 Cargo 캐시와 검증한 자산을 미리 반입한다. DLL 누락 또는 버전 불일치 시 Windows x64용 1.31.0 배포본과 아래 경로를 확인한다.
- `ORT_DISABLE_TELEMETRY=1`이 없으면 DLL 로딩 전에 종료한다. 샘플 생성은 기존 TIFF·정답을 덮어쓰지 않는다. 아래 실행은 성공 시에만 `local-results/plate.json`을 갱신한다.

### 최초 준비

저장소 루트에서 실행한다. 앞의 두 명령은 외부 접속이 허용된 개발 PC에서만 실행한다. 세 번째 명령은 새 합성 샘플이 필요할 때만 실행한다.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
.\scripts\prepare-m0-assets.ps1
.\scripts\new-m0-sample.ps1
```

### 같은 도면 재현

PowerShell 7에서 다음을 실행한다. 이 세션의 빌드 경로만 변경한다.

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage=Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR=Join-Path $stage 'target'
$env:TEMP=$env:TMP=Join-Path $stage 'tmp'
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$env:ORT_DISABLE_TELEMETRY='1'
New-Item -ItemType Directory -Force -Path .\local-results | Out-Null
$result = cargo run --frozen --quiet -- .\local-samples\plate.tiff
if ($LASTEXITCODE -ne 0) { throw 'OCR failed' }
$result | Set-Content -LiteralPath .\local-results\plate.json -Encoding utf8
.\scripts\measure-m0.ps1
```

결과의 `regions[]`에는 `text`, 원본 픽셀 좌표 `polygon`, `detection_confidence`, `recognition_confidence`가 들어간다. JSON은 표준 출력으로만 내보낸다. 채점은 합성 도면 전용이며 정답 파일은 OCR 입력에 사용하지 않는다. 도면·모델·결과는 Git에서 제외한다.

## 품질 검사

위 빌드 경로를 설정한 세션에서 실행한다.

```powershell
$env:CARGO_NET_OFFLINE = 'true'
cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace
```
