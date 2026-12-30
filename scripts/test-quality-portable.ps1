# Run with PowerShell 7 on a clean Windows x64 portable ZIP and extracted folder.
param(
    [Parameter(Mandatory)][string]$Bundle,
    [string]$Benchmark
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $Bundle).Path
$cli = Join-Path $root 'fastocr.exe'
$rules = Join-Path $root 'config\gauge_rules.yaml'
$assets = Join-Path $root 'assets'
$work = Join-Path ([IO.Path]::GetTempPath()) ("fastocr-quality-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
Write-Output "Test output $work"
$sum = (Get-Content -LiteralPath "$root.sha256.txt" -Raw).Split(' ')[0]
if ((Get-FileHash -LiteralPath "$root.zip" -Algorithm SHA256).Hash -ne $sum) { throw 'ZIP checksum mismatch' }
& $cli update --bundle $root --verify-only
if ($LASTEXITCODE) { throw 'Bundle check failed' }
Expand-Archive -LiteralPath "$root.zip" -DestinationPath "$work\extract"
$copy = Join-Path "$work\extract" (Split-Path $root -Leaf)
if ((Get-FileHash -LiteralPath "$copy\SHA256SUMS.txt").Hash -ne (Get-FileHash -LiteralPath "$root\SHA256SUMS.txt").Hash) {
    throw 'Extracted manifest differs from local folder'
}
& $cli update --bundle $copy --verify-only
if ($LASTEXITCODE) { throw 'ZIP contents failed verification' }
# Piping waits for the GUI binary itself and captures its usage text.
# Start-Process -Wait can also wait for unrelated shell descendants.
$guiExe = Join-Path $copy 'MetroMark-AI.exe'
if (-not (Test-Path -LiteralPath $guiExe)) {
    $guiExe = Join-Path $copy 'Fast-OCR.exe'
}
$guiHelp = & $guiExe --help | Out-String
if ($LASTEXITCODE -or $guiHelp -notmatch '(MetroMark AI|Fast-OCR) GUI' -or $guiHelp -notmatch '--open') {
    throw 'GUI help failed'
}
Write-Output 'Extracted GUI help verified'
$cli = Join-Path $copy 'fastocr.exe'
$rules = Join-Path $copy 'config\gauge_rules.yaml'
$assets = Join-Path $copy 'assets'

Add-Type -AssemblyName System.Drawing
$img = [Drawing.Bitmap]::new(1500,960)
$gfx = [Drawing.Graphics]::FromImage($img)
$font = [Drawing.Font]::new('Arial',54,[Drawing.FontStyle]::Regular,[Drawing.GraphicsUnit]::Pixel)
$pen = [Drawing.Pen]::new([Drawing.Color]::Black,3)
try {
    $gfx.Clear([Drawing.Color]::White)
    $gfx.TextRenderingHint = [Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $gfx.DrawString('±2.0',$font,[Drawing.Brushes]::Black,540,100)
    $gfx.DrawString('310.0',$font,[Drawing.Brushes]::Black,320,310)
    $gfx.DrawRectangle($pen,313,302,165,80)
    $gfx.DrawString('310.0',$font,[Drawing.Brushes]::Black,870,310)
    $gfx.DrawString('310.0±2.0',$font,[Drawing.Brushes]::Black,480,540)
    $gfx.DrawString('[310.0]',$font,[Drawing.Brushes]::Black,480,735)
    $img.Save("$work\critical.tif",[Drawing.Imaging.ImageFormat]::Tiff)
} finally {
    $pen.Dispose()
    $font.Dispose()
    $gfx.Dispose()
    $img.Dispose()
}

# A fresh, valid YAML revision must not be trusted just because it is in a local folder.
$modified = (Get-Content -LiteralPath $rules -Raw -Encoding utf8).Replace('default_plus_minus: 0.5','default_plus_minus: 0.7')
Set-Content -LiteralPath "$work\unapproved.yaml" -Encoding utf8NoBOM -Value ($modified + "`n# " + [guid]::NewGuid())
$rejection = & $cli run --input "$work\critical.tif" --output "$work\blocked" --rules "$work\unapproved.yaml" --assets $assets 2>&1
if (!$LASTEXITCODE -or ($rejection -join ' ') -notmatch '미승인 규칙' -or (Test-Path "$work\blocked\results.json")) {
    throw "Unexpected policy result $rejection"
}
Write-Output 'Unapproved YAML rejected before OCR'
& $cli run --input "$work\critical.tif" --output "$work\critical" --rules $rules --assets $assets
if ($LASTEXITCODE) { throw 'Critical-dimension OCR failed' }
$items = (Get-Content -LiteralPath "$work\critical\results.json" -Raw -Encoding utf8 | ConvertFrom-Json).pages[0].items
$critical = @($items | Where-Object { $_.review_reasons -contains 'BoxedCritical' })
$plain = @($items | Where-Object { $_.raw_text -eq '310.0' -and $_.review_reasons -notcontains 'BoxedCritical' })
$explicit = @($items | Where-Object { $_.raw_text -eq '310.0±2.0' })
if ($critical.Count -ne 2 -or $critical.raw_text -notcontains '[310.0]' -or $critical.raw_text -notcontains '310.0' -or
    @($critical | Where-Object { $_.nominal -ne 310 -or $_.gauge -ne 'V.C' -or $_.status -ne 'NeedsReview' }).Count -or
    $plain.Count -ne 1 -or $plain[0].gauge -ne '줄자' -or $plain[0].status -ne 'Auto' -or
    $explicit.Count -ne 1 -or $explicit[0].gauge -ne 'V.C') { throw 'Unexpected protected/normal assignment' }
Write-Output 'Box and bracket held for review. Ordinary and explicit controls matched.'
if ($Benchmark) {
    & $cli run --input $Benchmark --output "$work\bench" --rules $rules --assets $assets
    if ($LASTEXITCODE) { throw 'Benchmark OCR failed' }
    $pages = (Get-Content -LiteralPath "$work\bench\results.json" -Raw -Encoding utf8 | ConvertFrom-Json).pages
    if ($pages.Count -ne 5 -or @($pages | Where-Object { !$_.items.Count }).Count) { throw 'Expected five non-empty pages' }
    if (@($pages.items | Where-Object { $_.matched_by -eq 'LearnedFeedback' -or
        ($_.review_reasons -contains 'BoxedCritical' -and ($_.gauge -eq '줄자' -or $_.status -ne 'NeedsReview')) }).Count) {
        throw 'Unsafe recommendation in benchmark'
    }
}
Write-Output "Portable quality checks passed. SHA256 $sum"
