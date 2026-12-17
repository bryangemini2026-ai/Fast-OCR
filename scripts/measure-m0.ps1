# Measure the unmodified output against the synthetic plate's label centers.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$truth = Get-Content "$PSScriptRoot\..\local-samples\plate.truth.json" -Raw | ConvertFrom-Json
$page = Get-Content "$PSScriptRoot\..\local-results\plate.json" -Raw | ConvertFrom-Json
if ($page.width_px -ne 1600 -or $page.height_px -ne 1040 -or $truth.Count -ne 7) {
    throw 'Unexpected fixture dimensions or label count'
}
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
foreach ($label in $truth) {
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
"matched=$matched/$($truth.Count) extra=$($available.Count) exact=$correct/$($truth.Count)"
