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
2026-12-18 · [OCR 인식률 98%+ 고도화](docs/ocr-accuracy-report.md) 완료 (`feat/ocr-accuracy-98`). PP-OCRv6 Small 타일링 + 라인 방향 분류 + 한국어 폴백 + 픽셀 위상 지름 검증으로 M0 7/7(100%), M2 14/14(100%, `parse_m2` 전 항목 `Parsed`), 5페이지 106라벨 벤치마크 검출 106/106(100%)·원문 일치 104/106(98.11%) 달성. 실도면은 미검증이다.

## M3 fastocr-parse: 파서 + 테스트 30케이스
- [x] `fastocr-parse`에 자동 문자 보정 없는 단일 영역 치수·공차·유형 파서 구현
- [x] 검출·인식 신뢰도(0.80 기준), 선행 0, GD&T·일반공차, 역전·0폭 공차 등 검토 사유 분리
- [x] 정상·경계·거부 케이스 71개 통합 테스트 작성 및 통과
- [x] M2 멀티페이지 JSON 주석 예제(`parse_m2`) 적용 및 [M3 작업 보고서와 재현 절차](docs/m3-report.md) 기록

2026-12-17 · M3 구현 및 로컬 검증 완료. 테스트 71개(전체 워크스페이스 84개) 통과. M2 합성 2페이지 14개 영역에서 정상 치수 11개를 `Parsed`, M2 오인식 3건(`020` 2건, `9` 1건)을 모두 `NeedsReview`로 분류했다. 실제 도면은 미검증이다.
## M4 fastocr-rules: YAML 규칙 엔진
- [x] [계측기 규칙 초안](config/gauge_rules.yaml) 작성 및 코드 하드코딩 제거
- [x] `fastocr-rules`에 스키마 검증(중복 키·알 수 없는 필드·버전·오름차순·포괄 구간) 및 우선순위 평가 구현
- [x] 페이지 일반공차 문맥·충돌 처리 및 `NeedsReview` 비강등 보장
- [x] 통합 테스트 11개 통과, M2(14/14)·5페이지(106건) `apply_rules` 검증 및 [M4 작업 보고서와 재현 절차](docs/m4-report.md) 기록

2026-12-18 · M4 구현 및 로컬 검증 완료. 테스트 11개(전체 워크스페이스 99개) 통과. M2 14개 영역 전부 `Auto` 계측기 매핑 확인, 5페이지 106건에서 78 `Auto` / 28 `NeedsReview` 분류. 사내 정식 기준서 반영 전까지는 초안 YAML을 사용한다.
## M5 fastocr-render + CSV + CLI 통합
- [x] `fastocr-render`에 GUI 공유용 주석 JSON 스키마(`DocumentAnnotation`), `malgun.ttf` 런타임 로더, 충돌 회피 한국어 배지 오버레이 PNG 렌더러 구현
- [x] UTF-8 BOM + 9열(`페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태`) CSV 내보내기 구현 및 테스트 5개 통과
- [x] `fastocr-cli`(`fastocr run`)에 멀티페이지 TIFF 스트리밍 파이프라인, `--force` 덮어쓰기 보호, 오류 시 부분 파일 정리 구현 및 테스트 3개 통과
- [x] 2페이지(14건 전부 `Auto`)·5페이지(106건: `Auto` 78 / `NeedsReview` 28)·YAML 단독 변경·오버레이 PNG 시각 점검 및 [M5 작업 보고서](docs/m5-report.md) 기록

2026-12-18 · M5 구현 및 로컬 검증 완료. 전체 워크스페이스 테스트 107개 통과. `bench-5page.tif` 5페이지(`page-0001.png`~`page-0005.png`, `results.csv` 106행, `results.json`)와 `m1-plate-pair.tif` 2페이지(14행) 종단간 생성 및 `malgun.ttf` 한글 배지 렌더링을 확인했다. 사내 정식 기준서·실도면 검증은 M4와 동일하게 별도다.
## M6 fastocr-gui (확인/수정)
- [x] GUI 비의존 헤드리스 세션(`ReviewSession`) 및 CLI 옵션(`--open`, `--rules`, `--assets`, `--font`) 구현
- [x] `eframe`/`egui`(glow) 데스크톱 UI 구현 (줌/팬, 도면 클릭 선택, 필터, YAML 기반 계측기 드롭다운·직접 입력·메모, `Auto` 일괄 확정, `Confirmed`·수동 수정 보존형 YAML 재적용, PNG/CSV/JSON 재내보내기)
- [x] 런타임 `malgun.ttf` UI/렌더링 로딩 및 네트워크/웹브라우저/wgpu 크레이트 미포함 검증
- [x] 헤드리스 세션 통합 테스트 통과 및 [M6 작업 보고서](docs/m6-report.md) 기록

2026-12-18 · M6 구현 및 로컬 검증 완료. 헤드리스 GUI 세션 테스트(인자 파싱, 히트테스트, 필터, 수동 계측기/메모 편집, `NeedsReview` 비확정 보장, YAML 재적용 보존, PNG/CSV/JSON 왕복 재내보내기) 및 전체 워크스페이스 109개 테스트 통과, `fastocr-gui.exe --help` 및 의존성 보안 감사 확인.
## M7 dist 릴리스 + 오프라인 업데이트 번들 + CHANGELOG
- [x] `fastocr-update` 및 `fastocr update --bundle` 구현 (`SHA256SUMS.txt` 전수 검증, 기존 `config/gauge_rules.yaml` 보존(`.new`), 트랜잭션 롤백, `online-update` 피처 격리)
- [x] [배포 패키징 스크립트](scripts/build-dist.ps1) 및 [Windows 릴리스 워크플로](.github/workflows/release.yml)(`v*.*.*` 태그 자동 Release·SHA256 생성) 구성
- [x] [CHANGELOG](CHANGELOG.md), [서드파티 라이선스](THIRD_PARTY_LICENSES.md)(275개 크레이트 + 모델/런타임/폰트), [M7 작업 보고서](docs/m7-report.md) 작성
- [x] `--release` 번들 실빌드·패키징된 `fastocr.exe` 5페이지 벤치마크(106건: `Auto` 78 / `NeedsReview` 28)·변조/미등록 파일 차단·사내 YAML 보존 검증

2026-12-18 · M7 구현 및 로컬 검증 완료. 전체 워크스페이스 113개 테스트(`online-update` 피처 포함 추가 1개)와 기본 빌드 무네트워크/무자동다운로드 감사를 통과했고, 패키징된 Windows x64 릴리스 번들 종단간 동작을 확인했다.

## v0.2.19 품질 보완
- [x] 기존 학습 이력 분리, 확정 후 개별 등록, 중복 제외, 후보와 실제 계측기 분리
- [x] 품질 담당자 권한과 승인 사유 확인, 변경 전후 해시 기록, GUI와 CLI의 미승인 규칙 차단
- [x] 사각 박스·개별 공차 오배정 방지, 혼합 일괄 수정 거부, 기존 결과 재검토
- [x] [포터블 검증](docs/quality-report.md) 및 [현장 승인·복구 절차](docs/quality-approval.md) 기록
- [ ] 현장 PC에서 지정 품질 담당자 계정으로 승인 후 일반 계정으로 재열기, 실도면 대조

2026-12-19 · 형식 검사, Clippy, 워크스페이스 테스트 203건 통과. ZIP과 폴더 각각 14개 파일을 대조했다. 합성 도면에서 사각 박스와 대괄호 치수가 개별 검토로 남았다. 5페이지 TIFF 105건 중 자동 78건, 검토 필요 27건이다. 현재 PC에서는 권한 거부를, 테스트용 승인 기록으로는 승인 성공과 재로딩을 확인했다.

## v0.2.24 스캔 도면 보완
- [x] 외곽 치수선·사각 테두리 판별과 재인식으로 누락 32개 복구
- [x] 단독 6·9의 고리 위치와 재인식 결과 대조, 개별 검토 적용
- [x] 기하공차 프레임 복구와 기호 중복 마킹 방지, YAML 추천 유지
- [x] [동일 도면 전후 비교](docs/scan-recovery.md), 포터블 ZIP 무결성 및 5페이지 회귀 검사
- [ ] 별도 현장 도면 검증 및 지름 기호·분리 숫자 잔여 사례 확인

2026-12-20 · 합성 도면 일반 치수 243곳에서 누락 32 → 0, 문자열 완전 일치 191 → 225, 단독 6·9 일치 3 → 7, 기하공차 3차원 검토 배정 10 → 15. 형식 검사, Clippy, 워크스페이스 테스트 227건 통과. 압축 해제본에서 5페이지 105건과 미승인 기준서 차단을 확인했다.

