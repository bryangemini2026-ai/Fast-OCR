# AGENTS.md — Fast-OCR (Rust)

## 목적
.tiff 도면에서 치수를 읽고, 치수 옆에 계측기(V.C, 줄자, 3차원, M.M, R.G, C.G)를 표시한다.

## 고정 사항 (임의 변경 금지)
- 언어: Rust (stable), Cargo workspace. crate 구성은 SPEC.md 참조
- OCR: oar-ocr을 `OcrEngine` 트레이트 뒤에 격리. 엔진 교체가 가능해야 함
- 설정: 계측기 규칙은 YAML(serde). 코드 하드코딩 금지
- 한글 폰트: 시스템 malgun.ttf 런타임 로드(Malgun Gothic). 폰트 파일을 저장소에 커밋 금지
- 에러: 라이브러리는 thiserror, 바이너리는 anyhow. 운영 코드에 unwrap/expect 금지

## 보안 (방산 환경 전제)
- 운영 빌드는 외부 네트워크 호출 금지: 모델 자동 다운로드 OFF, 온라인 업데이트는 cargo feature `online-update`일 때만 컴파일
- 실제 도면/모델 가중치/토큰/비밀키 커밋 금지. `local-samples/`는 .gitignore
- 새 의존성 추가 시 라이선스를 PR 본문에 기록

## 작업 방식
- 한 번에 PLANS.md의 마일스톤 1개, 브랜치 `feat/<마일스톤>`, PR 단위로 작업
- PR 조건: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` 통과 로그 첨부
- 설치/실행 명령은 실행 전에 예상 오류와 대처법을 먼저 정리
- 막히면 임의 우회(엔진 교체 등) 금지, 원인과 선택지를 보고하고 멈춤
- 가정은 SPEC.md "가정"에 기록