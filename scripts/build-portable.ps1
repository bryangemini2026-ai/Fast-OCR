param(
    [string]$Version = '',
    [string]$OutRoot = '.\dist',
    [string]$AssetsDir = '.\local-assets',
    [string]$ValidatorPath = '',
    [string]$BloodRoot = '',
    [switch]$CpuOnly,
    [switch]$SkipBuild,
    [switch]$WithoutAssets,
    [switch]$OnlineUpdate
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoText = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw -Encoding UTF8
    if ($cargoText -match '(?ms)\[workspace\.package\][^\[]*?^\s*version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw 'Failed to detect workspace version from Cargo.toml'
    }
}
$Version = $Version.TrimStart('v')
if ([string]::IsNullOrWhiteSpace($Version)) {
    throw 'Version must not be empty'
}

Push-Location $repoRoot
$oldDigest = $env:FASTOCR_VALIDATOR_SHA256
try {
    $env:FASTOCR_VALIDATOR_SHA256 = $null
    if ($ValidatorPath) {
        if ($SkipBuild) { throw 'Validator pinning requires a fresh GUI build.' }
        if (-not $BloodRoot) { throw 'Provide -BloodRoot for the Blood license and notices.' }
        $env:FASTOCR_VALIDATOR_SHA256 = (Get-FileHash -LiteralPath $ValidatorPath -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    if (-not $SkipBuild) {
        $env:CARGO_NET_OFFLINE = 'true'
        $buildArgs = @(
            '+stable', 'build', '--release', '--frozen',
            '-p', 'fastocr-cli', '--bin', 'fastocr',
            '-p', 'fastocr-gui', '--bin', 'fastocr-gui'
        )
        if ($OnlineUpdate) {
            $buildArgs += @('--features', 'online-update')
        }
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) {
            throw "Release build failed with exit code $LASTEXITCODE"
        }
    }

    $targetBase = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot 'target' }
    $releaseDir = Join-Path $targetBase 'release'
    $cliExe = Join-Path $releaseDir 'fastocr.exe'
    $guiExe = Join-Path $releaseDir 'fastocr-gui.exe'
    if (-not (Test-Path -LiteralPath $cliExe)) { throw "Missing release binary: $cliExe" }
    if (-not (Test-Path -LiteralPath $guiExe)) { throw "Missing release binary: $guiExe" }

    New-Item -ItemType Directory -Force -Path $OutRoot | Out-Null
    $resolvedOut = (Resolve-Path -LiteralPath $OutRoot).Path

    $bundleSuffix = if ($OnlineUpdate) { '-online' } else { '' }
    $bundleName = "MetroMark-AI-Portable-v$Version-win64$bundleSuffix"
    $bundleDir = Join-Path $resolvedOut $bundleName
    $zipName = "$bundleName.zip"
    $zipPath = Join-Path $resolvedOut $zipName

    if (Test-Path -LiteralPath $bundleDir) { Remove-Item -LiteralPath $bundleDir -Recurse -Force }
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }

    New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'config') | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'logs') | Out-Null

    Copy-Item -LiteralPath $guiExe -Destination (Join-Path $bundleDir 'MetroMark-AI.exe') -Force
    if ($ValidatorPath) {
        Copy-Item -LiteralPath $ValidatorPath -Destination (Join-Path $bundleDir 'metromark_validator.exe') -Force
        foreach ($name in 'LICENSE','THIRD-PARTY-NOTICES.md','UNICODE-LICENSE.txt') {
            Copy-Item -LiteralPath (Join-Path $BloodRoot $name) -Destination (Join-Path $bundleDir "Blood-$name") -Force
        }
        if ((Get-FileHash -LiteralPath (Join-Path $bundleDir 'metromark_validator.exe')).Hash -ne $env:FASTOCR_VALIDATOR_SHA256) {
            throw 'Ocr-Check executable changed during build'
        }
    }
    Copy-Item -LiteralPath $cliExe -Destination (Join-Path $bundleDir 'fastocr.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'config\gauge_rules.yaml') -Destination (Join-Path $bundleDir 'config\gauge_rules.yaml') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'CHANGELOG.md') -Destination (Join-Path $bundleDir 'CHANGELOG.md') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'docs\quality-approval.md') -Destination (Join-Path $bundleDir 'quality-approval.md') -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'docs') | Out-Null
    foreach ($doc in 'acceleration-and-check.md','ocr-profiling.md') {
        Copy-Item -LiteralPath (Join-Path $repoRoot "docs/$doc") -Destination (Join-Path $bundleDir "docs/$doc") -Force
    }
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_LICENSES.md') -Destination (Join-Path $bundleDir 'THIRD_PARTY_LICENSES.md') -Force

    if (-not $WithoutAssets) {
        if (-not (Test-Path -LiteralPath $AssetsDir)) {
            throw "Offline OCR assets folder not found: $AssetsDir (run .\scripts\prepare-ocr-assets.ps1 first or pass -WithoutAssets)"
        }
        $shaSpecPath = Join-Path $repoRoot 'crates\fastocr-ocr\assets.sha256'
        $bundleAssets = Join-Path $bundleDir 'assets'
        New-Item -ItemType Directory -Force -Path $bundleAssets | Out-Null

        foreach ($line in (Get-Content -LiteralPath $shaSpecPath -Encoding UTF8)) {
            if ([string]::IsNullOrWhiteSpace($line) -or $line.StartsWith('#')) { continue }
            $parts = $line -split '  ', 2
            if ($parts.Count -ne 2) { throw "Invalid assets.sha256 line: $line" }
            $expectedSha = $parts[0].Trim().ToLowerInvariant()
            $relAsset = $parts[1].Trim()
            if ($CpuOnly -and $relAsset.StartsWith('directml/')) { continue }
            $srcAsset = Join-Path $AssetsDir ($relAsset -replace '/', '\')
            if (-not (Test-Path -LiteralPath $srcAsset)) {
                throw "Missing OCR asset: $srcAsset"
            }
            $actualSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $srcAsset).Hash.ToLowerInvariant()
            if ($actualSha -ne $expectedSha) {
                throw "SHA-256 mismatch for ${relAsset}: expected $expectedSha, got $actualSha"
            }
            $dstAsset = Join-Path $bundleAssets ($relAsset -replace '/', '\')
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dstAsset) | Out-Null
            Copy-Item -LiteralPath $srcAsset -Destination $dstAsset -Force
        }
        if (-not $CpuOnly) {
            foreach ($id in 'microsoft.ml.onnxruntime.directml','microsoft.ai.directml') {
                foreach ($notice in 'LICENSE','NOTICES') {
                    $rel = "directml/$id.$notice.txt"
                    Copy-Item -LiteralPath (Join-Path $AssetsDir $rel) -Destination (Join-Path $bundleAssets $rel) -Force
                }
            }
        }
    }

    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $modeLabel = if ($OnlineUpdate) { '온라인 업데이트 확인 활성' } else { '오프라인 전용' }
    $updateNote = if ($OnlineUpdate) {
        "- 상단 메뉴바 우측 버전(`v$Version`) / `업데이트` 배지 또는 `도움말 → 업데이트 확인...`에서 GitHub Releases 최신 버전 확인·다운로드·자동 적용(`MetroMark-AI.exe` 직접 교체, `config\gauge_rules.yaml` 보존)을 지원합니다."
    } else {
        '- 방산 에어갭 오프라인 빌드이므로 온라인 업데이트 확인은 비활성화되어 있습니다.'
    }
    $guideText = @"
MetroMark AI Portable v$Version (Windows x64 $modeLabel)
========================================================

1. 바로 실행하기
   - `MetroMark-AI.exe` 를 더블클릭하면 바로 실행됩니다. (설치·인터넷 연결 불필요)
   $updateNote
   - 검출, 방향 판별, 1차 판독은 작업량과 표본 처리 시간에 따라 CPU 또는 DirectML을 선택합니다. 작은 작업과 GPU 오류는 CPU로 처리합니다. CPU만 사용하려면 실행 전에 FASTOCR_DEVICE=cpu 환경 변수를 설정하세요.
   - 내보내기 완료 창의 Ocr-Check 버튼으로 저장한 JSON을 검사합니다. 검증기가 포함되지 않았다면 신뢰하는 metromark_validator.exe를 직접 선택하세요. 측정값 CSV의 머리글은 페이지,번호,측정값입니다.
   - 상단에 메뉴바(`파일`·`편집`·`보기`·`도구`·`설정`·`도움말`)와 도구 모음(`? 도움말` 버튼 포함)이 있고, 중앙에 도면 캔버스(4단계 시작 가이드 포함), 우측에 치수·넘버링·페이지 패널이 배치되어 있습니다.
   - 처음 사용자는 상단 `? 도움말` 버튼 또는 `F1` 키를 눌러 `시작 가이드` / `화면 · 기능 설명` / `계측기 · 상태 안내` / `단축키` 4개 탭으로 구성된 내장 설명서를 언제든 확인할 수 있습니다.
   - TIFF(모든 픽셀 형식/압축: Lab·YCbCr·팔레트·CCITT 팩스 등), 멀티페이지 PDF(암호 보호 시 입력 창 지원), PNG/JPG/BMP/WebP/EXR 등 도면 파일을 열면 먼저 중앙에 도면이 표시되며, 상단 `마킹 시작`(F5) 버튼을 눌러 실시간 마킹을 실행할 수 있습니다.
   - 기존 results.json 파일을 끌어다 놓거나 상단 `파일 → 검토 결과 열기 (.json)...`으로 바로 검토를 이어갈 수도 있습니다.
   - 탐색기에서 도면 파일을 `MetroMark-AI.exe` 아이콘 위로 드래그해도 바로 열립니다.

2. 폴더 구성
   - MetroMark-AI.exe             데스크톱 도면 계측기 검토 GUI
   - fastocr.exe                  배치 처리(`--pdf-password <암호>` 지원) 및 오프라인 업데이트용 CLI
   - config\gauge_rules.yaml      기본 제공 규칙 또는 이 PC에서 품질 담당자가 승인한 규칙
   - quality-approval.md          품질 승인 권한 설정, 이력 관리 및 복구 방법
   - assets\                      오프라인 OCR 모델(PP-OCRv6/v5)·사전·ONNX Runtime DLL
   - logs\                        실행·디코드·OCR·오류/패닉 일별 누적 진단 로그 (`fastocr-YYYY-MM-DD.log`)
   - THIRD_PARTY_LICENSES.md      포함된 오픈소스 라이선스 고지
   - SHA256SUMS.txt               번들 전체 무결성 해시 목록

3. 주요 단축키
   - Ctrl + O          도면(TIFF/PDF/이미지) 열기
   - Ctrl + P          도면 인쇄
   - Ctrl + ,          환경 설정 열기
   - F1                MetroMark AI 사용 가이드 · 도움말 열기 (4탭 상세 안내)
   - F5                계측기 마킹 시작 / 다시 마킹
   - N 또는 Space      다음 검토 필요(NeedsReview) 항목으로 이동
   - Enter             선택한 치수 확정(Confirmed)
   - 위/아래 방향키    치수 목록 이동
   - 좌/우 방향키      도면 페이지 이동
   - F / O / H / T / 0   선택 확대 / 마킹 토글 / 집중 강조 / 배지 원문 표시 / 화면 맞춤
   - Alt + 드래그      도면 영역 지정해 수동 마킹 추가 (단건 OCR)
   - Ctrl + 드래그     도면 영역 다중 선택 (+Shift 추가)
   - Delete / Backspace  선택된 마킹 즉시 삭제 (팝업 없음)
   - Ctrl + Z          마지막 마킹 삭제/수정 되돌리기 (롤백)
   - Ctrl + S          수정된 PNG / CSV / JSON 내보내기
   - 상단 `테두리` 버튼 또는 인쇄 창 옵션으로 계측기 배지 배경 없이 색상 테두리·글자만 표시할 수 있으며, 인쇄 창에서는 인쇄 전용 계측기 표시 크기(기본 200%, 50~500%)를 조절·저장할 수 있습니다.
   - 우측 패널 `표시 계측기` 체크박스로 원하는 계측기만 화면과 목록에 표시할 수 있습니다.
   - 마우스 휠 기본 확대/축소 감도는 25%이며 `설정 → 화면 · 마킹 옵션`에서 기본값을 1~50%로 저장할 수 있습니다.
   - 상단 도구 모음 `선택확대` 또는 `설정 → 화면 · 마킹 옵션`에서 우측 목록 선택 시 자동 확대 배율(25~400%)과 `마킹크기`(50~250%)를 조정·저장할 수 있습니다.
   - 우측 `치수·계측기` 탭 `미인식 마킹 영역`에서 OCR 제외 사각형을 추가해 변·모서리·내부 드래그 및 수치 편집으로 조정하고, 기본 위치로 저장할 수 있습니다.
   - 저장 완료 후 `넘버링`을 선택하거나 우측 `넘버링` 탭으로 이동하면 투명 테두리 빈 칸 변환, 좌/상단 순차 번호 생성, `Shift+클릭` 번호 추가(없음/사각/원형 테두리), 숫자별 개별 색상·그룹 지정, `Ctrl+클릭`/체크박스 다중 선택, 중복(빨간 배경/노란 글자)·중간 빈 숫자 검증 및 PNG/CSV 내보내기를 사용할 수 있습니다.
   - `줄자`는 자동 배정 시 공차 ±2.0 이상 일반 치수에만 적용되지만, 작업자가 직접 선택하면 모든 치수에서 수동 지정·개별 확정할 수 있습니다.
   - 학습은 기본 꺼짐입니다. 설정 → 자가 학습에서 켠 뒤 수정한 일반치수를 개별 확정하고 '확정값을 학습 후보로 등록'을 누릅니다.
   - 3건 이상, 일치율 75% 이상인 후보와 기준서가 다르면 검토 대상으로 표시합니다. 배정값은 그대로 유지됩니다.
   - 사각 박스 중요치수는 하나씩 확인합니다. 보호 기준에 맞지 않는 계측기는 지정할 수 없습니다.
   - 규칙 변경은 설정 → 판정 규칙 → 품질 승인 검토에서 전후 비교와 사유 입력 후 승인합니다.

4. 주의
   - 자동 추천 계측기는 참고용이며, 최종 확정은 검사 담당자 승인을 기준으로 합니다.
   - 한글 표시에는 Windows 기본 맑은 고딕(`C:\Windows\Fonts\malgun.ttf`)을 사용합니다.
"@
    [System.IO.File]::WriteAllText((Join-Path $bundleDir '사용설명서.txt'), $guideText, $utf8NoBom)

    $bundlePrefix = $bundleDir.TrimEnd('\', '/') + '\'
    $bundleFiles = Get-ChildItem -LiteralPath $bundleDir -Recurse -File |
        Sort-Object { $_.FullName.Substring($bundlePrefix.Length).Replace('\', '/') }

    $manifestLines = New-Object System.Collections.Generic.List[string]
    foreach ($file in $bundleFiles) {
        $rel = $file.FullName.Substring($bundlePrefix.Length).Replace('\', '/')
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash.ToLowerInvariant()
        $manifestLines.Add("$hash  $rel")
    }
    [System.IO.File]::WriteAllLines((Join-Path $bundleDir 'SHA256SUMS.txt'), $manifestLines, $utf8NoBom)

    Compress-Archive -LiteralPath $bundleDir -DestinationPath $zipPath -Force
    $zipHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zipPath).Hash.ToLowerInvariant()
    $zipSumPath = Join-Path $resolvedOut "$bundleName.sha256.txt"
    [System.IO.File]::WriteAllLines($zipSumPath, @("$zipHash  $zipName"), $utf8NoBom)

    Write-Host "Portable Dir: $bundleDir"
    Write-Host "Portable Zip: $zipPath"
    Write-Host "Zip SHA256:   $zipHash"
} finally {
    $env:FASTOCR_VALIDATOR_SHA256 = $oldDigest
    Pop-Location
}
