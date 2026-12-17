# M7 · Windows 릴리스 번들, 오프라인 업데이트, `CHANGELOG.md`

2026-12-18 · `feat/m7-release` · Windows x64 MSVC · Rust stable 1.99.1

폐쇄망·방산 환경 전제를 지키는 Windows x64 릴리스 패키징([scripts/build-dist.ps1](../scripts/build-dist.ps1)), `v*.*.*` 태그 기반 자동 릴리스 워크플로([.github/workflows/release.yml](../.github/workflows/release.yml)), `SHA256SUMS.txt` 기반 트랜잭션 오프라인 업데이트(`fastocr-update` / `fastocr update`), [CHANGELOG](../CHANGELOG.md), [서드파티 라이선스](../THIRD_PARTY_LICENSES.md)(275개 외부 크레이트 + 로컬 자산/폰트)를 구현했다.

## 실제 릴리스 번들 및 오프라인 업데이트 감사 결과

1. **기본 빌드 폐쇄망 기능 감사 (`cargo +stable tree --locked --workspace -e features`)**:
   - `online-update`, `download-binaries`, `auto-download`, `reqwest`, `ureq`, `hyper`, `webbrowser`, `rustls`, `native-tls`가 **전혀 포함되지 않음**을 확인했다.
   - `cargo +stable clippy --locked -p fastocr-update -p fastocr-cli --features online-update --all-targets -- -D warnings` 및 `cargo +stable test --locked -p fastocr-update --features online-update` 역시 별도 통과해 피처 게이트 컴파일과 HTTPS 전용 검증을 확인했다.
2. **릴리스 패키징 (`scripts/build-dist.ps1 -Version 0.1.0`)**:
   - `--release --frozen`으로 빌드된 `fastocr.exe`, `fastocr-gui.exe`, `config/gauge_rules.yaml`, `crates/fastocr-ocr/assets.sha256`, `scripts/prepare-ocr-assets.ps1`, `README.md`, `CHANGELOG.md`, `THIRD_PARTY_LICENSES.md` 8개 파일과 `SHA256SUMS.txt`를 묶어 `fastocr-v0.1.0-windows-x64.zip` 및 외부 `SHA256SUMS.txt`를 생성했다 (`.onnx`/`.dll`/`.ttf`/`.tif*` 제외 검사 통과).
   - ZIP 해시 일치 확인: `e43e8b54fea3539e33be95f697722c06b75fd61a5d82f0bf011ae04262652cb3  fastocr-v0.1.0-windows-x64.zip`.
3. **패키징된 릴리스 바이너리 종단간 실행**:
   - `fastocr.exe --help`, `fastocr-gui.exe --help` 모두 exit 0.
   - 패키징된 `fastocr.exe run`으로 `local-samples/bench-5page.tif` 실행: **페이지 5, 항목 106, `Auto` 78, `NeedsReview` 28** (`results.csv` 106행).
4. **오프라인 번들 업데이트 감사 (`fastocr.exe update`)**:
   - `--verify-only`: 8개 파일 전수 `SHA-256` 일치 (exit 0).
   - 신규 설치(`--target`): 8개 파일 정상 복사 (exit 0).
   - 사내 수정 YAML 보존 재설치: 기존 `config/gauge_rules.yaml`의 `# FACTORY-CUSTOM` 수정분을 유지하고 신규 템플릿은 `config/gauge_rules.yaml.new`로 저장 (exit 0).
   - 페이로드 1줄 변조(`README.md`): `SHA-256 mismatch`로 exit 1 거부, 기존 설치 무변경.
   - 매니페스트 미등록 파일(`evil.dll`) 추가: `unlisted file in bundle directory: evil.dll`로 exit 1 거부.

## 구현과 경계

- [오프라인 업데이터](../crates/fastocr-update/src/lib.rs):
  - `parse_manifest`: `<64-hex>  <path>` 형식만 허용하며 `..`·드라이브 문자(`:`)·역슬래시·중복 경로·빈 매니페스트·`SHA256SUMS.txt` 자기 참조를 거부한다.
  - `verify_bundle`: 번들 내 심볼릭 링크를 거부하고, 매니페스트에 없는 추가 파일(`UnlistedBundleFile`)과 누락/해시 불일치를 모두 차단한다.
  - `apply_offline_bundle`: 사전 `verify_bundle` 통과 후에만 백업 디렉터리 기반 트랜잭션(`fs::rename` → `fs::copy`)으로 반영해 실행 중인 Windows 바이너리 교체 및 실패 시 원복을 지원한다.
- [온라인 업데이트 격리 모듈](../crates/fastocr-update/src/online.rs): `#[cfg(feature = "online-update")]` 아래에만 컴파일되며 `https://` URL만 허용한다.

## 실행 전 확인과 예상 오류

1. **Windows 파일 쓰기 오류 5**: `CARGO_TARGET_DIR`, `TEMP`, `TMP`를 쓰기 가능한 `$env:CARGO_HOME\fastocr-m0` 하위로 지정한다. `build-dist.ps1 -OutRoot`도 쓰기 가능한 임시 경로로 지정할 수 있다.
2. **변조·미등록 파일 오류**: 번들 내 파일을 1바이트라도 수정하거나 `SHA256SUMS.txt`에 없는 파일을 넣으면 `fastocr update`는 대상 폴더를 건드리지 않고 종료한다.

## 재현

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
$env:CARGO_NET_OFFLINE = 'true'

cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace
cargo +stable clippy --locked -p fastocr-update -p fastocr-cli --features online-update --all-targets -- -D warnings
cargo +stable test --locked -p fastocr-update --features online-update

.\scripts\build-dist.ps1 -Version 0.1.0 -OutRoot (Join-Path $env:TEMP 'm7-dist')
```

## 검증 기록

```text
cargo +stable fmt --all --check                                                          exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings                     exit 0
cargo +stable test --locked --workspace                                                  exit 0 (113 passed: cli 4, gui 2, render 5, rules 11, parse 71, ocr 6+3, preprocess 8, update 3)
cargo +stable clippy --locked -p fastocr-update -p fastocr-cli --features online-update  exit 0
cargo +stable test --locked -p fastocr-update --features online-update                     exit 0 (4 passed)
cargo +stable tree --locked --workspace -e features (air-gap audit)                      OK (zero online-update/auto-download/HTTP/TLS crates)

build-dist.ps1 -Version 0.1.0                                      exit 0 (fastocr-v0.1.0-windows-x64.zip)
packaged fastocr.exe run bench-5page.tif                           exit 0 (페이지 5, 항목 106, Auto 78, 검토필요 28)
packaged fastocr.exe update --verify-only                          exit 0 (8개 파일 일치)
packaged fastocr.exe update --target (fresh + preserve YAML)       exit 0 (.new 저장, 기존 YAML 유지)
packaged fastocr.exe update (tampered README.md / extra evil.dll)  exit 1 (차단)
```

## 의존성과 라이선스

`fastocr-update`는 이미 `Cargo.lock`에 잠긴 `sha2 = "0.10.9"`과 `thiserror = "2"`만 사용하므로 외부 크레이트가 추가되지 않았다. 전체 275개 외부 크레이트 및 로컬 자산/폰트 라이선스는 [THIRD_PARTY_LICENSES.md](../THIRD_PARTY_LICENSES.md)에 기록했다.
