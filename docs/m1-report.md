# M1 · Cargo workspace와 멀티페이지 TIFF 전처리

2026-12-17 · `feat/m1-workspace` · Windows x64 MSVC · Rust stable 1.99.1

## 구현

| 대상 | 변경 내용 |
|---|---|
| [Cargo.toml](../Cargo.toml) | 루트 M0 실험과 전처리 라이브러리가 버전 기준·의존성·잠금 파일을 공유한다. 두 패키지를 기본 검사 대상으로 지정했다. |
| [CI](../.github/workflows/ci.yml) | push와 pull_request에서 Windows stable로 전체 워크스페이스를 검사한다. 저장소 권한은 읽기 전용이고 체크아웃 자격 증명을 남기지 않는다. |
| [전처리 라이브러리](../crates/fastocr-preprocess/src/lib.rs) | `pages(reader)`가 TIFF 헤더를 확인한 뒤 요청한 페이지의 픽셀만 읽는다. `Page`에 1부터 시작하는 번호, 방향 보정된 RGB8 이미지, 적용한 방향, 선택적 X·Y DPI가 들어간다. |
| [내보내기 예제](../crates/fastocr-preprocess/examples/export_pages.rs) | 새 디렉터리에 `page-0001.png`부터 순서대로 저장한다. DPI와 원본 방향은 콘솔에 표시한다. PNG 파일에 DPI 태그를 기록하지 않는다. |
| [테스트](../crates/fastocr-preprocess/tests/pages.rs) | 메모리에서 합성 TIFF를 생성한다. CI는 실제 도면·모델·런타임 DLL 없이 실행된다. |

M0의 단일 이미지 OCR 동작은 유지했다. M1에서는 전처리 결과를 OCR 엔진에 연결하지 않는다. [가정과 좌표 기준](../SPEC.md)은 방향 변환 후의 페이지를 기준으로 한다.

## 처리 범위

- TIFF의 주 디렉터리 체인을 순회한다. 하위 디렉터리의 미리보기는 따로 내보내지 않는다. 첫 오류에 `PageError.page`와 원인을 제공한 뒤 순회를 종료한다. 내보내기 예제에서는 이전에 저장된 정상 페이지가 남는다.
- 정수 회색조 1·2·4·8·16비트, RGB 채널당 8·16비트, RGBA 채널당 8비트를 처리한다. 1·2·4비트는 상위 비트부터 읽고 행의 패딩은 버린다. 알파는 흰색 배경과 합성한다. 평면 분리형 다채널, 부동소수점, CMYK 등 지원 밖의 형식은 오류로 보고한다.
- 방향 태그 1~8의 회전과 반전을 적용한다. 센티미터당 해상도는 2.54를 곱해 DPI로 변환한다. 물리 해상도가 불분명하면 `None`을 반환한다. 재표본화나 임의의 DPI 보정은 하지 않는다.
- 디코더 기본 제한을 유지한다. 압축된 1비트 도면이 RGB8로 확장되는 경우도 고려해 결과 픽셀 버퍼가 페이지당 256 MiB를 넘으면 읽기 전에 중단한다. 이 값은 전체 프로세스 메모리 상한이 아니다.

## 재현 전 확인

Windows PowerShell 7, stable MSVC Rust 1.95 이상, rustfmt, Clippy, Windows SDK와 C++ 빌드 도구가 필요하다. 도구가 없으면 누락된 구성요소를 설치한다. Cargo 캐시가 비어 있으면 외부 접속이 허용된 개발 PC에서 의존성을 먼저 준비한다. 전처리에는 M0 자산 준비 스크립트가 필요 없다.

이 PC에서는 Rust 도구가 프로젝트 및 기본 임시 폴더에 쓸 때 Windows 오류 5가 발생했다. 빌드와 내보내기에 쓰기 가능한 Cargo 홈의 임시 폴더를 사용했다. 잠금 파일은 같은 매니페스트와 기존 잠금 파일로 임시 폴더에서 갱신한 뒤 새 로컬 패키지 한 개만 추가된 것을 확인했다. 보안 설정은 바꾸지 않았다.

### 검사

저장소 루트에서 실행한다. 준비된 캐시가 있으면 첫 번째 블록의 마지막 명령은 생략할 수 있다.

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
cargo fetch --locked --target x86_64-pc-windows-msvc
```

```powershell
$env:CARGO_NET_OFFLINE = 'true'
cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace
```

### 로컬 파일에서 페이지 내보내기

`local-samples`에 준비한 파일 이름을 사용한다. 합성 도면이 없어도 위 테스트가 3페이지 TIFF를 직접 만들어 검증한다. 아래 명령은 실행마다 새 출력 경로를 만든다. 원본과 출력은 커밋하지 않는다.

```powershell
$inputFile = '.\local-samples\m1-plate-pair.tif'
$name = 'm1-' + [guid]::NewGuid().ToString('N')
$out = Join-Path $env:TEMP $name
cargo run --frozen -p fastocr-preprocess --example export_pages -- $inputFile $out
if ($LASTEXITCODE) { throw 'TIFF export failed' }
New-Item -ItemType Directory -Force -Path .\local-results | Out-Null
Copy-Item -LiteralPath $out -Destination (Join-Path '.\local-results' $name) -Recurse
```

## 로컬 검사 기록

```text
cargo +stable fmt --all --check                                    exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings  exit 0
cargo +stable test --locked --workspace                             exit 0
fastocr-preprocess/tests/pages.rs   8 passed, 0 failed, 0 ignored
m0-spike/src/main.rs                1 passed, 0 failed, 0 ignored
```

- 혼합 크기·색상·LZW·방향·DPI, 손상된 마지막 디렉터리, 잘못된 헤더, RGB16 반전과 잘못된 방향, 미지원 중간 페이지, 알파 합성, 저비트 패딩과 흑백 반전, 과대 페이지 거부를 확인했다.
- GDI+로 M0 합성 도면과 90도 회전본을 한 TIFF에 넣었다. 첫 페이지는 1600×1040, 300 dpi이고 두 번째는 1040×1600, 200 dpi다. GDI+로 읽은 원본과 내보낸 PNG를 같은 24비트 픽셀 형식으로 변환해 전체 바이트의 SHA-256을 비교했다. 두 페이지 모두 일치했다. 별도 단일 페이지 TIFF도 일치했다. 기존 출력 폴더를 지정하면 덮어쓰기 전에 중단했다.
- `cargo tree --locked -p fastocr-preprocess -e normal`에서 oar-ocr과 ort-sys가 포함되지 않음을 확인했다. 실제 방산 도면과 멀티페이지 OCR 정확도는 검사하지 않았다.

## 의존성

`cargo metadata`로 확인한 직접 의존성은 tiff 0.11.3(MIT), image 0.25.10, thiserror 2.0.21, 개발용 anyhow 1.0.105(각각 MIT OR Apache-2.0)다. 모두 기존 잠금 파일에 있던 버전이다. PNG 인코더는 전처리 예제와 테스트를 빌드할 때만 해당 라이브러리의 개발 의존성으로 활성화한다.
