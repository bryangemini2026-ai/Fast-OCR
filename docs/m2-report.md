# M2 · 오프라인 OCR과 멀티페이지 TIFF 검증

2026-12-17 · `feat/m2-ocr` · Windows x64 MSVC · Rust stable 1.99.1

합성 TIFF 한 장의 두 페이지에서 **14곳을 검출했고 11개 문자열이 정확히 일치했다(78.57%)**. 두 번째 페이지는 첫 페이지를 시계 방향으로 90도 돌린 같은 도면이다. 실제 도면의 정확도는 측정하지 않았다.

| 페이지 | 크기·DPI | 검출 | 추가 검출 | 원문 일치 | 오인식과 인식 신뢰도 |
|---|---|---:|---:|---:|---|
| 1 | 1600×1040, 300 | 7/7 | 0 | 6/7 | Ø20 → 020 (98.14%) |
| 2 | 1040×1600, 200 | 7/7 | 0 | 5/7 | Ø20 → 020 (94.35%), C5 → 9 (40.49%) |

[M0 채점 방식](m0-report.md)을 유지했다. 두 번째 페이지는 정답 중심 (x, y)를 (1039 − y, x)로 변환했다. 반경 40px 안에서 검출을 한 번씩만 대응시키고 기호와 소수 자릿수를 포함해 원문을 비교했다. 원본 사전에는 대문자 Ø가 없다. 인식 결과는 그대로 보존했고 치수 해석은 수행하지 않았다.

## 구현과 경계

- [공통 API](../crates/fastocr-ocr/src/lib.rs)의 `OcrEngine::recognize`는 RGB8 이미지 한 장을 받아 `Vec<Region>`을 반환한다. `recognize_tiff`는 `&dyn OcrEngine`과 읽기·탐색 가능한 입력을 받는다. 테스트에서는 대체 구현을 주입한다.
- [OarEngine](../crates/fastocr-ocr/src/oar.rs)에 oar-ocr과 ort 사용을 모았다. M0 단일 이미지 실험과 [M2 검증 예제](../crates/fastocr-ocr/examples/ocr_tiff.rs)가 같은 로더를 사용한다. 런타임 환경은 프로세스에 한 번 설치한다. 같은 프로세스 안에서 다른 DLL 경로로 바꿀 수 없다.
- M1의 `pages`로 한 번에 한 페이지씩 디코딩하고 모델 세션을 재사용한다. 이미지는 다음 페이지로 넘어갈 때 해제하고 결과만 모은다. 빈 페이지도 보존한다. 디코딩과 추론 오류는 구분하고 첫 오류에서 중단한다. 예제는 실패 시 부분 JSON을 출력하지 않는다.
- JSON 최상위는 페이지 배열이다. 각 항목에 `page`(1부터), `width_px`, `height_px`, `dpi`([X, Y] 또는 null), `regions`가 들어간다. 영역별로 `text`, `polygon`(방향 보정된 이미지 좌상단 기준 x·y 픽셀), `detection_confidence`, `recognition_confidence`를 보존한다. 누락된 값은 null이다.

## 오프라인 조건과 예상 오류

1. [M0 자산과 출처](m0-report.md)를 따른다. 개발 PC의 [수동 준비 스크립트](../scripts/prepare-m0-assets.ps1)와 Rust 코드가 [같은 해시 목록](../crates/fastocr-ocr/assets.sha256)을 사용한다. DLL, 두 모델, 사전이 없거나 일치하지 않으면 원본 배포 파일을 확인한다. 모델과 사전은 검증된 바이트에서 읽고 DLL은 정규화한 경로로 동적 로드한다.
2. 실행 전 `ORT_DISABLE_TELEMETRY=1`이 필요하다. 조건을 충족하지 않으면 DLL을 로드하지 않는다. 환경 생성 시 API로도 원격 측정을 끈다.
3. Cargo 캐시가 비어 있으면 개발 PC에서 의존성을 준비한다. Windows 쓰기 오류 5가 재발하면 아래처럼 빌드와 임시 경로를 Cargo 홈 아래에 둔다. 준비된 환경에서 실행 파일은 모델을 받거나 다른 엔진을 선택하지 않는다.
4. 파일이 손상되거나 지원 범위 밖이면 오류의 페이지 번호를 확인한다. TIFF 형식과 크기 제한은 [M1 보고서](m1-report.md)를 참고한다.

## 재현

PowerShell 7에서 저장소 루트를 사용한다. 최초 두 명령은 자산이 없을 때 외부 접속이 허용된 개발 PC에서만 실행한다. 폐쇄망에서는 미리 준비한 Cargo 캐시와 로컬 자산을 사용한다.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
.\scripts\prepare-m0-assets.ps1
```

합성 TIFF가 이미 있으면 생성 단계를 건너뛴다. 아래 생성 스크립트는 기존 도면을 덮어쓰지 않는다.

```powershell
if (!(Test-Path .\local-samples\plate.tiff)) { .\scripts\new-m0-sample.ps1 }
if (!(Test-Path .\local-samples\m1-plate-pair.tif)) { .\scripts\new-m2-sample.ps1 }
```

준비된 환경에서 아래 명령으로 추론하고 채점한다. 마지막 저장 단계는 성공한 경우에만 동일한 이름의 결과 파일을 갱신한다.

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
New-Item -ItemType Directory -Force -Path $env:TEMP, '.\local-results' | Out-Null
$env:CARGO_NET_OFFLINE = 'true'
$env:ORT_DISABLE_TELEMETRY = '1'
$result = cargo run --frozen -q -p fastocr-ocr --example ocr_tiff -- .\local-samples\m1-plate-pair.tif .\local-assets
if ($LASTEXITCODE) { throw 'OCR failed' }
$result | Set-Content -LiteralPath .\local-results\m2-plate-pair.json -Encoding utf8
.\scripts\measure-m0.ps1 -Multipage
```

## 검증 기록

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0
fastocr-ocr          2 unit + 3 integration passed
fastocr-preprocess   8 integration passed
measure-m0.ps1 -Multipage
page 1   matched=7/7 extra=0 exact=6/7
page 2   matched=7/7 extra=0 exact=5/7
```

- [모델 없는 통합 테스트](../crates/fastocr-ocr/tests/document.rs)는 페이지 순서, 빈 페이지와 오류 중단을 검사한다. CI에는 모델과 DLL이 없다. 실제 모델 추론은 로컬에서 별도로 실행했다.
- 합성 TIFF를 다시 생성해 기존 M1 입력과 같은 SHA-256(`6fad6e563ae58d40d2a1f86c81f5d87a329ef6f504bc704cfb3ea811277fedc3`)을 확인했다. M0 단일 이미지 결과는 이전 JSON의 크기·문자열·좌표와 일치했고 점수 차이는 0.00001 이하였다.
- 실제 실행 파일로 원격 측정 설정값 0, 검출 모델 누락, 다른 내용의 검출 파일을 각각 거부하는지 확인했다. `cargo tree --frozen --workspace -e features`에서 `load-dynamic`과 `disable-linking`을 확인했다. `auto-download`, `download-binaries`, `fetch-models`는 비활성이다. 별도 네트워크 패킷 캡처는 수행하지 않았다.
- 기존 의존성의 잠금 버전은 유지했다. SHA-256용 sha2 0.10.9(MIT OR Apache-2.0)를 추가했다. 신규 전이 의존성 중 generic-array 0.14.7은 MIT이며 block-buffer, cpufeatures, crypto-common, digest, typenum은 MIT OR Apache-2.0이다.
