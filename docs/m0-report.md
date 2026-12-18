# M0 · 도면 한 장에서 oar-ocr 검증

2026-12-17 · `feat/m0-spike` · Windows x64 CPU · Rust stable 1.99.1 MSVC

**치수 7곳을 모두 검출했고 6곳의 문자열이 정확히 일치했다.** 지름 기호가 숫자 0으로 바뀐 항목의 인식 신뢰도도 98.14%였다. 신뢰도만으로 지름 표기의 정확성을 판단하기 어렵다. [재현 절차](../README.md)

## 측정 방법과 결과

- 입력은 사용자가 승인한 합성 도면 `local-samples/plate.tiff` 한 장이다. 1600 × 1040 px, 300 dpi, 단일 페이지이며 시스템 Malgun Gothic으로 작성했다. 원본 SHA-256은 `6b3d77b7fafa51b116e09d45476160bf9ad734c5fa9717badd35f8d37a51a7e8`이다.
- [생성 스크립트](../scripts/new-m0-sample.ps1)는 OCR 전에 정답 문자열과 글자 중심을 `plate.truth.json`에 저장한다. [실행 파일](../src/main.rs)은 TIFF만 입력받아 `predict_with_rows`로 검출과 인식을 수행한다. 결과를 보정하지 않았다.
- `local-results/plate.json`의 좌표는 원본 왼쪽 위가 원점이고 오른쪽이 +x, 아래가 +y인 픽셀 단위다. 각 영역은 꼭짓점 4개와 검출·인식 점수를 각각 보존한다. 아래 표는 좌상단과 우하단만 표시한다.
- [채점 스크립트](../scripts/measure-m0.ps1)는 정답 순서대로 미사용 검출 중 네 꼭짓점의 평균이 정답 중심에서 40px 이내인 가장 가까운 영역을 대응시킨다. 문자열은 대소문자, 기호, 자릿수를 그대로 비교한다.

| 정답 | OCR 원문 | 좌상단 → 우하단 (px) | 검출 신뢰도 | 인식 신뢰도 |
|---|---|---|---:|---:|
| 120.00±0.05 | 120.00±0.05 | (652,72) → (908,131) | 0.9865 | 0.9999 |
| C5 | C5 | (128,162) → (205,233) | 0.8329 | 0.9840 |
| R12 | R12 | (1337,159) → (1443,234) | 0.9019 | 0.9954 |
| Ø20 | **020** | (722,332) → (836,402) | 0.9024 | 0.9814 |
| 60.0 | 60.0 | (1385,486) → (1497,559) | 0.9240 | 0.9983 |
| 30.0 | 30.0 | (363,851) → (477,925) | 0.9384 | 0.9980 |
| 60.00 | 60.00 | (714,853) → (846,925) | 0.9342 | 0.9988 |

검출 정밀도 7/7, 재현율 7/7, 추가 검출 0건, 문자열 완전 일치율 6/7(85.71%)이다. 사용한 문자 사전 18,383행에 대문자 `Ø`(U+00D8)는 없고 `ø`, `⌀`, `Φ`는 있다. 이 사전으로 `Ø`를 그대로 출력할 수 없다. `020`의 첫 자리를 기계적으로 바꾸면 실제 숫자까지 바뀔 수 있어 원문을 유지했다. 이 한 장으로 실제 스캔 도면, 회전 문자, 한글, 멀티페이지 성능을 추정할 수 없다.

## 라이선스 및 출처

Cargo 항목은 잠금 파일과 `cargo metadata`의 라이선스 필드를 대조했다. 모델은 배포자가 표시한 라이선스와 고정 리비전의 파일 해시를 확인했다.

| 구성요소 | 라이선스 | 확인 근거 |
|---|---|---|
| oar-ocr / oar-ocr-core 0.12.0 | Apache-2.0 | [소스 라이선스](https://github.com/GreatV/oar-ocr/blob/dff5aa4fe8ff8b59dd528985753bc03fcec721d3/LICENSE), [Cargo 설정](https://github.com/GreatV/oar-ocr/blob/dff5aa4fe8ff8b59dd528985753bc03fcec721d3/Cargo.toml) |
| PP-OCRv5 mobile 검출 ONNX | Apache-2.0 | [PaddlePaddle 모델 카드](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/tree/e6f4fa85f00e168c862bc462aebca69eef9b3d3d) |
| PP-OCRv5 mobile 인식 ONNX | Apache-2.0 | [PaddlePaddle 모델 카드](https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx/tree/ed152b8b495f84de93cda5709d768548a9127622) |
| ppocrv5_dict.txt | Apache-2.0 (저장소 기준) | [PaddleOCR 원본](https://github.com/PaddlePaddle/PaddleOCR/blob/a38c087bcb2579f9ccc2068aea02ec893b1c2311/ppocr/utils/dict/ppocrv5_dict.txt), [저장소 LICENSE](https://github.com/PaddlePaddle/PaddleOCR/blob/a38c087bcb2579f9ccc2068aea02ec893b1c2311/LICENSE) |
| ort / ort-sys 2.0.0-rc.15 | MIT OR Apache-2.0 | [Rust 바인딩](https://github.com/pykeio/ort/tree/5c564c58507f35fa4adc387a79fce1016e73956b) |
| ONNX Runtime 1.31.0 Windows x64 CPU | MIT | [Microsoft 배포본](https://github.com/microsoft/onnxruntime/releases/tag/v1.31.0), [LICENSE](https://github.com/microsoft/onnxruntime/blob/v1.31.0/LICENSE), 동봉된 ThirdPartyNotices.txt |
| anyhow 1.0.105 / serde_json 1.0.157 | MIT OR Apache-2.0 | [anyhow](https://crates.io/crates/anyhow/1.0.105), [serde_json](https://crates.io/crates/serde_json/1.0.157) |

초기 확인에 쓴 [oar-ocr v0.3.0 릴리스](https://github.com/GreatV/oar-ocr/releases/tag/v0.3.0)의 같은 이름 계열 ONNX 두 파일은 PaddlePaddle 배포 파일과 해시가 달랐다. 위 결과에는 PaddlePaddle의 고정 리비전 두 개를 사용했다. 사전은 양쪽 SHA-256이 일치했다. [수동 준비 스크립트](../scripts/prepare-m0-assets.ps1)에 모델, 사전, 런타임 ZIP과 DLL의 SHA-256을 고정했다. 이번 실행에서 5개가 모두 일치했고 DLL의 Windows 서명이 유효했다.

재배포를 검토할 때는 [Apache-2.0 제4조](https://www.apache.org/licenses/LICENSE-2.0#redistribution)에 따라 라이선스 사본, 변경 표시와 해당 고지·NOTICE를 확인한다. MIT 저작권·허가문과 런타임의 제3자 고지도 함께 검토한다. 모델, 런타임, 폰트, 도면, 결과 파일은 커밋하지 않았다. 전체 전이 의존성의 재배포 심사는 이번 범위에 포함하지 않았다.

## ONNX Runtime을 언제 받는가

| 단계 | 기본 동작 | 이 스파이크 |
|---|---|---|
| 개발용 자산 준비 | Cargo 의존성은 캐시가 없으면 레지스트리에서 받는다. | 개발 PC에서 `cargo fetch --locked`와 수동 준비 스크립트를 분리 실행한다. 모델과 런타임은 별도 로컬 파일이다. |
| 빌드 | oar-ocr 기본 기능은 `simd`와 `download-binaries`다. 후자는 `ort/download-binaries`와 `ort/tls-native`를 켠다. 미리 공급한 라이브러리나 캐시가 없으면 ort-sys 빌드 중 런타임을 받을 수 있다. | [Cargo.toml](../Cargo.toml)에서 두 크레이트의 기본 기능을 끄고 oar-ocr의 `simd`, ort의 `api-31`과 `load-dynamic`을 선택했다. `ort-sys/disable-linking`으로 빌드 스크립트가 다운로드와 링크 전에 종료한다. |
| 실행 | 모델의 `auto-download`는 별도 기능이며 라이브러리 기본값은 꺼짐이다. | `ort::init_from`으로 로컬 1.31.0 DLL을 로드하고 검출·인식 파일 및 사전을 직접 지정한다. 온라인 업데이트 경로가 없다. |

근거는 [oar-ocr 기능 정의](https://github.com/GreatV/oar-ocr/blob/dff5aa4fe8ff8b59dd528985753bc03fcec721d3/docs/features.md), [ort 기능 정의](https://github.com/pykeio/ort/blob/5c564c58507f35fa4adc387a79fce1016e73956b/Cargo.toml), [ort-sys 빌드 코드](https://github.com/pykeio/ort/blob/5c564c58507f35fa4adc387a79fce1016e73956b/ort-sys/build/main.rs)다. 실제 `cargo tree --frozen -e features`에서 `load-dynamic`과 `disable-linking`이 활성화됐으며 `download-binaries`, `auto-download`, `fetch-models`는 없었다.

[Microsoft의 1.31.0 원격 측정 안내](https://github.com/microsoft/onnxruntime/blob/v1.31.0/docs/Privacy.md#disabling-telemetry)에 따르면 API만으로는 초기화 이벤트까지 막지 못할 수 있다. 처음 합성 도면을 시험할 때는 API만 껐다. 최종 실행 파일은 `ORT_DISABLE_TELEMETRY=1`이 없으면 DLL 로드 전에 중단하며 `with_telemetry(false)`도 설정한다. 값이 0이면 종료하고 1이면 추론하는 것을 확인했다. `--frozen`은 Cargo의 네트워크 사용을 제한한다. 별도의 패킷 캡처나 폐쇄망 인증은 수행하지 않았다.

## 검사 기록

프로젝트 경로에서 Cargo.lock 생성과 rustfmt 쓰기, 기본 임시 경로에서 rustc 쓰기가 Windows 오류 5로 실패했다. 같은 매니페스트로 기존 Cargo 홈 아래에서 잠금 파일을 생성해 저장소에 반영하고 빌드·임시 경로를 분리했다. 시스템 권한과 보안 설정은 변경하지 않았다. stable 툴체인에 빠진 Clippy 구성요소만 추가했다.

```text
cargo fmt --check                     exit 0
cargo clippy -- -D warnings           exit 0
cargo test                            1 passed, 0 failed, 0 ignored
cargo run --frozen --quiet -- .\local-samples\plate.tiff    exit 0
scripts/measure-m0.ps1                matched=7/7 extra=0 exact=6/7
```

단위 테스트는 좌표·점수 구분과 미인식 시 null 보존을 검사한다. 별도 실측은 실제 DLL과 모델로 TIFF를 읽고 저장한 JSON의 크기, 좌표 범위, 두 점수 범위와 원문을 확인했다.
