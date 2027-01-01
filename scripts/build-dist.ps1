param(
    [string]$Version = '',
    [string]$OutRoot = '.\dist',
    [switch]$SkipBuild,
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
try {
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
    $bundleName = "metromark-ai-v$Version-windows-x64$bundleSuffix"
    $bundleDir = Join-Path $resolvedOut $bundleName
    $zipName = "$bundleName.zip"
    $zipPath = Join-Path $resolvedOut $zipName

    if (Test-Path -LiteralPath $bundleDir) { Remove-Item -LiteralPath $bundleDir -Recurse -Force }
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }

    New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'config') | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'scripts') | Out-Null

    Copy-Item -LiteralPath $cliExe -Destination (Join-Path $bundleDir 'fastocr.exe') -Force
    Copy-Item -LiteralPath $guiExe -Destination (Join-Path $bundleDir 'fastocr-gui.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'config\gauge_rules.yaml') -Destination (Join-Path $bundleDir 'config\gauge_rules.yaml') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'crates\fastocr-ocr\assets.sha256') -Destination (Join-Path $bundleDir 'assets.sha256') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'scripts\prepare-ocr-assets.ps1') -Destination (Join-Path $bundleDir 'scripts\prepare-ocr-assets.ps1') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'README.md') -Destination (Join-Path $bundleDir 'README.md') -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $bundleDir 'docs') | Out-Null
    foreach ($doc in 'acceleration-and-check.md','ocr-profiling.md') {
        Copy-Item -LiteralPath (Join-Path $repoRoot "docs/$doc") -Destination (Join-Path $bundleDir "docs/$doc") -Force
    }
    Copy-Item -LiteralPath (Join-Path $repoRoot 'CHANGELOG.md') -Destination (Join-Path $bundleDir 'CHANGELOG.md') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_LICENSES.md') -Destination (Join-Path $bundleDir 'THIRD_PARTY_LICENSES.md') -Force

    $forbidden = Get-ChildItem -LiteralPath $bundleDir -Recurse -File | Where-Object {
        $_.Extension -in @('.onnx', '.dll', '.ttf', '.tif', '.tiff', '.pem', '.key') -or $_.Name -like '.env*'
    }
    if ($forbidden) {
        $names = ($forbidden | ForEach-Object { $_.FullName }) -join ', '
        throw "Forbidden file found inside release bundle: $names"
    }

    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $bundlePrefix = $bundleDir.TrimEnd('\', '/') + '\'
    $bundleFiles = Get-ChildItem -LiteralPath $bundleDir -Recurse -File |
        Sort-Object { $_.FullName.Substring($bundlePrefix.Length).Replace('\', '/') }

    $manifestLines = New-Object System.Collections.Generic.List[string]
    foreach ($file in $bundleFiles) {
        $rel = $file.FullName.Substring($bundlePrefix.Length).Replace('\', '/')
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash.ToLowerInvariant()
        $manifestLines.Add("$hash  $rel")
    }
    $bundleManifestPath = Join-Path $bundleDir 'SHA256SUMS.txt'
    [System.IO.File]::WriteAllLines($bundleManifestPath, $manifestLines, $utf8NoBom)

    Compress-Archive -LiteralPath $bundleDir -DestinationPath $zipPath -Force
    $zipHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zipPath).Hash.ToLowerInvariant()
    $rootManifestLines = [string[]]@(
        Get-ChildItem -LiteralPath $resolvedOut -File -Filter "metromark-ai-v$Version-windows-x64*.zip" |
            Sort-Object Name |
            ForEach-Object {
                $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLowerInvariant()
                "$h  $($_.Name)"
            }
    )
    $rootManifestPath = Join-Path $resolvedOut 'SHA256SUMS.txt'
    [System.IO.File]::WriteAllLines($rootManifestPath, $rootManifestLines, $utf8NoBom)

    Write-Host "Bundle: $bundleDir"
    Write-Host "Zip:    $zipPath"
    Write-Host "SHA256: $zipHash"
} finally {
    Pop-Location
}
