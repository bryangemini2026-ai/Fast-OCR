# OCR 단계별 시간 측정

아래 비교는 v1.0.1 CPU 기준이다. v1.1.0의 자동 선택과 별도 가속 런타임은 [GPU 검출 및 Ocr-Check](acceleration-and-check.md)를 참조한다.

기본값은 꺼짐이다. 아래 예시는 PowerShell에서 오프라인 포터블 폴더로 이동한 뒤 실행한다. 입력 경로를 실제 도면에 맞춘다. 입력마다 비어 있는 별도 출력 폴더가 필요하다.

```powershell
$inputFile = 'D:\samples\drawing.tif'
$out = Join-Path $env:TEMP ("metromark-" + [guid]::NewGuid().ToString('N'))
$previousTiming = $env:FASTOCR_TIMING
$previousTelemetry = $env:ORT_DISABLE_TELEMETRY
try {
    $env:FASTOCR_TIMING = '1'
    $env:ORT_DISABLE_TELEMETRY = '1'
    & .\fastocr.exe run --input $inputFile --assets .\assets --rules .\config\gauge_rules.yaml --output $out 2> "$out.log"
    if ($LASTEXITCODE) { throw "OCR failed. See $out.log" }
    Get-Content "$out.log" | Select-String '^fastocr_us '
} finally {
    $env:FASTOCR_TIMING = $previousTiming
    $env:ORT_DISABLE_TELEMETRY = $previousTelemetry
}
```

표준 오류의 각 측정 행은 `fastocr_us 단계 경과시간` 형식이며 단위는 마이크로초다. 같은 단계가 여러 페이지 또는 인식 묶음에 나타나면 합산한다. 검출 결과가 없는 경우처럼 실행하지 않은 단계는 출력하지 않는다. 측정 행에는 도면 경로와 OCR 문자열을 넣지 않는다. 별도의 오류 메시지에는 경로가 포함될 수 있다.

|단계|측정 범위|
|---|---|
|assets / models|자산 읽기·해시 검증·런타임 설치 / 모델 세션 생성|
|decode|문서 열기 준비와 페이지 디코딩|
|detect / crop|타일 검출·결과 결합 / 영역 자르기·정렬|
|recognize|방향 판별·문자 인식·반대 방향 재시도·한국어 보조 판독|
|refine / recover|표기·지름 보정 / 분리 항목 결합·누락 후보 탐색과 재판독|
|rules|치수 파싱·중요치수 검사·계측기 추천·검사 항목 생성|
|overlay / png / export|마킹 렌더링 / PNG 저장 / CSV·JSON 저장|

프로세스 시작·종료와 폰트·기준서 로드는 별도이므로 전체 경과 시간은 외부에서 잰다. 페이지 간 정리 비용은 다음 단계에 일부 포함된다. GUI는 진행 상태를 표시할 때 인식 묶음 단위로 동작한다. 성능 비교에는 동일한 CLI 실행 방식을 사용한다.

## CPU 설정 및 GPU 검토

검출과 문자 인식은 세션별 연산 내부 스레드 수를 최대 8개, 방향 분류는 최대 4개로 제한한다. 운영체제가 보고하는 가용 병렬도보다 높게 지정하지 않는다. 문자 인식 배치 상한을 16개에서 4개로 낮춰 중간 버퍼의 크기를 줄였다. 모델과 검출 해상도·중첩 폭·신뢰도 임계값은 유지한다. 배치 크기에 따라 부동소수점 끝자리가 달라질 수 있으므로 표기 외에도 검토 상태와 추천 계측기를 대조한다.

기존 Windows 번들의 ONNX Runtime 1.31.0에서 `GetAvailableProviders`가 반환한 목록은 CPU와 Azure다. 프로그램은 로컬 CPU 추론을 사용한다. GPU 시험 시 기존 번들을 보존하고 별도 빌드에서 공급자 등록과 실제 모델 실행 위치를 확인해야 한다. 모델 로드 실패와 CPU 대체 실행을 GPU 성능으로 집계하지 않는다.

- NVIDIA 전용 구성은 [CUDA 실행 공급자](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html)와 호환되는 CUDA·cuDNN 조합이 필요하다.
- Windows 환경의 다른 후보는 [DirectML](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html)이다. 순차 실행과 메모리 패턴 비활성화 설정을 확인한다.
- 어느 경우든 공급자 DLL과 의존 파일을 오프라인으로 준비하고 무결성 검사와 배포 조건을 확인한다. CPU와 같은 입력에서 초기화·전송을 포함한 경과 시간, RAM·VRAM, 치수·계측기·검토 상태를 비교한다.

## 추가 측정

첫 비교에서 처리 시간이 가장 많이 늘어난 두 도면을 개선판부터 한 번씩 더 실행했다. 연결 링크는 기존 14.58초에서 개선 13.94초로, 장공 레일은 15.12초에서 14.49초로 줄었다. 두 사례 모두 실행 순서를 바꾼 뒤 결과가 뒤집혀 개별 도면의 속도 향상을 보장하기 어렵다. 추가 측정은 19장 합계에서 제외했다.

## 측정 결과

Ryzen 5 1600X, Windows x64, 로컬 CPU 추론 기준이다. v1.0.1 태그에 시간 측정만 추가한 판과 개선판을 같은 Rust release 설정으로 빌드했다. 기존 14개 입력과 고난도 5개 입력을 동일 순서로 각각 한 번 처리했다. 프로세스별로 Windows의 PeakWorkingSetSize를 기록했다.

|지표|v1.0.1|개선판|
|---|---:|---:|
|총 시간|343.54초|323.50초|
|도면당 평균|18.08초|17.03초|
|검출 누적|174.85초|168.63초|
|문자 인식 누적|130.19초|115.14초|
|최대 작업 집합 평균|1,232.54 MiB|1,004.84 MiB|
|최대 작업 집합 최댓값|1,709.83 MiB|1,444.29 MiB|
|치수 일치|980/984|980/984|
|기하공차 배정|139/139|139/139|

기존 16장에서 검출이, 3장에서 문자 인식이 가장 길었다. 개선 후 처리 시간이 줄어든 입력은 14개였다. 스캔 단차축, 원본 가이드 포크, 연결 링크, 장공 레일, 경사 지지대에서는 시간이 늘었다. 모든 입력에서 메모리 피크가 낮아졌다. 다른 CPU와 동시 작업 부하에서는 차이가 날 수 있다.

정답 영역과 대조한 치수와 기하공차 1,123개에서 판정 변화는 없었다. 누락 3건과 표기 불일치 1건은 남았다. 기하공차는 3차원 추천과 검토 표시를 기준으로 평가했다. 신뢰도 필드 96개의 값이 달라졌고 절댓값 차이는 최대 0.00000059였다. 나머지 항목 필드와 마킹 PNG는 전후 동일했다. 시험에는 개발에 사용한 합성 도면을 썼다.
