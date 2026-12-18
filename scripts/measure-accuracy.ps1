# Score multipage OCR JSON output against a truth JSON using exact string matching within radius.
param(
    [Parameter(Mandatory = $true)][string]$ResultPath,
    [Parameter(Mandatory = $true)][string]$TruthPath,
    [double]$Radius = 40.0
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$pages = Get-Content -LiteralPath $ResultPath -Raw -Encoding UTF8 | ConvertFrom-Json
$truthPages = Get-Content -LiteralPath $TruthPath -Raw -Encoding UTF8 | ConvertFrom-Json
if ($pages.Count -ne $truthPages.Count) {
    throw "Page count mismatch: result=$($pages.Count) truth=$($truthPages.Count)"
}

$totalLabels = 0
$totalMatched = 0
$totalExact = 0
$totalExtra = 0
$misses = [Collections.Generic.List[string]]::new()

for ($i = 0; $i -lt $pages.Count; $i++) {
    $page = $pages[$i]
    $truth = $truthPages[$i]
    if ($page.page -ne $truth.page -or $page.width_px -ne $truth.width_px -or $page.height_px -ne $truth.height_px) {
        throw "Page metadata mismatch on page $($truth.page)"
    }
    $available = [Collections.Generic.List[object]]::new()
    foreach ($box in $page.regions) {
        if ($box.polygon.Count -ne 4) { throw "Expected 4-point polygon on page $($page.page)" }
        $available.Add($box)
    }

    $matched = 0
    $exact = 0
    $limitSq = $Radius * $Radius
    foreach ($label in $truth.labels) {
        $best = $null
        $bestDist = $limitSq
        foreach ($box in $available) {
            $dx = ($box.polygon.x | Measure-Object -Average).Average - $label.x
            $dy = ($box.polygon.y | Measure-Object -Average).Average - $label.y
            $d = $dx * $dx + $dy * $dy
            if ($d -le $bestDist) {
                $best = $box
                $bestDist = $d
            }
        }
        if ($null -eq $best) {
            $misses.Add(("P{0} MISSING: '{1}' at ({2},{3})" -f $page.page, $label.text, $label.x, $label.y))
            continue
        }
        [void]$available.Remove($best)
        $matched++
        if ([string]::Equals($label.text, $best.text, [StringComparison]::Ordinal)) {
            $exact++
        } else {
            $misses.Add(("P{0} MISMATCH: expected='{1}' got='{2}' det={3:F4} rec={4:F4}" -f `
                $page.page, $label.text, $best.text, $best.detection_confidence, $best.recognition_confidence))
        }
    }
    $extra = $available.Count
    $n = $truth.labels.Count
    $totalLabels += $n
    $totalMatched += $matched
    $totalExtra += $extra
    $totalExact += $exact
    $detPct = 100.0 * $matched / $n
    $accPct = 100.0 * $exact / $n
    Write-Output ("Page {0}: matched={1}/{2} ({3:F2}%) extra={4} exact={5}/{2} ({6:F2}%)" -f `
        $page.page, $matched, $n, $detPct, $extra, $exact, $accPct)
}

$overallDet = 100.0 * $totalMatched / $totalLabels
$overallAcc = 100.0 * $totalExact / $totalLabels
Write-Output ("TOTAL: matched={0}/{1} ({2:F2}%) extra={3} exact={4}/{1} ({5:F2}%)" -f `
    $totalMatched, $totalLabels, $overallDet, $totalExtra, $totalExact, $overallAcc)
if ($misses.Count -gt 0) {
    Write-Output "--- MISSES / MISMATCHES ---"
    foreach ($m in $misses) { Write-Output $m }
}
