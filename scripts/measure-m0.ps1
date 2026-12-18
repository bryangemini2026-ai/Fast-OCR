# Use the same one-to-one matching rule for M0 and the rotated M2 pair.
param([switch]$Multipage)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$truth = Get-Content "$PSScriptRoot\..\local-samples\plate.truth.json" -Raw | ConvertFrom-Json
if ($truth.Count -ne 7) { throw 'Unexpected fixture label count' }

function Measure-PlatePage($page, $labels) {
    $available = [Collections.Generic.List[object]]::new()
    foreach ($box in $page.regions) {
        if ($box.polygon.Count -ne 4) { throw 'Expected a quadrilateral' }
        foreach ($p in $box.polygon) {
            if ($null -eq $p.x -or $null -eq $p.y -or $p.x -lt 0 -or $p.x -gt $page.width_px -or
                $p.y -lt 0 -or $p.y -gt $page.height_px) { throw 'Invalid coordinates' }
        }
        foreach ($score in $box.detection_confidence,$box.recognition_confidence) {
            if ($null -eq $score -or $score -lt 0 -or $score -gt 1) { throw 'Invalid confidence' }
        }
        $available.Add($box)
    }
    $correct = 0
    foreach ($label in $labels) {
        $best = $null
        $limit = 40 * 40
        foreach ($box in $available) {
            $dx = ($box.polygon.x | Measure-Object -Average).Average - $label.x
            $dy = ($box.polygon.y | Measure-Object -Average).Average - $label.y
            $distance = $dx*$dx + $dy*$dy
            if ($distance -le $limit) { $best = $box; $limit = $distance }
        }
        if ($null -eq $best) { Write-Output "$($label.text) -> missing"; continue }
        [void]$available.Remove($best)
        if ([string]::Equals($label.text, $best.text, [StringComparison]::Ordinal)) { $correct++ }
        '{0} -> {1}  det={2:F4} rec={3:F4}' -f $label.text,$best.text,$best.detection_confidence,$best.recognition_confidence
    }
    $matched = $page.regions.Count - $available.Count
    "matched=$matched/$($labels.Count) extra=$($available.Count) exact=$correct/$($labels.Count)"
}

if (!$Multipage) {
    $page = Get-Content "$PSScriptRoot\..\local-results\plate.json" -Raw | ConvertFrom-Json
    if ($page.width_px -ne 1600 -or $page.height_px -ne 1040) { throw 'Unexpected plate dimensions' }
    Measure-PlatePage $page $truth
    return
}
$pages = Get-Content "$PSScriptRoot\..\local-results\m2-plate-pair.json" -Raw | ConvertFrom-Json
if ($pages.Count -ne 2) { throw 'Expected two pages' }
foreach ($i in 0,1) {
    $page = $pages[$i]
    $width, $height, $dpi = if ($i -eq 0) { 1600,1040,300 } else { 1040,1600,200 }
    if ($page.page -ne ($i + 1) -or $page.width_px -ne $width -or $page.height_px -ne $height -or
        $page.dpi[0] -ne $dpi -or $page.dpi[1] -ne $dpi) { throw 'Unexpected page order, dimensions or DPI' }
    $labels = if ($i -eq 0) { $truth } else {
        foreach ($label in $truth) {
            # Pixel-center coordinates after a clockwise quarter turn.
            @{ text=$label.text; x=(1039 - $label.y); y=$label.x }
        }
    }
    Write-Output "Page $($page.page)"
    Measure-PlatePage $page $labels
}
