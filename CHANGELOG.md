# Changelog

모든 주요 변경 사항은 마일스톤 단위로 기록한다. 자동 계측기 추천은 참고용이며 최종 확정은 검사 담당자 승인을 필요로 한다.

## [0.2.19] - 2026-12-19

- 학습을 기본으로 끄고 구버전 이력을 분리했다. 개별 확정한 수정값만 별도로 등록하며 중복 표를 제외한다. 최소 3표와 75% 일치 조건을 만족해도 배정은 유지한다.
- Windows 로컬 `FastOCR-Quality` 구성원이 변경 전후를 검토하고 승인 사유를 기록해야 기준서가 저장된다. GUI와 CLI 모두 기본 제공본 또는 이 PC에서 승인한 YAML만 판정에 사용한다.
- 박스 중요치수는 개별 검토 대상으로 남기며 개별 공차와 박스 규칙의 줄자 배정을 막는다. 기존 결과를 다시 열 때도 과거 학습 배정과 보호 치수를 확인한다.
- 기존 사내 YAML과 구버전 포터블은 별도로 보관한다. 새 PC에서는 변경 규칙을 다시 승인한다. 자세한 절차는 `quality-approval.md`를 참고한다.

## [0.2.18] - 2026-12-19

### 추가 (Added)
- **사용자 수정 기반 오프라인 자가 학습 루프 (`fastocr-rules`, `fastocr-gui`)**:
  - 사용자가 도면 마킹·우측 목록·편집기·단축키로 계측기를 변경하거나 `자동 복원`으로 되돌릴 때마다 도면 파일명·좌표를 배제한 특징 이력을 `config/gauge_learning.json`에 자동 축적한다(`Ctrl+Z` 실행 취소 시 직전 학습 샘플도 함께 롤백).
  - 동일 원문(`ExactText` 1회 즉시 학습) + 유사 특징(`FineFeature` / `CoarseFeature`: 치수 유형·개별/일반 공차 구간·공칭 구간·사각박스 여부, 최신 수정 가중치 감쇠 적용)을 다음 마킹 실행(`recognize_page_streaming_with_learning`), `Alt+드래그` 단건 추가, 규칙/공통공차 재적용(`reload_rules_with_learning`)에 자동 반영하며 기존 `NeedsReview` 판정은 완화하지 않는다.
  - `환경 설정 → 자가 학습` 탭에서 학습 활성화/감도(최소 누적 횟수·최소 일관성) 조절, 학습된 패턴 목록 조회·개별 삭제·초기화, 반복 수정이 쌓인 `KindRule`의 1클릭 **YAML 규칙 영구 개선 제안** 반영을 지원하며, 우측 선택 편집기에 `판정 근거`(`자가 학습 반영` 등)를 표시한다.

## [0.2.17] - 2026-12-19

### 개선 (Changed)
- **우측 `표시 계측기` 필터 UI 확대 및 실시간 계측기별 개수 표시 (`fastocr-gui`)**:
  - `표시 계측기` 영역을 2열 대형 타일·확대 체크박스·`13px` 라벨과 `전체`/`해제` 버튼으로 키워 시인성과 클릭 편의성을 높였다.
  - 각 계측기 타일 오른쪽에 현재 페이지 기준 실시간 개수(`N개`)와 상단 요약(`표시/전체개`)을 표시해 마킹 스캔, 계측기 변경, 단축키, 삭제, `Alt+드래그` 추가, `Ctrl+Z` 되돌리기, 공통공차·YAML 규칙 변경 시 즉시 연동 갱신된다.

## [0.2.16] - 2026-12-19

### 추가 및 개선 (Added & Changed)
- **마우스 휠 줌 감도 기본값 `25%` 상향 및 기본값 저장 설정 (`fastocr-gui`)**:
  - 휠 한 칸당 기본 줌 비율을 `1%` → **`25%`** 로 변경하고 조절 범위를 `1~50%` (프리셋 `1/5/10/25/50%`)로 확장했다.
  - `환경 설정 → 화면 · 마킹`에서 현재 값을 시작 기본값으로 영구 저장(`gui_settings.json`)하거나 `25%` 초기값으로 복원할 수 있다.
- **표시할 계측기 선택 필터 추가 (`fastocr-gui`)**:
  - 우측 치수 패널에 색상별 **`표시 계측기`** 체크박스 바(`R.G`, `C.G`, `3차원`, `V.C`, `줄자`, `M.M`, `미할당` 및 `전체`/`해제`)를 추가해, 체크된 계측기만 도면 캔버스(박스·지시선·배지·선택/호버)와 우측 치수 목록에 표시한다(원본 세션·내보내기 데이터는 보존).
- **설정에서 오프라인 OCR 모델 폴더 항목 숨김 (`fastocr-gui`)**:
  - 상단 `설정(S)` 메뉴와 `환경 설정` 창에서 `오프라인 OCR 모델 폴더` UI를 숨기고 내부 자동 탐색은 그대로 유지했다.
- **GUI 판정 규칙 직접 편집기 (`fastocr-rules`, `fastocr-gui`)**:
  - `fastocr-rules`에 `RuleConfig` 왕복 직렬화(`to_config`, `to_yaml_string`, `save_yaml_file`, `default_preset`)를 추가했다.
  - 사용자가 YAML 파일 경로·문법을 몰라도 `환경 설정 → 판정 규칙`에서 치수 유형 규칙(`kind_rules`), 기본 공통공차·대형 치수 기준(`general_tolerance`), 일반/개별/사각 박스 공차 구간(`tolerance_rules`, `explicit_tolerance_rules`, `boxed_tolerance_rules`)을 직접 수정·저장해 `config/gauge_rules.yaml`과 활성 도면에 즉시 연동 반영할 수 있다.

## [0.2.15] - 2026-12-19

### 변경 및 개선 (Changed & Fixed)
- **데스크톱 CAD 워크스테이션 UI 대개편 (`fastocr-gui`)**:
  - **상단 메뉴바 및 표준 도구 모음 추가**: `파일(도면 열기·결과 열기·내보내기·인쇄·끝내기)`, `편집(실행 취소·삭제·선택 해제·일괄 확정)`, `보기(줌·표시 옵션·우측 패널 토글·테마)`, `도구(마킹 시작·규칙·로그)`, `설정(환경 설정·단축키·YAML·모델)`, `도움말(단축키·정보)`을 상단 메뉴바와 1줄 도구 모음에 배치했다.
  - **인쇄 기능 (`Ctrl+P`) 추가**: 현재 페이지 또는 전체 페이지(마킹 포함/원본 선택 가능)를 Windows 시스템 인쇄 대화상자로 전달하거나 고해상도 PNG로 저장할 수 있다.
  - **우측 치수 패널 전환 & 중앙 캔버스 확장**: 공통공차, 상태 필터(전체/검토/자동/확정), 검색, 치수 목록, 선택 항목·확대 미리보기 편집기를 우측 도킹 패널로 배치해 중앙/좌측 전체를 도면 작업 캔버스로 넓혔다.
  - **하단 상태 표시줄 & 네이티브 Windows 스타일 정돈**: Windows 11/Visual Studio 계열 중립 팔레트, `3px` 직선형 컨트롤, 헤어라인 구분선, 표형 치수 목록과 전용 `환경 설정`(`Ctrl+,`) 대화상자로 개편해 과장된 카드/장식 요소를 제거했다.

## [0.2.14] - 2026-12-19

### 변경 및 개선 (Changed & Fixed)
- **마킹 삭제 확인 팝업 제거 & `Ctrl+Z` 실행 취소(롤백) 추가 (`fastocr-gui`)**:
  - `Delete`/`Backspace`, 캔버스 배지 메뉴, 좌측 목록·편집기, 다중 선택 카드에서 삭제 시 확인 팝업(`마킹 삭제 확인`) 없이 즉시 삭제되도록 변경했다.
  - `ReviewSession`에 세션 내 실행 취소 스택(최대 64건)을 추가해 삭제·계측기 변경·확정/되돌리기·수동 마킹 추가(`Alt + 드래그`)·메모 수정·자동 복원 작업을 `Ctrl + Z`로 즉시 롤백할 수 있다(텍스트 입력 중에는 입력창 자체 되돌리기 보존).

## [0.2.13] - 2026-12-19

### 변경 및 개선 (Changed & Fixed)
- **`줄자` ±2.0 전용 적용 (`config/gauge_rules.yaml`, `fastocr-rules`)**:
  - `tolerance_rules`에 `exclusive: true` 옵션과 `general_tolerance.large_nominal_mm`/`large_nominal_gauge` 선택(null 허용) 지원을 추가하고, 기본 규칙에서 `large_nominal_mm: 300.0` 자동 줄자 배정을 해제했다.
  - 기본 설정에서 일반공차 `±0.03` 이하는 `M.M`, `±2.0` 미만(`±0.3`, `±0.5`, `±1.0` 등)은 `V.C`, **`±2.0` 이상**일 때만 `줄자`가 적용된다.
- **사각 박스 중요치수 `줄자` 제외 (`fastocr-ocr`, `fastocr-rules`, `fastocr-gui`, `fastocr-cli`)**:
  - 4면 닫힌 사각 테두리로 감싸진 중요치수(`[310.0]`, `[302.0]`, `[268.0]`, `[216.0]`, `[50.0]`, `[49.0]`, `[30.0]`, `[23.0]` 등) 및 `[...]` 표기를 판별하는 `is_boxed_critical_dimension` / `is_bracketed_critical_text`와 YAML `boxed_tolerance_rules`를 추가했다.
  - 초기 OCR 스트리밍, GUI `공통공차 ±2.0` 실시간 재평가, `Alt + 드래그` 수동 마킹, CLI 일괄 처리 모두에서 사각 박스 중요치수는 `줄자`로 바뀌지 않고 `V.C`(또는 정밀 공차 시 `M.M`)로 유지된다.

## [0.2.12] - 2026-12-19

### 개선 및 수정 (Changed & Fixed)
- **좌측 메뉴 확정 시 `되돌리기` 전용 전환 & 계측기 선택 버튼 크기 절반 축소 (`fastocr-gui`)**:
  - `ReviewSession::unconfirm_item`을 추가하고, 좌측 치수 목록·단일 편집기·다중 선택 카드에서 `확정`된 항목은 기존 편집/계측기/삭제/복원 버튼을 모두 숨기고 **`↩ 되돌리기`** 버튼만 표시해 작업 완료 항목을 깔끔하게 구분한다.
  - 좌측 메뉴 계측기 선택 버튼(`render_uniform_gauge_buttons`) 폭·높이를 절반 수준으로 축소(3열 → 6열 콤팩트 동일 크기 정렬)해 목록과 편집기 공간 활용도를 높였다.
- **단면 화살표·단면 표기(`단면 L-L`)·품번 벌룬·단일 `"0"` 오인식 필터링 및 OCR 한글 방향 보정 (`fastocr-ocr`, `fastocr-parse`, `fastocr-gui`, `fastocr-cli`)**:
  - `OarEngine` Phase 3 한글 폴백이 0°와 180° 크롭을 함께 평가하도록 수정해 `단면 L-L` 등이 뒤집혀 `"77"`로 오인식되던 문제를 해결하고, 비치수 키워드에 `"투영"` 추가 및 단일 `"0"`을 제외했다.
  - 픽셀 기하 필터 `is_non_dimension_cad_graphic`을 추가해 단면 지시 화살표(`↓`/`←`), 원형 품번 벌룬(`③`/`⑤`), 과도하게 긴 배너 오인식(`"77"`)을 GUI/CLI 양쪽에서 자동 제외한다.

## [0.2.11] - 2026-12-19

### 개선 및 수정 (Changed & Fixed)
- **기하공차(`GD&T`) → `3차원` 인식 강화 (`fastocr-parse`, `fastocr-gui`, `fastocr-cli`)**:
  - 기하공차 기호가 박스 선으로 인해 탈락되거나 분리된 표기(`Ø0.1M`, `∅0.5M`, `∅0.1A`, `S0.5M`, `00.1`/`00.3`/`00.4`, `(관통 금지)Ø0.1`, `0.05 A`, `|Ø0.1|A|B|`, `// 0.05 A`)를 `Kind::GdtFrame`으로 해석하고 `3차원` 계측기로 자동 매칭.
  - 페이지 단위 `promote_adjacent_gdt_frames`를 추가해 기호 칸(`④`/`申`/`由` 등)과 분리된 인접 공차나 구멍·나사 콜아웃 바로 아래의 서브밀리미터 지름 기하공차(`φ0.3` 등)를 `Kind::GdtFrame`(`3차원`)으로 자동 승격.
- **`주기` 영역 오인식 및 테두리 경계 번호 제외 강화 (`fastocr-parse`, `fastocr-gui`, `fastocr-cli`)**:
  - `주기`/`주석`/`NOTES` 제목 아래 연속된 본문과 하위 표의 순번·수량(`1`, `2`, `1` 등)을 공간적으로 묶어 제외하는 `detect_notes_zones`와 확장된 도면 노트 키워드(`주기`, `용접`, `피막`, `방사선`, `색상`, `리스트`, `거칠기` 등) 적용.
  - 도면 테두리 위치 번호 경계 비율을 `6%` → `6.8%`로 보정해 약간 기울어진 스캔 도면 가장자리 번호까지 제외.
- **계측기별 고유 배경 색상 통일 (`fastocr-render`, `fastocr-gui`)**:
  - `fastocr_render::gauge_rgb` 기준으로 `V.C`(파랑), `M.M`(빨강), `R.G`(초록), `C.G`(황갈), `3차원`(보라), `줄자`(자홍), `미할당`(슬레이트) 색상을 GUI 캔버스(박스·지시선·배지), 좌측 치수 목록 칩, 계측기 선택 버튼, 배지 메뉴 및 내보내기 PNG·범례에 1:1 동일 적용.
- **좌측 메뉴 계측기 드롭다운 → 균일 크기 선택 버튼 (`fastocr-gui`)**:
  - 좌측 목록 내 선택 카드·단일 편집기·다중 편집기의 계측기 드롭다운(`ComboBox`)을 제거하고, 모든 계측기와 `(미할당)`을 3열 동일 너비·높이 버튼(`render_uniform_gauge_buttons`)으로 깔끔하게 정렬.

## [0.2.10] - 2026-12-19

### 추가 (Added)
- **마우스 휠 줌 감도 조절 (`fastocr-gui`)**: 좌측 캔버스 제어 바(1/2/5/10/20% 프리셋 + 1~25% 직접 수치 입력)와 설정 탭 슬라이더를 추가해 휠 한 칸당 확대/축소 비율(기본 1%)을 자유롭게 조절할 수 있도록 지원.
- **`Alt + 드래그/드랍` 수동 마킹 및 단건 OCR 자동 판독 (`fastocr-gui`, `fastocr-ocr`)**:
  - `OcrEngine::recognize_crop` 및 `OarEngine` 단건 크롭 추론을 추가해 전체 검출을 재실행하지 않고 지정 영역만 즉시 인식(가로·세로/정사각 4방향 포함)할 수 있도록 구현.
  - 우측 도면 캔버스에서 `Alt + 드래그` 후 놓으면 해당 영역에 마킹을 생성(`ReviewSession::add_manual_item_from_bbox`)하고, OCR 엔진이 로드되어 있으면 치수 문자열 파싱 및 YAML 계측기 규칙(사용자 공통공차 포함)을 자동 적용한 뒤 배지 드롭다운 메뉴를 즉시 열어 확인·변경·확정할 수 있다(`Esc`로 드래그 취소).

## [0.2.9] - 2026-12-19

### 변경 및 개선 (Changed)
- **캔버스 마킹 직접 드롭다운 메뉴 (`fastocr-gui`)**: 좌상단 플로팅 선택 바를 제거하고, 우측 도면 위 마킹 배지(`▼` 표시)를 클릭하거나 우클릭하면 해당 배지 위치에 직접 드롭다운 메뉴(`canvas_badge_menu`)가 열려 계측기 변경·확정·삭제를 바로 실행할 수 있도록 개편했다.
- **좌측 선택 마킹 카드 인라인 메뉴 (`fastocr-gui`)**: 좌측 치수 목록에서 선택된 마킹 카드 내부에 계측기 드롭다운(`ComboBox`)·확정·삭제 메뉴를 직접 배치했다.

## [0.2.8] - 2026-12-19

### 수정 (Fixed)
- **GitHub Release CI 액션 해시 수정**: `.github/workflows/release.yml`의 `actions/upload-artifact` v4.6.2 커밋 SHA 오타(`ea165f8d...c747d441` → `ea165f8d...607fa02`)를 수정해 태그 푸시 시 릴리스 빌드가 정상 실행되도록 조치.

## [0.2.7] - 2026-12-19

### 추가 및 개선 (Added & Changed)
- **삭제 확인 팝업 Enter 확정 (`fastocr-gui`)**: `마킹 삭제 확인` 팝업이 열린 상태에서 `Enter` 키를 누르면 즉시 삭제가 확정된다.
- **계측기 단축키 전환 및 사용자 지정 (`fastocr-gui`)**:
  - 마킹 선택 상태에서 단축키(기본 `R.G=R`, `C.G=C`, `3차원=3`, `V.C=V`, `줄자=J`, `M.M=M`)를 누르면 선택된 단일·다중 마킹의 계측기가 즉시 변경된다.
  - `V.C=V`와의 충돌을 피하기 위해 도면 위 마킹 표시 토글 단축키는 `O`로 변경했다(`Ctrl+O` 열기는 기존과 동일).
  - 설정 탭에 `계측기 단축키 설정` 카드를 추가해 계측기별 단축키 재할당·해제·기본값 복원을 지원하며, 설정은 `gauge_shortcuts.json`에 저장된다.
- **우측 캔버스·좌측 편집기 계측기 드롭다운 (`fastocr-gui`)**: 캔버스 상단 선택 액션 바(`canvas_selection_bar`)와 좌측 편집기(단일 및 다중 선택 카드)에 계측기 선택 드롭다운(`ComboBox`)을 추가했다.

## [0.2.6] - 2026-12-19

### 추가 (Added)
- **우측 도면 마킹 선택·다중 선택 및 확인 팝업 삭제 (`fastocr-gui`)**:
  - 우측 도면 캔버스에서 치수 박스나 계측기 배지를 클릭해 바로 선택(`hit_test_screen_markings`), 빈 공간 클릭 시 선택 해제, `Ctrl + 클릭`으로 개별 토글 지원.
  - **`Ctrl + 드래그`** 영역 선택(`Ctrl + Shift + 드래그`는 기존 선택에 추가)으로 여러 마킹을 한 번에 선택(`markings_in_marquee`, `paint_marquee_box`).
  - 선택된 마킹이 있을 때 캔버스 상단 플로팅 액션 바, 좌측 편집기 `삭제` 버튼, 또는 `Delete`/`Backspace` 키로 **삭제 확인 팝업(`마킹 삭제 확인`)** 을 띄워 확인 후 삭제(`ReviewSession::delete_items`). 삭제 항목은 PNG·CSV·JSON 내보내기에서도 제외.

## [0.2.5] - 2026-12-19

### 추가 및 개선 (Added & Changed)
- **실시간 스트리밍 OCR 및 사이버 스캔 HUD (`fastocr-ocr`, `fastocr-gui`)**: `OcrEngine::recognize_streaming`을 도입해 1차 검출 완료 후 8건 청크 단위로 상단→하단 순서로 실시간 판독·규칙 평가 결과를 캔버스와 좌측 목록에 즉시 스트리밍한다. 스캔 오버레이를 미스캔 틴트 해제, 국소 마이크로 그리드, 와이어프레임 타겟 락온 + 레이저 데이터 테더, 3중 볼륨 빔, 상단 중앙 텔레메트리 HUD 바로 개편했다.
- **모든 치수·배지 회피 CAD 지시선 (`fastocr-render`, `fastocr-gui`)**: 내보내기 오버레이와 GUI 캔버스 모두 배지 배치 전 모든 치수 영역(`dim_obstacles`)과 기존 배지·지시선 교차를 회피(방사형 8링 탐색)하고, 꺾인 CAD 콜아웃 지시선·앵커 점을 배지 아래 레이어에 그려 치수/계측기 겹침을 최소화했다.

## [0.2.4] - 2026-12-19

- 프로그램 시작 시 창 최대화.
- 스캔 애니메이션을 사이버 스타일(네온 빔·글로우 트레일·국소 그리드·HUD 코너·SCANNING 표시)로 개편.

## [0.2.3] - 2026-12-19

- 휠 줌 감도 노치당 1% (버튼/키보드는 10% 유지).
- 공통공차 프리셋을 ±0.3/±0.5/±2.0으로 축소, 기본 공통공차 ±0.5 (YAML 및 GUI).
- 도면 테두리(6%)의 위치 표시 숫자/문자(1~2자)는 인식 결과에서 제외 (GUI·CLI, `is_border_position_label`).

## [0.2.2] - 2026-12-19

### 추가 (Added)
- **공통공차 입력 (`fastocr-gui`, `fastocr-rules`)**: 좌측 메뉴 `공통공차` 카드에서 ±mm 직접 입력·프리셋(±0.05~±1.0)·YAML 기본값 복귀를 제공한다. 개별 공차가 없는 치수에 즉시(세션 재평가 포함) 적용되며 확정/수동 항목은 보존한다. 엔진 API: `evaluate_page_with_general_tolerance`.

### 변경 (Changed)
- **개별 공차 치수는 줄자 제외**: YAML `explicit_tolerance_rules`(미지정 시 `tolerance_rules`와 동일)로 개별 공차 치수의 계측기를 결정하며 기본 설정은 `M.M`/`V.C`만 사용한다.
- **휠 줌 10% 단위**: 캔버스 마우스 휠을 이산 이벤트로 처리해 노치당 정확히 10% (10%~800%) 증감하고, `-`/`+` 버튼·키보드도 동일 단위로 통일.

## [0.2.1] - 2026-12-19

### 변경 및 개선 (Changed)
- **비치수 일반 텍스트 제외 (`fastocr-parse`, `fastocr-gui`, `fastocr-cli`)**: `is_dimension_related()` 필터를 도입해 표제란 항목(도면번호·품명·일자·척도·용지규격), 주석 문장, 재질·경도·표면조도 코드, 빈/단일 문자 노이즈를 마킹 목록과 오버레이·CSV·JSON에서 자동 제외한다.
- **설정 옵션 및 진단 로그 확장 (`fastocr-gui`)**: 좌측 설정 탭에 `치수 관련 텍스트만 인식 (일반 글자 제외)` 토글(기본 활성)을 추가하고, 마킹 로그에 `raw -> kept (비치수 제외)` 건수를 기록한다.

## [0.2.0] - 2026-12-18

### 추가 (Added)
- **워크스페이스 버전 단일화**: 루트 `Cargo.toml` `[workspace.package]` 버전(`0.2.0`)을 전 크레이트 및 포터블/릴리스 패키징 스크립트(`build-portable.ps1`, `build-dist.ps1`), GUI 창 제목에 자동 연동.
- **좌측 메뉴 · 우측 작업 캔버스 전면 개편 (`fastocr-gui`)**: 모든 메뉴·필터·페이지 썸네일·확대 미리보기(루페)·설정 탭을 좌측 사이드바에 배치하고, 우측 캔버스에 도면 먼저 열기 → `▶ 계측기 마킹 시작` 2단계 실행·스캔라인·실시간 팝인 마킹 애니메이션 제공.
- **범용 도면 포맷 및 암호화 PDF (`fastocr-preprocess`)**: 순수 Rust raw IFD 디코더(`tiff_raw`)로 Lab/서브샘플 YCbCr/CCITT 팩스/불균일 비트/팔레트 TIFF 확장 지원, EXR 디코딩, `Windows.Data.Pdf` 암호 입력 창/`--pdf-password` 및 `pdftoppm` 오프라인 폴백 지원.
- **영구 진단 로그 (`logs/`) 및 패닉 백트레이스 (`fastocr-gui::logger`)**: 실행파일 옆 `logs/fastocr-YYYY-MM-DD.log` 자동 생성·일별 누적·10 MiB 로테이션·스레드 패닉 백트레이스 캡처, `--logs <DIR>` 옵션 및 설정 탭의 `로그 폴더 열기`/`최근 로그 보기` 뷰어 제공.

### 수정 (Fixed)
- **대용량 CAD 도면 디코딩/GPU 텍스처 한계 (`fastocr-preprocess`, `fastocr-gui`)**: `tiff` 디코더 버퍼·IFD 제한 상향 및 `LimitsExceeded` 발생 시 `tiff_raw`/WIC 폴백 연계, GPU `max_texture_side` 상한에 맞춘 표시용 다운스케일(원본 고해상도 OCR/루페 유지).
- **60 FPS 매 프레임 도면 이미지 전체 복제 제거 (`fastocr-gui`)**: `LoadedPage.raw_image`를 `Arc<RgbImage>`로 전환하고 루페 캐시 미스 시에만 참조해 대형 도면 검토 중 메모리 급증과 UI 프리징 방지, 설정 탭의 매 프레임 YAML·자산 디스크 검사 캐싱.
- **계측기 마킹 작업 스레드 정상 종료 오인식 및 퇴화 박스 크래시 수정 (`fastocr-gui`, `fastocr-ocr`)**: 채널 종료 이벤트(`Finished`/`Failed`) 수신 즉시 드레인을 중단해 정상 종료를 스레드 비정상 종료로 덮어쓰던 버그 수정, 워커 8 MiB 스택+`catch_unwind` 격리, `oar-ocr` 크롭 실패 퇴화 박스 건너뛰기, `batch_p180` 64건 청크 분할 및 후처리 픽셀 상한 가드 적용.

## [0.1.0] - 2026-12-18

### 추가 (Added)
- **M0 · 단일 도면 OCR 스파이크 (`m0-spike`)**: Windows x64 CPU 오프라인 `oar-ocr` 실행 및 합성 도면 측정 기준 수립.
- **M1 · 범용 도면 전처리 (`fastocr-preprocess`)**: 주 디렉터리 순서 순회, 순수 Rust raw IFD 디코더(`tiff_raw`) + Windows WIC 폴백을 통한 TIFF 전 픽셀/색공간/압축 형식(`CIELab`/`IccLab`/`ItuLab`, 서브샘플 `YCbCr`, `WhiteIsZero`+알파, 1/2/4/8/10/12/14/16/32/64비트 및 불균일 비트 깊이, GrayA/Multiband/RGBA16 흰색 합성, CMYK/CMYKA, `ColorMap` 팔레트, `TransparencyMask`, Planar=2, FillOrder=2, LZW/Deflate/PackBits/JPEG/CCITT 1D·G3·G4, Predictor=2), 일반 래스터 이미지(PNG/JPG/BMP/WebP/GIF/ICO/PNM/TGA/HDR/EXR/DDS/FF + WIC 폴백), 멀티페이지 PDF(Windows 내장 `Windows.Data.Pdf` + 비-Windows `pdftoppm` 오프라인 폴백, 암호 보호 PDF `--pdf-password`/GUI 암호 창, 300 DPI 목표·오프라인), EXIF 방향·DPI 처리, 과대·손상 파일 조기 중단.
- **M2 + 98%+ 고도화 · 오프라인 OCR 어댑터 (`fastocr-ocr`)**: `OcrEngine` 트레이트 뒤에 `oar-ocr 0.12.0` + `ort 2.0.0-rc.15` 격리, 7개 로컬 모델/사전/DLL의 SHA-256 검증, `ORT_DISABLE_TELEMETRY=1` 필수 확인, PP-OCRv6 Small 타일링 검출·라인 방향 회전 인식·한국어 폴백·픽셀 위상 지름 기호 검증으로 합성 5페이지 106라벨 104/106(98.11%) 달성.
- **M3 · 보수적 치수 파서 (`fastocr-parse`)**: 자동 문자 보정 없이 길이·지름·반지름·모따기·각도·나사·GD&T·일반공차 파싱, 검출·인식 신뢰도(0.80) 독립 검사 및 검토 사유 분류(테스트 71개).
- **M4 · YAML 계측기 규칙 엔진 (`fastocr-rules`, `config/gauge_rules.yaml`)**: 코드 하드코딩 없이 YAML 우선순위 규칙(`유형 > 대형 일반공차 > 공차폭`) 및 페이지 일반공차 충돌 감지로 `Auto` / `NeedsReview` 판정.
- **M5 · 오버레이 PNG, CSV 및 통합 CLI (`fastocr-render`, `fastocr-cli`)**: 시스템 `malgun.ttf` 런타임 로딩(내장·커밋 금지), 충돌 회피 한글 배지 오버레이 PNG, UTF-8 BOM + 9열(`페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태`) CSV, 검토 세션 JSON(`schema_version = 1`), `--force` 덮어쓰기 보호 및 부분 파일 정리.
- **M6 · 확인/수정 데스크톱 GUI (`fastocr-gui`)**: `eframe`/`egui`(glow) 기반 상용 워크벤치(자체 래스터라이즈 아이콘, 라이트/다크 테마, 시작 대시보드 및 오프라인 준비 상태 3카드, 좌측 페이지 썸네일 필름스트립, 도면 줌/팬/클릭 선택/호버 툴팁/플로팅 HUD, 검색·필터·`다음 검토 항목(N)`·YAML 기반 원클릭 계측기 칩·메모·`Auto` 일괄 확정(`NeedsReview` 자동 확정 금지)·`Confirmed`/수동 수정 보존형 YAML 규칙 재적용·단축키·미저장 종료 확인·PNG/CSV/JSON 재내보내기).
- **포터블 패키징 (`scripts/build-portable.ps1`)**: Windows 탐색기 더블클릭·드래그 앤 드롭 실행을 위한 콘솔 없는 `Fast-OCR.exe`, 인접 `config/gauge_rules.yaml` 및 SHA-256 검증된 `assets/` 자동 탐색, `사용설명서.txt` 및 `SHA256SUMS.txt` 포함 포터블 ZIP 조립.
- **M7 · 배포 패키징 및 오프라인 번들 업데이트 (`fastocr-update`, `scripts/build-dist.ps1`, `.github/workflows/release.yml`)**:
  - `SHA256SUMS.txt` 전수 커버리지·해시 검증 및 기존 `config/gauge_rules.yaml` 보존(`.new` 병행 저장)을 포함한 트랜잭션형 오프라인 번들 업데이트(`fastocr update --bundle`).
  - 기본 빌드 네트워크 코드 비포함 및 `online-update` cargo feature 격리(`#[cfg(feature = "online-update")]`).
  - `vX.Y.Z` 태그 푸시 시 Windows 릴리스 ZIP + `SHA256SUMS.txt` 자동 생성 GitHub Actions 워크플로 및 전체 크레이트 라이선스 목록(`THIRD_PARTY_LICENSES.md`).

### 보안 및 알려진 경계
- 운영 빌드(`default` feature)는 모델 자동 다운로드(`auto-download`/`download-binaries`)와 네트워크 크레이트(`reqwest`/`ureq`/`hyper`/`webbrowser`/`rustls`/`native-tls`)를 포함하지 않는다.
- 현재 정확도와 규칙 검증은 합성 도면(`bench-5page.tif` 106라벨, `m1-plate-pair.tif` 14라벨)과 초안 `config/gauge_rules.yaml` 기준이며, 실제 현장 스캔 도면 및 사내 정식 기준서 검증은 별도다.
