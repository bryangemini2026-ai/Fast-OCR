# SPEC.md
## 입출력
입력: .tif/.tiff(멀티페이지 · 전 픽셀/압축 형식), .pdf(멀티페이지 · 암호 보호 포함), 일반 래스터 이미지(PNG, JPG, BMP, WebP, GIF, ICO, PNM, TGA, HDR, EXR, DDS, FF 등). 출력: 라벨 오버레이 PNG + 검증용 CSV
(페이지, 좌표, 원문, 유형, 공칭값, 공차, 계측기, 신뢰도, 검토상태)

## 계측기 규칙 초안 (config/gauge_rules.yaml, 사내 기준서로 교체 예정)
R → R.G / C(모따기) → C.G / GD&T·각도·복잡윤곽 → 3차원
공차폭 ≤ ±0.03 → M.M / < ±2.0 → V.C / 공통공차 ±2.0 이상(사각 박스 중요치수 제외) → 줄자
우선순위: 유형 규칙 > 사각 박스·개별 공차 규칙 > 공차폭 규칙. GUI에서 수동 변경 가능

## Cargo workspace
- 루트 `m0-spike`는 단일 도면 OCR 실험을 보존한다. `crates/fastocr-preprocess`는 OCR 런타임 없이 TIFF를 읽는 라이브러리다.
- `crates/fastocr-ocr`는 `OcrEngine`과 엔진 공통 결과 형식, 오프라인 `OarEngine`을 제공한다. M2부터 루트와 두 라이브러리가 기본 검사 대상이다.
- `crates/fastocr-parse`는 OCR·이미지 런타임 없이 단일 OCR 영역의 치수 문자열과 신뢰도를 보수적으로 해석하는 라이브러리다. M3부터 기본 검사 대상에 포함된다.
- `crates/fastocr-rules`는 `config/gauge_rules.yaml`을 로드해 해석된 치수에 계측기 후보와 검토 상태를 산정하는 라이브러리다. M4부터 기본 검사 대상에 포함된다.
- `crates/fastocr-render`는 OCR/TIFF 의존성 없이 주석 결과 JSON 모델(`DocumentAnnotation`), 시스템 폰트(`malgun.ttf`) 런타임 로딩, 오버레이 PNG 렌더링, UTF-8 BOM CSV 내보내기를 제공하는 라이브러리다. M5부터 기본 검사 대상에 포함된다.
- `crates/fastocr-cli`는 멀티페이지 TIFF를 페이지별로 스트리밍 OCR→파싱→YAML 규칙 평가→오버레이 PNG·CSV·JSON으로 출력하는 `fastocr` 실행 바이너리다. M5부터 기본 검사 대상에 포함된다.
- `crates/fastocr-gui`는 `eframe`/`egui` 기반 데스크톱 확인·수정 UI(`fastocr-gui`)와 GUI 비의존 세션 로직(`ReviewSession`)을 제공한다. M6부터 기본 검사 대상에 포함된다.
- `crates/fastocr-update`는 오프라인 릴리스 번들의 `SHA256SUMS.txt` 전수 검증과 롤백·설정 보존 업데이트 적용을 제공하며, GitHub Releases 메타데이터 파싱/버전 비교(`release`)는 feature 없이, 온라인 업데이트 코드(`online`: GitHub API 조회·다운로드·적용)는 `--features online-update`일 때만 컴파일된다. M7부터 기본 검사 대상에 포함된다.

## 가정

- 끝자리가 위쪽이나 오른쪽에서 잘린 경사 치수는 마지막 글자가 기존 검출 영역과 일부 겹친다고 가정한다. 재판독한 정수부와 소수점이 기존 표기에 일치하고 뒤에 숫자가 한 자리만 있을 때 보정한다.

- 지름 기호는 숫자 앞에 있고 기울어진 표기도 인접 글자 중심을 따라 읽을 수 있다고 가정한다. 지름 기호의 두 공간이 터졌거나 선과 합쳐지면 판별에 실패할 수 있다. 분리된 세로 소수는 같은 열에 가깝게 붙어 있고 결합한 재판독값이 일치해야 복구한다.

- 세로 치수의 숫자는 아래에서 위로 읽는 도면을 가정한다. 고리 위치와 회전한 원본의 판독이 일치해야 한다. 선 양쪽에 분리된 두 자리 표기와 나사 접미부의 재판독은 검사원 검토 대상이다.

- v1.1.2의 검출 장치 선택에서는 충분히 큰 고신뢰도 사각형에 한해 표본 꼭짓점의 축별 1px 차이를 반올림 오차로 간주한다. 후보 개수, 순서, 크기와 신뢰도 제한은 [자동 선택 기준](docs/acceleration-and-check.md)을 따른다. 최종 출력에는 장치가 계산한 좌표를 그대로 사용한다. 메모리는 Windows 프로세스 최대 작업 집합으로 비교하며 전용 VRAM은 제외한다.
- CPU 최적화 측정은 동일한 로컬 모델과 기준서를 사용한다. CLI를 도면마다 새로 시작한 시간과 프로세스의 최대 작업 집합을 비교한다. GUI에서 모델이 이미 로드된 상태의 응답 시간과는 차이가 있다.
- Windows x64의 DirectML 가속 범위는 문자 검출, 방향 판별, 1차 판독이다. 단계마다 실제 표본을 대조하고 도면 타일 수와 후보 묶음 크기에 따라 장치를 결정한다. GPU 오류가 발생한 단계는 미완료 작업을 CPU로 다시 처리하고 엔진이 유지되는 동안 CPU를 쓴다. 필수 모델과 기본 CPU DLL의 무결성 오류는 중단한다.
- Ocr-Check는 검사원이 내보낸 schema_version 1 문서를 읽는 별도 검증기다. 검사 결과를 승인·학습·계측기 결정에 자동 반영하지 않는다.
- `v0.2.34`부터 사용자 노출 제품명·GUI 타이틀·포터블 실행 파일(`MetroMark-AI.exe`) 및 배포 아카이브(`metromark-ai-v*`)는 `MetroMark AI` 명칭을 사용하며, GitHub 저장소 경로(`bryangemini2026-ai/Fast-OCR`)와 내부 Cargo 크레이트명(`fastocr-*`), 기존 `Fast-OCR.exe` 설치본·`fastocr-v*` 릴리스 에셋에 대한 자가 업데이트 호환은 유지한다.

- 포터블 번들(`MetroMark-AI-Portable-vX.Y.Z-win64*` 및 구 `Fast-OCR-Portable-*`)은 `fastocr-gui.exe` 대신 `MetroMark-AI.exe`(구 `Fast-OCR.exe`)를 사용하므로 `apply_offline_bundle`은 대상 폴더에 해당 실행 파일이 존재할 때 배포 ZIP의 `fastocr-gui.exe`를 그 이름으로 교체하고 시작/설치 시 이전 `.fastocr-update-backup-*` 디렉터리를 정리한다. 기본(방산 에어갭) 빌드 및 `metromark-ai-vX.Y.Z-windows-x64.zip`은 계속 온라인 코드를 포함하지 않으며, `-OnlineUpdate` 빌드만 `online-update` feature 및 `-online.zip` 에셋을 사용한다.

- GUI 인쇄(`Ctrl+P`)는 서드파티 이미지 뷰어 연결과 무관하게 `WIA.CommonDialog.ShowPhotoPrintingWizard` → `Shell.Application::InvokeVerb('print')` → `Start-Process -FilePath -Verb Print` 순으로 Windows 대화상자를 열며 실패 시 UI 오류로 보고한다. 인쇄용 계측기 배율(`print_marking_scale`, 기본 `200%`)은 화면용 배율(`marking_scale`)과 독립적으로 `gui_settings.json`에 저장되며, `badge_outline_only`는 화면·내보내기 PNG·인쇄에 공통 적용된다.

- 기울어진 지름 치수의 복구는 수평으로 돌렸을 때 지름 기호가 숫자 왼쪽에 놓이는 짧은 표기를 대상으로 한다. 양측공차는 ±의 가로획이 분리돼 있고 두 자리 공칭값의 획을 구별할 수 있을 때 재판독한다. 복구 항목은 검사원이 원도면과 대조한다.

- 세로 치수의 검출 영역을 확장할 때는 같은 획이 경계를 가로질러 이어져야 한다. 기호 칸과 공차값 칸이 구획된 한 프레임은 하나의 검사 항목이다. 보정된 치수와 기하공차는 검사원이 검토한다.

- 원본과 스캔본은 동일 형상의 서로 다른 입력이다. 세로 치수는 아래에서 위로 읽고, 표제란의 개정 번호는 단위 열과 같은 행에 배치된 경우에만 그 문맥으로 제외한다. [시험 조건](docs/scan-robustness.md)
- 도면에서 지름 기호는 치수 앞에 위치하며 수직 치수는 아래에서 위로 읽는다. 공차 기호 칸은 수치 칸 왼쪽에 붙어 있다. 형상이 다르거나 흐리면 사람이 원본을 확인한다. 검출 점수가 없는 재판독값은 자동 확정하지 않는다.
- 세로 두 자리 수는 아래에서 위로 읽으며 두 조각과 재인식 결과가 일치할 때만 합친다. 도면마다 방향과 부품표 양식이 다르므로 제외된 영역도 원도면과 대조한다. `raw_text`는 판독에 사용한 값이며, 이번 보정이 적용된 경우 `ocr_source`에 보정 직전 문자열을 남긴다.
- v0.2.24의 단독 6·9 보정은 글자를 가로로는 정방향, 세로로는 아래에서 위로 읽는 도면을 전제로 한다. 뒤집힌 도면과 고리가 끊긴 숫자에서는 원본 대조가 필요하므로 단독 6·9는 개별 검토로 남긴다.
- 기하공차 보조 판정은 소수값 왼쪽에 기호 칸이 붙은 수평 공차 프레임을 대상으로 한다. 기호가 누락돼도 칸의 형태와 잉크를 확인해 검토 대상으로 복구할 수 있다. 공차 종류와 데이텀은 원도와 대조한다. [검증 범위](docs/scan-recovery.md)
- v0.2.19의 승인 단위는 Windows PC에서 확인한 기준서 내용이다. 검사자는 도면 항목을 확정하고 로컬 `FastOCR-Quality` 구성원은 기준서 변경을 승인한다. 관리자가 해당 그룹과 HKLM 승인 키의 권한을 관리한다고 가정한다. 배포 기본본과 기존 승인본은 철회 전까지 사용할 수 있다. [승인과 복구](docs/quality-approval.md)를 참고한다.
- C.G = Chamfer Gauge. 공차 구간은 예시값
- M0는 Windows x64 CPU에서 PP-OCRv5 mobile 검출·인식 모델을 사용한다. 사용자가 승인한 단일 페이지 합성 TIFF로 실행 가능성을 측정한다.
- M0 검출은 정답 중심에서 반경 40px 이내인 가장 가까운 검출 중심을 한 번씩만 대응한다. 인식은 기호·대소문자·소수 자릿수를 포함한 원문 완전 일치로 평가한다. 실제 도면의 합격 기준은 별도다.
- M1은 TIFF의 주 이미지 디렉터리 순서로 1부터 페이지 번호를 매긴다. 첫 오류가 발생하면 페이지 번호와 원인을 반환하고 멈춘다.
- TIFF 방향 태그를 적용한 좌상단이 좌표 원점이다. 색상은 흰 배경의 RGB8로 통일한다. 방향 변환 외에 픽셀 크기를 바꾸거나 기울기를 추정하지 않는다.
- X·Y 해상도는 인치 단위로 환산하고 90도 회전 시 축을 교환한다. 해상도 값이 없거나 단위가 지정되지 않은 비율이면 DPI는 미상으로 둔다. 단위 태그 자체가 없을 때는 TIFF 기본값인 인치를 적용한다.
- M2는 M0의 Windows x64 CPU 자산을 사용한다. 실행 전 원격 측정을 끄고, 지정한 로컬 디렉터리의 검출·인식 ONNX, 문자 사전, 런타임 DLL이 저장소에 고정한 SHA-256과 일치할 때만 로드한다.
- OCR 고도화(`feat/ocr-accuracy-98`) 이후 `OarEngine`은 `pp-ocrv6_small_det.onnx`(타일링 960/192)·`pp-ocrv6_small_rec.onnx`·`ppocrv6_dict.txt`·`pp-lcnet_x1_0_textline_ori.onnx`·`korean_pp-ocrv5_mobile_rec.onnx`·`ppocrv5_korean_dict.txt`·`onnxruntime.dll` 7개 자산의 SHA-256을 검증해 로드한다. 세로/정사각 크롭의 다방향 회전 인식, 종횡비 인지 한글 폴백·픽셀 여백 공백 복원, 정규식 치환이 아닌 픽셀 위상(대각 2구멍+중앙 사선 잉크) 기반 지름 기호 검증을 수행하며, 실제 스캔 도면 정확도는 별도 검증 대상이다.
- 한 문서에 엔진 하나를 재사용한다. M1의 페이지 번호, 픽셀 좌표계, DPI를 유지한다. 검출이 없는 페이지도 빈 배열로 남기고 누락된 원문과 점수는 null로 표현한다. 디코딩이나 추론에 실패하면 해당 페이지 번호와 원인을 반환한다.
- M3는 단일 OCR 영역의 전체 원문을 자동 문자 보정 없이 보수적으로 해석한다. 선행 0이 있는 다자리 정수(`020` 등)는 `Ø`로 추정 변환하지 않고 `AmbiguousLeadingZero`로 `NeedsReview`를 남긴다.
- 검출·인식 신뢰도는 `MIN_CONFIDENCE = 0.80`(이상 통과)을 각각 독립 검사한다. 누락·범위 밖(0 미만 또는 1 초과)·비유한 값은 `InvalidConfidence`다.
- 길이, 지름(`Ø`/`ø`/`⌀`/`∅`/`Φ`/`φ`/`ϕ`), 반지름(`R`), 모따기(`C`, `2×45°`, `C2x45°`), 각도(`°`), 미터 나사(`M`, `M×피치`), GD&T 기호 프레임, 일반공차(`±`, `일반공차`)를 해석한다. 공차는 양의 폭(`lower < upper`)만 허용한다.
- GD&T 프레임과 일반공차는 단일 영역만으로 도면 맥락이 부족하므로 항상 `RequiresContext`로 `NeedsReview`를 남긴다. 미지원 수식어(끼워맞춤 `H7`, 나사 등급 `-6H`, 수량 접두 `2×`, mm 외 단위 등)는 부분 해석하지 않고 `UnsupportedFormat`으로 보류한다.
- 파서 출력은 참고 후보값이며 최종 검사 승인이 아니다.
- GUI 및 CLI 파이프라인은 `fastocr_parse::promote_adjacent_gdt_frames`로 분리 인식된 기하공차 프레임·구멍 하단 GD&T 호칭을 `Kind::GdtFrame`(`3차원`)으로 승격한 뒤 `is_dimension_related`, `detect_notes_zones`(`주기`/`NOTES` 구역 및 하위 표 제외), `fastocr_ocr::is_non_dimension_cad_graphic`(화살표·원형 품번 벌룬·배너 오인식 픽셀 필터), `is_border_position_label`(가장자리 6.8% 위치 번호 제외)로 비치수 텍스트·표제란·주기를 기본 제외한다(페이지 일반공차 문맥은 평가 완료 후 필터링하며 GUI 설정에서 해제 가능). `OarEngine` 한글 폴백은 0°/180° 양방향을 함께 평가해 `단면 L-L` 같은 도면 표기의 180° 숫자 오인식을 방지한다.
- M4의 계측기 이름과 공차·대형 치수·중요치수 기준은 모두 YAML(`config/gauge_rules.yaml`)에서 읽으며 코드에 하드코딩하지 않는다. 길이·지름은 박스 중요치수, 개별 공차, 유형, 대형 치수, 공통공차 순으로 평가한다. 다른 유형에서는 유형 규칙을 우선한다. 보호 대상이 배포 시점의 YAML 전용 표나 해당 유형이 허용하는 계측기를 벗어나면 미배정과 검토 필요로 보류한다.
- 개별 공차가 명시된 치수는 `explicit_tolerance_rules`, 4면 사각 박스로 둘러싸인 중요치수(`fastocr_ocr::is_boxed_critical_dimension`)는 `boxed_tolerance_rules`(생략 시 `explicit_tolerance_rules` 상속)로 평가해 `줄자`를 배제하며, 기본 `tolerance_rules`에서는 `max_plus_minus: 2.0, exclusive: true` 구간으로 `±2.0` 이상 공통공차에만 `줄자`를 적용한다. 캔버스 휠 줌은 기본 노치당 25%(GUI에서 1~50% 조절 및 `gui_settings.json` 기본값 영구 저장 가능, 버튼/키보드는 10% 단위)다.
- 오버레이 PNG(`fastocr-render`)와 GUI 캔버스는 모든 치수 영역 및 기존 배지·지시선 교차를 회피해 계측기 배지를 배치하고 꺾인 CAD 지시선과 앵커 점을 배지 아래 레이어에 그린다.
- 공차폭 규칙은 반폭 `(upper - lower) * 0.5`를 `1e-9` 부동소수점 오차 여유와 함께 상한 비교하며, 규칙 파일의 `tolerance_rules`는 양의 유한 상한의 엄격 오름차순으로 정렬되고 마지막에 `max_plus_minus: null` 포괄 구간을 가져야 한다.
- 초안 규칙에서 `Thread`는 `V.C` 후보를 제시하되 `requires_review: true`로 보류한다. 한 페이지에 서로 다른 일반공차 주석이 공존하면 `ConflictingGeneralTolerance`로 `NeedsReview`를 남기고 기본 일반공차로 폴백한다. 파서 단계의 `NeedsReview` 항목은 규칙 엔진에서도 절대 `Auto`로 강등하지 않는다.
- M5의 오버레이 PNG(`page-0001.png` 등)는 원본 픽셀 해상도(`width_px × height_px`)를 그대로 유지하며, 시스템 `malgun.ttf`를 런타임에 읽기 전용(32 MiB 상한)으로 로드한다. 폰트 바이너리는 저장소에 커밋하거나 바이너리에 내장하지 않는다.
- M5 CSV(`results.csv`)는 한국어 Excel 호환을 위해 UTF-8 BOM을 포함하며 `페이지,좌표,원문,유형,공칭값,공차,계측기,신뢰도,검토상태` 9열을 출력한다. 신뢰도 열은 `min(detection_confidence, recognition_confidence)`를 소수 4자리로 기록하며, 둘 중 하나라도 누락·범위 밖이면 빈 칸으로 남긴다.
- CLI(`fastocr run`)는 `--force`가 없으면 비어 있지 않은 출력 디렉터리를 거부하며, 다중 입력 시 파일 스템 기반 하위 디렉터리(`_2`, `_3` 접미로 중복 회피)로 분리 저장한다. 처리 중 페이지 오류가 발생하면 해당 실행에서 새로 생성한 출력 파일을 정리하고 종료한다.
- M6 GUI(`fastocr-gui`)는 데스크톱 CAD 워크스테이션 배치로 상단 메뉴바(`파일`·`편집`·`보기`·`도구`·`설정`·`도움말`, `인쇄 Ctrl+P` 및 `환경 설정 Ctrl+,` 모달 포함)·상단 표준 도구 모음·하단 상태 표시줄(상태, 고지, 커서 좌표, 페이지·줌), 우측 치수·계측기 도킹 패널(공통공차, 상태 필터, 2열 확대 `표시 계측기` 체크박스·실시간 게이지별 개수 연동 필터, 검색, 표형 치수 목록, 선택 치수 확대 미리보기 및 6열 균일 계측기 버튼, 페이지 썸네일), 중앙 전체 도면 작업 캔버스로 구성된다. 실시간 청크 스트리밍 OCR(`OcrEngine::recognize_streaming`) 기반 스캔 HUD(검출 후보 락온·데이터 테더·실시간 배지 팝인)와 기존 `results.json` 재열기 시 원본 우선 로드를 유지한다.
- 도면 캔버스에서 치수 박스나 계측기 배지를 직접 클릭해 선택할 수 있고, `Ctrl + 클릭` 토글 및 `Ctrl + 드래그` 영역 다중 선택(`Ctrl + Shift + 드래그` 누적 선택)을 지원한다. 또한 `Alt + 드래그`로 지정한 영역에 수동 마킹을 추가할 수 있으며(OCR 엔진 로드 시 `OcrEngine::recognize_crop` 단건 판독 및 YAML 규칙 자동 적용 후 배지 드롭다운 즉시 오픈), 선택된 마킹은 버튼이나 `Delete`/`Backspace` 키 실행 시 팝업 없이 즉시 삭제되며 `Ctrl + Z`로 삭제·수동 추가·계측기 변경·확정 등 편집 이력(최대 64건)을 롤백할 수 있다. (현 GUI 정본: `v0.2.19`)
- 선택된 마킹(단일·다중)은 도면 마킹 배지 클릭/우클릭 시 배지 위치에 직접 열리는 계측기 색상 드롭다운 메뉴, 우측 치수 목록 선택 행 및 편집기의 콤팩트 균일 크기 계측기 선택 버튼(6열 정렬), 또는 계측기 단축키(기본 `R.G=R`, `C.G=C`, `3차원=3`, `V.C=V`, `줄자=J`, `M.M=M`; `환경 설정 → 계측기 단축키`의 `gauge_shortcuts.json`으로 사용자 지정 가능)로 즉시 변경·확정·삭제할 수 있으며, 확정 완료된 항목은 기존 버튼을 숨기고 `되돌리기`(`ReviewSession::unconfirm_item`) 버튼만 표시한다. 오버레이 표시 토글 단축키는 `O`, 인쇄는 `Ctrl + P`, 환경 설정은 `Ctrl + ,`이며 캔버스 박스·지시선·배지와 내보내기 PNG·범례는 계측기별 고유 배경 색상(`fastocr_render::gauge_rgb`)을 사용한다. (현 GUI 정본: `v0.2.19`)
- GUI의 판정 규칙 편집과 학습 제안은 변경 초안만 만든다. 담당자는 변경 전후를 비교하고 승인 사유를 입력한다. 승인 시 현재 Windows 토큰의 그룹과 원본 파일을 다시 확인한 뒤 계정, 시각, 사유와 변경 전후 SHA-256을 PC에 기록한다. GUI와 CLI는 배포본과 이 PC의 승인본만 로드한다. 원본을 바꾸는 승인 작업과 단순 도면 항목 확정은 별개다.
- 오프라인 학습은 기본 꺼짐이다. 이전 이력은 사용하지 않는다. 개별 확정한 일반치수 수정값을 명시적으로 등록할 때만 `config/gauge_learning_v2.json`에 저장한다. 동일 페이지 픽셀·영역의 중복은 한 표로 센다. 최소 3표와 75% 일치 조건을 충족하는 후보가 기준서와 다르면 계측기를 유지하고 검토 표시를 추가한다. 학습 제안은 자동 적용하지 않는다. Ctrl+Z는 도면 편집을 되돌리고 최근 후보 취소는 학습 설정에서 수행한다.
- 사각 박스와 대괄호 치수는 원문과 보호 표시를 보존하고 개별 검토한다. 수동 배정과 일괄 편집에도 같은 보호 기준을 적용한다. 기존 결과를 불러올 때 과거 학습 배정과 보호 기준 위반 항목을 재검토하고, 분리 인식된 기하공차 문맥을 재평가에도 유지한다.
- GUI 일괄 확정(`현재 쪽 Auto 확정` / `전체 Auto 확정`)은 `Auto` 상태 항목만 `Confirmed`로 올리며 `NeedsReview` 항목은 자동 확정하지 않는다. 상단 배너는 `"자동 판정은 참고용이며 최종 확정은 검사 담당자 승인이 필요합니다."`를 항상 표시한다.
- GUI 기본 빌드는 `eframe`의 `glow`·`default_fonts`·`accesskit`·`clipboard`와 `rfd` 기본 기능만 활성화하고 `links`/`wgpu`/HTTP/TLS/웹브라우저 의존성을 포함하지 않으며, 시스템 `malgun.ttf`를 런타임에 읽어 UI 폰트와 내보내기 폰트에 사용한다.
- M7 오프라인 번들 업데이트(`fastocr update --bundle`)는 번들 디렉터리 내 모든 정규 파일을 `SHA256SUMS.txt`와 대조해 누락·미등록 파일·체크섬 불일치·경로 이탈(`..`/심볼릭 링크/드라이브 문자)이 있으면 대상 디렉터리를 수정하지 않고 중단한다.
- 인앱 업데이트 확인(`fastocr-gui` 우측 상단 버전/배지·팝업)은 GitHub Releases `/releases/latest`의 `tag_name`을 `env!("CARGO_PKG_VERSION")`과 semver로 비교한다. 기본(에어갭) 빌드에서 팝업은 버전 표시만 하고 `online-update` 비활성(Disabled) 상태를 안내하며, 온라인 확인·다운로드·적용·브라우저 열기는 `fastocr-gui`의 `online-update` feature(비기본, `fastocr-update/online-update` 전달)를 켜서 빌드할 때만 컴파일된다. 온라인 전송은 추가 HTTP/TLS 크레이트 없이 OS 기본 `curl`(Windows `curl.exe`, `CREATE_NO_WINDOW`)을 사용한다.
- M7 업데이트 시 대상 디렉터리에 `config/gauge_rules.yaml`이 이미 존재하고 `--overwrite-config`가 없으면 기존 사내 규칙 파일을 유지한 채 새 템플릿을 `config/gauge_rules.yaml.new`로 저장한다.
- 기본(`default`) 워크스페이스 빌드에는 `online-update` 및 네트워크 크레이트가 컴파일되지 않으며, 릴리스 ZIP(`dist/fastocr-vX.Y.Z-windows-x64.zip`)은 로컬 OCR 모델·DLL·폰트·도면 파일을 포함하지 않는다.
- 상용 GUI 포터블 실행 파일(`Fast-OCR.exe`)은 release 빌드에서 Windows GUI 서브시스템(`windows_subsystem = "windows"`)으로 컴파일돼 콘솔 창을 띄우지 않으며, 시작 시 `ORT_DISABLE_TELEMETRY`가 비어 있으면 스레드 생성 전 1회 `"1"`로 설정하고 실행 파일 옆 `config/gauge_rules.yaml`과 `assets/`(또는 `local-assets/`)를 자동 탐색한다. 위치 기반 파일 인자 드롭 실행과 창 드래그 앤 드롭(TIFF/PDF/일반 이미지, `.json`, `.yaml`/`.yml`) 및 암호화 PDF 마스킹 입력 창을 지원한다.
- 현장에서 바로 실행할 수 있는 포터블 번들은 `scripts/build-portable.ps1`로 `dist/Fast-OCR-Portable-vX.Y.Z-win64/`에 조립하며, `dist/` 전체는 Git 제외(`/.gitignore`) 상태를 유지한다.
- 입력 전처리(`fastocr-preprocess`)는 매직 바이트 판별로 TIFF(1차 `tiff` 크레이트 + 2차 순수 Rust raw IFD 디코더 `tiff_raw`로 Gray/RGB/RGBA/GrayA/`WhiteIsZero`+알파/`CIELab`/`IccLab`/`ItuLab`/`YCbCr` 서브샘플링/`ColorMap` 팔레트/`TransparencyMask`/CMYK/CMYKA/Multiband, 1·2·4·8·10·12·14·16·32·64비트 및 불균일 비트 깊이, 부호·부동소수점, PlanarConfiguration=2, FillOrder=2, LZW/Deflate/PackBits/JPEG/CCITT 1D·G3·G4, Predictor=2 지원 + 3차 Windows WIC 폴백), 일반 래스터 이미지(`image`[EXR 포함] + WIC 폴백, 알파 채널 흰 배경 `[255, 255, 255]` 합성 및 EXIF 방향 반영), 멀티페이지 PDF(Windows 내장 `Windows.Data.Pdf` WinRT 오프라인 렌더러 및 비-Windows `pdftoppm` 오프라인 폴백, 암호 보호 PDF `--pdf-password`/GUI 입력 지원, 300 DPI 목표 및 최대 8192px/48MP 상한, 추가 외부 크레이트·네트워크 호출 없음)를 모두 흰 배경의 8비트 RGB 이미지로 정규화한다.

## 릴리스
- 태그 vX.Y.Z → CI가 Windows 빌드와 Release 생성(dist)
- 산출물에 SHA256 포함. 오프라인 번들 업데이트 지원

## 완료 기준
- 샘플 5장 CSV 출력, 신뢰도 낮은 항목은 NeedsReview
- 규칙 변경은 YAML 수정만으로 반영
- 자동 판정은 "참고용"이며 최종 확정은 검사 담당자 승인
