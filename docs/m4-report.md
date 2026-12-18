# M4 · YAML 계측기 규칙 엔진

2026-12-18 · `feat/m4-rules` · Windows x64 MSVC · Rust stable 1.99.1

[config/gauge_rules.yaml](../config/gauge_rules.yaml) 초안 규칙을 로드해 파싱된 치수(`fastocr-parse`)에 계측기(`V.C`, `줄자`, `3차원`, `M.M`, `R.G`, `C.G`)와 검토 상태를 산정하는 `fastocr-rules`를 구현했다. 계측기 이름과 공차·크기 임계값은 코드에 하드코딩하지 않고 YAML 수정만으로 반영된다.

## M2 및 5페이지 벤치마크 적용 결과

1. **M2 멀티페이지 결과 (`local-results/m2-plate-pair.json`, 14개 영역)**:
   - 1쪽 7/7, 2쪽 7/7 **총 14/14 전 항목 `Auto`** 판정.
   - `120.00±0.05` → `V.C`(`ToleranceRule`), `C5` → `C.G`(`KindRule`), `R12` → `R.G`(`KindRule`), `Ø20`/`60.0`/`30.0`/`60.00` → `V.C`(`DefaultGeneralToleranceRule`).
2. **5페이지 106라벨 벤치마크 (`local-results/bench-v6-final.json`, 106개 영역)**:
   - `Auto` 78건, `NeedsReview` 28건.
   - 계측기 분포: `V.C` 46건, `C.G` 17건, 미할당(`None`) 14건(`GeneralTolerance` 5건 + `4-Ø10`·`Ø20H7`·`2×R5`·`재질 SUS304` 등 `Unknown` 9건), `R.G` 12건, `M.M` 9건, `3차원` 8건.
   - 나사 치수(`Thread`, 9건)와 저신뢰도·미지원 수식어(`Unknown`)·일반공차 노트는 모두 `NeedsReview`를 유지했다.

## 구현과 경계

- [규칙 엔진 라이브러리](../crates/fastocr-rules/src/lib.rs):
  - `RuleEngine::from_yaml_str` / `from_yaml_file`(1 MiB 파일 크기 상한)은 순수 Rust YAML 1.2 파서 `serde-saphyr`로 역직렬화한다. `#[serde(deny_unknown_fields)]`, 중복 키 거부(`DuplicateKeyPolicy::Error`), `version == 1`, 중복 `kind_rules` 거부, `Unknown`/`GeneralTolerance`의 `kind_rules` 사용 금지, 빈 계측기명 거부, `tolerance_rules`의 양의 유한 임계값·엄격 오름차순·마지막 `max_plus_minus: null` 포괄 구간 여부를 검증한다.
  - **우선순위**: `kind_rules`(유형 규칙) > `general_tolerance.large_nominal_mm`(개별 공차 없는 대형 치수) > `tolerance_rules`(개별 공차, 페이지 일반공차, 기본 일반공차 순).
  - **공차폭 계산**: 개별·일반공차 반폭 `(upper - lower) * 0.5`를 `1e-9` 부동소수점 여유(`TOLERANCE_EPSILON`)와 함께 상한 비교한다.
  - **페이지 문맥 평가 (`evaluate_page`)**: 페이지 내 유효한 `Kind::GeneralTolerance` 항목이 모두 동일하면 해당 공차를 페이지 기본 일반공차로 적용하고(`PageGeneralToleranceRule`), 서로 다른 일반공차 2종 이상이 공존하면 기본 일반공차로 폴백하면서 `ConflictingGeneralTolerance`로 `NeedsReview`를 남긴다.
  - **보수적 검토 유지**: `fastocr-parse`에서 `NeedsReview`였던 항목은 절대 `Auto`로 강등하지 않으며, 규칙의 `requires_review: true`도 `RuleRequiresReview`로 보존한다.
- [스모크 예제](../crates/fastocr-rules/examples/apply_rules.rs): `apply_rules <gauge_rules.yaml> <m2.json>`은 저장된 OCR JSON을 읽어 각 영역에 `dimension`과 `rule_decision`을 추가해 표준 출력으로 내보낸다. 이미 `rule_decision`이 존재하면 `"already annotated"` 오류로 중단한다.

## 실행 전 확인과 예상 오류

1. **Windows 파일 쓰기 오류 5**: 프로젝트 경로 및 기본 임시 폴더 쓰기 거부 시 `CARGO_TARGET_DIR`, `TEMP`, `TMP`를 쓰기 가능한 `$env:CARGO_HOME\fastocr-m0` 하위로 지정한다.
2. **오프라인 잠금 검사**: `--locked`, `--frozen`, `CARGO_NET_OFFLINE=true`로 실행한다. `Cargo.lock`에 없는 패키지가 필요하면 개발 PC에서 먼저 `cargo fetch`로 캐시와 잠금 파일을 준비한다.
3. **잘못된 YAML 규칙 / 중복 주석**: 알 수 없는 필드, 중복 키, 비오름차순 공차, 마지막 `null` 구간 누락 시 `RuleError`로 즉시 실패한다. `apply_rules`에 이미 `rule_decision`이 붙은 JSON을 다시 입력하면 exit 1로 종료하며 부분 JSON을 출력하지 않는다.

## 재현

```powershell
if (!$env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $HOME '.cargo' }
$stage = Join-Path $env:CARGO_HOME 'fastocr-m0'
$env:CARGO_TARGET_DIR = Join-Path $stage 'target'
$env:TEMP = $env:TMP = Join-Path $stage 'tmp'
$env:CARGO_NET_OFFLINE = 'true'

cargo +stable fmt --all --check
cargo +stable clippy --locked --workspace --all-targets -- -D warnings
cargo +stable test --locked --workspace

$out = cargo +stable run --frozen -q -p fastocr-rules --example apply_rules -- .\config\gauge_rules.yaml .\local-results\m2-plate-pair.json
if ($LASTEXITCODE -ne 0) { throw 'apply_rules failed' }
[System.IO.File]::WriteAllLines((Join-Path $PWD 'local-results\m4-plate-pair.json'), $out, (New-Object System.Text.UTF8Encoding($false)))
```

## 검증 기록

```text
cargo +stable fmt --all --check                                       exit 0
cargo +stable clippy --locked --workspace --all-targets -- -D warnings   exit 0
cargo +stable test --locked --workspace                                exit 0
fastocr-rules        11 integration passed
fastocr-parse        71 integration passed
fastocr-ocr          6 unit + 3 integration passed
fastocr-preprocess   8 integration passed
apply_rules .\config\gauge_rules.yaml .\local-results\m2-plate-pair.json     exit 0 (14/14 Auto)
apply_rules .\config\gauge_rules.yaml .\local-results\bench-v6-final.json      exit 0 (78 Auto / 28 NeedsReview)
apply_rules .\config\gauge_rules.yaml .\local-results\m4-plate-pair.json       exit 1 (Error: already annotated)
```

- [통합 테스트](../crates/fastocr-rules/tests/rules.rs) 11개(초안 YAML 로드, 유형·우선순위·IEEE-754 공차 경계, 대형 치수 vs 페이지/명시 공차, 페이지 일반공차 충돌·일치, `NeedsReview` 보존, YAML-only 변경, 13종 스키마 거부)를 통과했다.
- `cargo +stable tree --locked -p fastocr-rules -e normal`에서 `oar-ocr`, `ort`, `image`, `tiff`, `unsafe-libyaml`이 포함되지 않음을 확인했다.

## 의존성과 라이선스

순수 Rust YAML 파서 `serde-saphyr`와 전이 의존성 11개만 `Cargo.lock`에 추가됐으며 기존 잠금 패키지 버전은 변경되지 않았다. `cargo +stable metadata --locked --filter-platform x86_64-pc-windows-msvc`로 확인한 라이선스 목록이다.

| 패키지 | 버전 | 라이선스 | 구분 |
|---|---|---|---|
| `serde-saphyr` | 3.1.0 | MIT OR Apache-2.0 | 직접 의존성 (`deserialize` feature) |
| `annotate-snippets` | 0.12.18 | MIT OR Apache-2.0 | 전이 의존성 |
| `anstyle` | 1.0.15 | MIT OR Apache-2.0 | 전이 의존성 |
| `arraydeque` | 0.5.1 | MIT/Apache-2.0 | 전이 의존성 |
| `core_detect` | 1.0.0 | MIT/Apache-2.0 | 전이 의존성 |
| `encoding_rs` | 0.8.44 | (Apache-2.0 OR MIT) AND BSD-3-Clause | 전이 의존성 |
| `encoding_rs_io` | 0.1.8 | MIT OR Apache-2.0 | 전이 의존성 |
| `granit-parser` | 3.1.0 | MIT OR Apache-2.0 | 전이 의존성 |
| `multiversion_no_op` | 1.0.0 | Apache-2.0 OR MIT | 전이 의존성 |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 | 전이 의존성 |
| `simdutf8` | 0.1.5 | MIT OR Apache-2.0 | 전이 의존성 |
| `unicode-width` | 0.2.3 | MIT OR Apache-2.0 | 전이 의존성 |
