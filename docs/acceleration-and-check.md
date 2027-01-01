# Windows 검출 가속과 Ocr-Check

## 설치 및 복구

사내 포터블은 압축을 새 폴더에 풀어 MetroMark-AI.exe를 실행한다. 기존 설정과 학습 이력을 덮어쓰지 않는다. GitHub의 배포 ZIP은 기존 정책상 모델·DLL·외부 검증기를 포함하지 않는다. 준비용 PC에서 배포 폴더의 `scripts/prepare-ocr-assets.ps1`을 실행하면 `local-assets` 아래에 해시를 고정한 모델 및 CPU·GPU 라이브러리를 준비한다. 운영 PC로 옮긴 후 프로그램에서 자산을 내려받는 과정은 없다.

문자 영역 검출은 Windows의 DirectML 장치 0을 우선 사용한다. DirectX 12를 지원하고 드라이버가 호환되는 Intel 내장 GPU, AMD, NVIDIA가 대상이다. 이 선택은 장치 등록 및 모델 초기화 성공을 기준으로 하며 매번 속도 경쟁을 하지 않는다. 다중 GPU에서 장치 0이 가장 빠르다는 보장은 없다. 문자 판독·방향 판별·계측기 추천은 CPU가 담당한다.

- 기본 CPU 자산의 검증을 먼저 수행한다. 필수 파일이 손상되면 처리를 중단한다.
- DirectML 두 DLL이 없거나 해시가 다르면 해당 파일을 실행하지 않고 기본 CPU 런타임을 쓴다. GPU 등록 또는 검출 모델 로드가 실패하면 CPU 검출기를 쓴다.
- GPU 검출 호출이 오류를 반환하면 부분 결과를 내보내기 전에 같은 페이지를 CPU로 한 번 재시도한다. 이후 같은 엔진에서는 CPU를 유지한다. CPU 오류는 숨기지 않는다. 네이티브 드라이버가 프로세스를 강제 종료하는 경우까지 복구할 수는 없다.
- 마킹 완료 상태와 CLI 표준 오류의 `fastocr_backend detection=`에 선택한 검출 경로를 표시한다. DirectML 세션도 일부 연산을 CPU로 처리할 수 있다.
- CPU 고정은 PowerShell에서 `$env:FASTOCR_DEVICE='cpu'`를 설정하고 앱을 다시 시작한다. `$env:FASTOCR_DEVICE='auto'`로 되돌린다. 이전 CPU 전용 자산도 동작하며 준비·포터블 스크립트의 `-CpuOnly` 옵션으로 GPU 파일을 제외할 수 있다.

[DirectML 공급자 제약](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html)에 따라 메모리 패턴과 병렬 그래프 실행을 끄고 세션 호출을 직렬화했다. CPU 전용은 ONNX Runtime 1.31.0, GPU 경로는 [DirectML 1.24.4 패키지](https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime.DirectML/1.24.4)와 Microsoft.AI.DirectML 1.15.4를 사용한다. 두 경로의 공통 ORT API는 24다. 프로세스가 사용하는 런타임은 하나다.

## 검사원 사용법

1. 도면 검토 후 Ctrl+S로 내보낸다. 완료 창에서 **Ocr-Check로 결과 검사**를 누른다.
2. 검증기가 포함된 사내 빌드는 동봉된 실행 파일의 SHA-256을 검사한다. 미포함 배포본은 직접 빌드한 신뢰할 수 있는 `metromark_validator.exe`를 선택한다. 도면 폴더의 임의 실행 파일을 자동 검색하지 않는다.
3. **측정값 CSV와 대조**는 UTF-8 CSV의 `페이지,번호,측정값`을 저장한 JSON의 페이지와 항목 id에 연결한다. 번호는 별도의 인쇄 순번과 다를 수 있다.
4. 검사 결과에서 ERROR와 WARN을 확인한다. 오류 발견과 실행 실패를 구분한다. 이 검사는 공차·형식·신뢰도를 확인한다. 그림에서 누락된 치수를 찾거나 계측기 추천의 타당성을 판정하지 않는다. 확정·승인·학습에는 반영하지 않는다.

Rust는 기존 JSON과 CSV를 유지하고 [Ocr-Check](https://github.com/bryangemini2026-ai/Ocr-Check/tree/c08ea31)의 Blood CLI를 별도 프로세스로 실행한다. JSON에는 페이지별 id, 공차, 신뢰도 두 값과 검토 사유가 있어 GUI 검사에 적합하다. CSV는 두 신뢰도의 최솟값을 한 열로 내보낸다. 직접 실행할 때는 종료 코드 0이 통과, 1이 검증 오류, 2가 인수·파일 오류다.

```powershell
.\metromark_validator.exe .\results.json
.\metromark_validator.exe .\results.json --measurements .\measurements.csv
.\metromark_validator.exe .\results.csv --strict
```

## 빌드

Blood 0.0.29와 Clang 16 이상으로 Ocr-Check 저장소에서 `blood build`를 수행한다. 아래 명령은 Rust 저장소에서 실행한다. `-BloodRoot`는 라이선스 파일이 있는 Blood 배포본의 최상위 폴더다. 실행 파일이 바뀌면 해시를 다시 고정하도록 포터블을 재빌드한다.

```powershell
.\scripts\prepare-ocr-assets.ps1
.\scripts\build-portable.ps1 -ValidatorPath 'D:\Ocr-Check\metromark_validator.exe' -BloodRoot 'D:\tools\blood'
```

## 검증 범위

Windows x64, Ryzen 5 1600X, RTX 3070 Ti 기준이다. 동일한 합성 TIFF 19장에 매번 새 CLI를 사용했다. 초기화와 결과 저장을 포함한다. [기존 CPU 측정](ocr-profiling.md)과 비교하면 총 343.54초에서 253.92초로, 검출만 174.85초에서 31.31초로 줄었다. 프로세스 최대 작업 집합 평균은 1,232.54 MiB에서 895.82 MiB로 줄었다. GPU 전용 메모리는 이 수치에 포함하지 않았다.

치수 980/984, 기하공차 3차원 추천 및 검토 표시 139/139, 검토 표시 345건을 유지했다. 이전 기록보다 17장이 빨랐고 LS420과 경사 지지대는 느렸다. 시점과 부하가 달라 다른 PC의 속도 향상을 보장할 수 없다. Intel 실기 성능과 실제 생산 도면 정확도는 미측정이다.

검증기에서 JSON 19개와 CSV 19개 모두 ERROR 0건이었다. JSON의 WARN 177건은 저신뢰 92건과 신뢰도 한쪽 누락 85건이다. CSV에는 저신뢰 92건이 나타났다. 두 파일의 경고를 별개 치수 수로 합산하지 않는다.
