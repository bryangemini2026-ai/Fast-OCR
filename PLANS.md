## M0 스파이크: 저장소 골격 + oar-ocr 단독 실행 + 샘플 정확도 측정 + 라이선스/ONNX 런타임 확인
- [x] `feat/m0-spike`에 단일 Rust 실행 파일과 로컬 데이터 제외 규칙 구성
- [x] 합성 TIFF 한 장의 텍스트, 좌표, 검출·인식 신뢰도를 `local-results/plate.json`에 저장
- [x] 정답 7개와 비교하고 [M0 보고서](docs/m0-report.md)에 라이선스, 런타임, 검사 결과 기록

2026-12-17 · M0 완료. 검출 7/7, 추가 검출 0, 원문 일치 6/7. `Ø20`을 `020`으로 읽음. 실제 도면 정확도는 미측정. 재현 절차는 [README](README.md) 참조.

## M1 workspace + CI(fmt/clippy/test) + preprocess(TIFF)
- [x] `m0-spike`와 `fastocr-preprocess`를 기본 워크스페이스 멤버로 구성
- [x] Windows에서 push·PR마다 워크스페이스 전체 형식, Clippy, 테스트를 검사하도록 CI 구성
- [x] TIFF 페이지 순회, RGB8 변환, 방향·DPI 처리, 손상·크기 제한 오류 구현
- [x] 단일·다중 페이지 검증과 [M1 작업 내역 및 재현 절차](docs/m1-report.md) 기록

2026-12-17 · M1 구현 및 로컬 검증 완료. 전처리 8개와 M0 회귀 테스트 1개 통과. 합성 2페이지 TIFF를 PNG로 분리하고 각 페이지의 전체 픽셀이 원본과 일치함을 확인했다.

## M2 fastocr-ocr: OcrEngine 트레이트, 오프라인 모델 로드
- [x] `fastocr-ocr`에 교체 가능한 `OcrEngine`과 공통 결과 형식을 정의하고 oar-ocr 의존성을 격리
- [x] 로컬 모델·문자 사전·DLL 무결성 검사, 원격 측정 차단 설정 확인, 다운로드 없는 추론 구현
- [x] M1의 멀티페이지 TIFF에 엔진 한 개를 재사용하고 페이지별 원문·좌표·신뢰도 검증
- [x] [M2 작업 보고서 및 재현 절차](docs/m2-report.md) 기록

2026-12-17 · M2 구현 및 로컬 검증 완료. 테스트 13개 통과. 합성 2페이지의 치수 14곳을 모두 검출했고 원문 11개가 일치했다. 양쪽의 `Ø20`과 회전본의 `C5`를 오인식했다. 실제 도면은 미검증이다.

## M3 fastocr-parse: 파서 + 테스트 30케이스
## M4 fastocr-rules: YAML 규칙 엔진
## M5 fastocr-render + CSV + CLI 통합
## M6 fastocr-gui (확인/수정)
## M7 dist 릴리스 + 오프라인 업데이트 번들 + CHANGELOG
