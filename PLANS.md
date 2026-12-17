## M0 스파이크: 저장소 골격 + oar-ocr 단독 실행 + 샘플 정확도 측정 + 라이선스/ONNX 런타임 확인
- [x] `feat/m0-spike`에 단일 Rust 실행 파일과 로컬 데이터 제외 규칙 구성
- [x] 합성 TIFF 한 장의 텍스트, 좌표, 검출·인식 신뢰도를 `local-results/plate.json`에 저장
- [x] 정답 7개와 비교하고 [M0 보고서](docs/m0-report.md)에 라이선스, 런타임, 검사 결과 기록

2026-12-17 · M0 완료. 검출 7/7, 추가 검출 0, 원문 일치 6/7. `Ø20`을 `020`으로 읽음. 실제 도면 정확도는 미측정. 재현 절차는 [README](README.md) 참조.

## M1 workspace + CI(fmt/clippy/test) + preprocess(TIFF)
## M2 fastocr-ocr: OcrEngine 트레이트, 오프라인 모델 로드
## M3 fastocr-parse: 파서 + 테스트 30케이스
## M4 fastocr-rules: YAML 규칙 엔진
## M5 fastocr-render + CSV + CLI 통합
## M6 fastocr-gui (확인/수정)
## M7 dist 릴리스 + 오프라인 업데이트 번들 + CHANGELOG
