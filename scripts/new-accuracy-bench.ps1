using namespace System.Drawing
using namespace System.Drawing.Drawing2D
# 5-page, 106-label synthetic mechanical drawing benchmark for OCR accuracy testing.
param([switch]$Force)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$dir = Join-Path $PSScriptRoot '..\local-samples'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tiffPath = (Join-Path $dir 'bench-5page.tif')
$truthPath = (Join-Path $dir 'bench-5page.truth.json')
if (!$Force -and ((Test-Path -LiteralPath $tiffPath) -or (Test-Path -LiteralPath $truthPath))) {
    throw 'Benchmark fixture already exists. Pass -Force to regenerate.'
}

$fonts = [Text.PrivateFontCollection]::new()
$fonts.AddFontFile((Join-Path $env:WINDIR 'Fonts\malgun.ttf'))
$family = $fonts.Families[0]

$format = [StringFormat]::new()
$format.Alignment = $format.LineAlignment = [StringAlignment]::Center

function Draw-CadPart([Graphics]$g, [int]$x0, [int]$y0, [int]$w, [int]$h, [Pen]$outline, [Pen]$thin, [Pen]$axis) {
    $g.DrawRectangle($outline, $x0, $y0, $w, $h)
    $cx = [int]($x0 + $w * 0.35)
    $cy = [int]($y0 + $h * 0.5)
    $r = [int]([Math]::Min($w, $h) * 0.16)
    $g.DrawEllipse($outline, $cx - $r, $cy - $r, 2 * $r, 2 * $r)
    $g.DrawLine($axis, $cx - $r - 20, $cy, $cx + $r + 20, $cy)
    $g.DrawLine($axis, $cx, $cy - $r - 20, $cx, $cy + $r + 20)
    $cx2 = [int]($x0 + $w * 0.72)
    $g.DrawEllipse($outline, $cx2 - $r, $cy - $r, 2 * $r, 2 * $r)
    $g.DrawLine($axis, $cx2 - $r - 20, $cy, $cx2 + $r + 20, $cy)
    $g.DrawLine($axis, $cx2, $cy - $r - 20, $cx2, $cy + $r + 20)
    $g.DrawLine($thin, $x0, $y0 - 30, $x0, $y0 - 5)
    $g.DrawLine($thin, $x0 + $w, $y0 - 30, $x0 + $w, $y0 - 5)
}

function Draw-Label([Graphics]$g, [string]$text, [float]$x, [float]$y, [float]$pxSize, [float]$angle, [Brush]$brush) {
    $font = [Font]::new($family, $pxSize, [GraphicsUnit]::Pixel)
    try {
        if ($angle -ne 0) {
            $g.TranslateTransform($x, $y)
            $g.RotateTransform($angle)
            $g.DrawString($text, $font, $brush, [PointF]::new(0, 0), $format)
            $g.ResetTransform()
        } else {
            $g.DrawString($text, $font, $brush, [PointF]::new($x, $y), $format)
        }
    } finally {
        $font.Dispose()
    }
}

$pageSpecs = @(
    @{
        page = 1; width = 2480; height = 1754; dpi = 300
        bg = [Color]::White; ink = [Color]::Black
        cad = @{ x = 580; y = 580; w = 1320; h = 580 }
        labels = @(
            @{ text = '120.00±0.05'; x = 420;  y = 140;  size = 44; angle = 0 }
            @{ text = 'Ø20';         x = 960;  y = 140;  size = 44; angle = 0 }
            @{ text = 'Ø8.5';        x = 1460; y = 140;  size = 44; angle = 0 }
            @{ text = 'ø12';         x = 1980; y = 140;  size = 44; angle = 0 }
            @{ text = '⌀16';         x = 420;  y = 320;  size = 44; angle = 0 }
            @{ text = 'Φ25';         x = 960;  y = 320;  size = 44; angle = 0 }
            @{ text = 'R12';         x = 1460; y = 320;  size = 44; angle = 0 }
            @{ text = 'R3.5';        x = 1980; y = 320;  size = 44; angle = 0 }
            @{ text = 'C5';          x = 280;  y = 620;  size = 44; angle = 0 }
            @{ text = 'C1.5';        x = 280;  y = 820;  size = 44; angle = 0 }
            @{ text = '2×45°';       x = 280;  y = 1020; size = 44; angle = 0 }
            @{ text = 'C2×45°';      x = 2180; y = 620;  size = 44; angle = 0 }
            @{ text = '45°';         x = 2180; y = 820;  size = 44; angle = 0 }
            @{ text = '22.5°±0.5°';  x = 2180; y = 1020; size = 44; angle = 0 }
            @{ text = 'M10';         x = 420;  y = 1360; size = 44; angle = 0 }
            @{ text = 'M8×1.25';     x = 960;  y = 1360; size = 44; angle = 0 }
            @{ text = '30 +0.05/-0.02'; x = 1520; y = 1360; size = 44; angle = 0 }
            @{ text = '60.00';       x = 2060; y = 1360; size = 44; angle = 0 }
            @{ text = '4-Ø10';       x = 420;  y = 1560; size = 44; angle = 0 }
            @{ text = 'Ø20H7';       x = 960;  y = 1560; size = 44; angle = 0 }
            @{ text = '일반공차 ±0.1'; x = 1520; y = 1560; size = 42; angle = 0 }
            @{ text = '30.0';        x = 2060; y = 1560; size = 44; angle = 0 }
        )
    },
    @{
        page = 2; width = 1754; height = 2480; dpi = 300
        bg = [Color]::White; ink = [Color]::Black
        cad = @{ x = 580; y = 880; w = 600; h = 720 }
        labels = @(
            @{ text = 'C5';          x = 220;  y = 260;  size = 44; angle = -90 }
            @{ text = 'C2';          x = 480;  y = 260;  size = 44; angle = 90 }
            @{ text = 'R3';          x = 760;  y = 260;  size = 44; angle = -90 }
            @{ text = 'R12';         x = 1040; y = 260;  size = 44; angle = 90 }
            @{ text = 'M6';          x = 1320; y = 260;  size = 44; angle = -90 }
            @{ text = 'Ø8';          x = 1560; y = 260;  size = 44; angle = 90 }
            @{ text = 'Ø20';         x = 220;  y = 600;  size = 44; angle = -90 }
            @{ text = '45°';         x = 520;  y = 600;  size = 44; angle = 90 }
            @{ text = '60.00';       x = 880;  y = 600;  size = 44; angle = -90 }
            @{ text = '30.0';        x = 1240; y = 600;  size = 44; angle = 90 }
            @{ text = 'Ø12.5';       x = 1540; y = 600;  size = 44; angle = -90 }
            @{ text = '120.00±0.05'; x = 220;  y = 1180; size = 44; angle = -90 }
            @{ text = 'M10×1.5';     x = 390;  y = 1180; size = 44; angle = 90 }
            @{ text = '25 +0.03/-0.01'; x = 1370; y = 1180; size = 42; angle = -90 }
            @{ text = '4-Ø6';        x = 1560; y = 1180; size = 44; angle = 90 }
            @{ text = 'R8.5';        x = 240;  y = 1820; size = 44; angle = -90 }
            @{ text = '2×45°';       x = 540;  y = 1820; size = 44; angle = 90 }
            @{ text = '15.00±0.02';  x = 880;  y = 1820; size = 44; angle = -90 }
            @{ text = 'Ø40';         x = 1220; y = 1820; size = 44; angle = 90 }
            @{ text = 'C3';          x = 1520; y = 1820; size = 44; angle = -90 }
            @{ text = '일반공차 ±0.2'; x = 520;  y = 2260; size = 42; angle = 0 }
            @{ text = '180.0';       x = 1240; y = 2260; size = 44; angle = 0 }
        )
    },
    @{
        page = 3; width = 3508; height = 2480; dpi = 300
        bg = [Color]::White; ink = [Color]::Black
        cad = @{ x = 980; y = 780; w = 1540; h = 900 }
        labels = @(
            @{ text = '250.00±0.05'; x = 440;  y = 180;  size = 32; angle = 0 }
            @{ text = 'Ø32';         x = 1040; y = 180;  size = 30; angle = 0 }
            @{ text = 'Ø10.5';       x = 1640; y = 180;  size = 30; angle = 0 }
            @{ text = 'R15';         x = 2240; y = 180;  size = 30; angle = 0 }
            @{ text = 'C2.5';        x = 2840; y = 180;  size = 30; angle = 0 }
            @{ text = 'M16×2.0';     x = 440;  y = 400;  size = 30; angle = 0 }
            @{ text = '45°±0.5°';    x = 1040; y = 400;  size = 30; angle = 0 }
            @{ text = '80 +0.04/-0.01'; x = 1680; y = 400; size = 30; angle = 0 }
            @{ text = '4-Ø12';       x = 2320; y = 400;  size = 30; angle = 0 }
            @{ text = 'Ø45H7';       x = 2940; y = 400;  size = 30; angle = 0 }
            @{ text = '12.5';        x = 320;  y = 920;  size = 30; angle = -90 }
            @{ text = 'R6.0';        x = 640;  y = 920;  size = 30; angle = -90 }
            @{ text = 'C4';          x = 320;  y = 1420; size = 30; angle = 90 }
            @{ text = 'M12';         x = 640;  y = 1420; size = 30; angle = -90 }
            @{ text = 'Ø18';         x = 2860; y = 920;  size = 30; angle = -90 }
            @{ text = '2×45°';       x = 3180; y = 920;  size = 30; angle = 90 }
            @{ text = '36.00';       x = 2860; y = 1420; size = 30; angle = -90 }
            @{ text = '90°';         x = 3180; y = 1420; size = 30; angle = -90 }
            @{ text = '140.0±0.1';   x = 440;  y = 1980; size = 30; angle = 0 }
            @{ text = 'Ø8.0';        x = 1040; y = 1980; size = 30; angle = 0 }
            @{ text = 'R2.0';        x = 1640; y = 1980; size = 30; angle = 0 }
            @{ text = 'C1';          x = 2240; y = 1980; size = 30; angle = 0 }
            @{ text = '65.00';       x = 2840; y = 1980; size = 30; angle = 0 }
            @{ text = '일반공차 ±0.1'; x = 1750; y = 2240; size = 32; angle = 0 }
        )
    },
    @{
        page = 4; width = 1654; height = 2339; dpi = 200
        bg = [Color]::FromArgb(242, 242, 242); ink = [Color]::FromArgb(25, 25, 25)
        cad = @{ x = 440; y = 840; w = 770; h = 640 }
        labels = @(
            @{ text = 'Ø16.5';       x = 340;  y = 220;  size = 36; angle = 0 }
            @{ text = '120.00±0.03'; x = 840;  y = 220;  size = 36; angle = 0 }
            @{ text = 'C1.5';        x = 1340; y = 220;  size = 36; angle = 0 }
            @{ text = 'R4.5';        x = 340;  y = 440;  size = 36; angle = 0 }
            @{ text = 'M12×1.75';    x = 840;  y = 440;  size = 36; angle = 0 }
            @{ text = '30.0';        x = 1340; y = 440;  size = 36; angle = 0 }
            @{ text = '45°';         x = 340;  y = 660;  size = 36; angle = 0 }
            @{ text = '20 +0.02/-0.01'; x = 840; y = 660; size = 36; angle = 0 }
            @{ text = '4-Ø8';        x = 1340; y = 660;  size = 36; angle = 0 }
            @{ text = 'Ø24';         x = 200;  y = 1160; size = 36; angle = -90 }
            @{ text = 'C3';          x = 1440; y = 1160; size = 36; angle = -90 }
            @{ text = 'R10';         x = 340;  y = 1680; size = 36; angle = 0 }
            @{ text = '60.00';       x = 840;  y = 1680; size = 36; angle = 0 }
            @{ text = '2×45°';       x = 1340; y = 1680; size = 36; angle = 0 }
            @{ text = 'M8';          x = 340;  y = 1900; size = 36; angle = 0 }
            @{ text = 'Ø5.5';        x = 840;  y = 1900; size = 36; angle = 0 }
            @{ text = '75.0±0.1';    x = 1340; y = 1900; size = 36; angle = 0 }
            @{ text = '일반공차 ±0.1'; x = 840; y = 2140; size = 36; angle = 0 }
        )
    },
    @{
        page = 5; width = 2480; height = 1754; dpi = 300
        bg = [Color]::White; ink = [Color]::Black
        cad = @{ x = 640; y = 580; w = 1200; h = 560 }
        labels = @(
            @{ text = '30 +0.05/0';    x = 420;  y = 160;  size = 44; angle = 0 }
            @{ text = '30 0/-0.05';    x = 960;  y = 160;  size = 44; angle = 0 }
            @{ text = '10 -0.02/-0.05'; x = 1520; y = 160; size = 44; angle = 0 }
            @{ text = '12 +0.1/−0.3';  x = 2060; y = 160;  size = 44; angle = 0 }
            @{ text = 'R0.5';          x = 420;  y = 360;  size = 44; angle = 0 }
            @{ text = 'R2.5';          x = 960;  y = 360;  size = 44; angle = 0 }
            @{ text = '0.5×45°';       x = 1520; y = 360;  size = 44; angle = 0 }
            @{ text = 'C3';            x = 2060; y = 360;  size = 44; angle = 0 }
            @{ text = 'Ø6.5';          x = 300;  y = 740;  size = 44; angle = 0 }
            @{ text = 'Ø100.00±0.03';  x = 300;  y = 980;  size = 42; angle = 0 }
            @{ text = 'M12×1.75';      x = 2160; y = 740;  size = 44; angle = 0 }
            @{ text = 'M4';            x = 2160; y = 980;  size = 44; angle = 0 }
            @{ text = '90°';           x = 420;  y = 1320; size = 44; angle = 0 }
            @{ text = '30°±0.5°';      x = 960;  y = 1320; size = 44; angle = 0 }
            @{ text = '2×R5';          x = 1520; y = 1320; size = 44; angle = 0 }
            @{ text = '4-Ø8';          x = 2060; y = 1320; size = 44; angle = 0 }
            @{ text = '일반공차 ±0.1'; x = 440;  y = 1540; size = 42; angle = 0 }
            @{ text = '재질 SUS304';   x = 1040; y = 1540; size = 42; angle = 0 }
            @{ text = '50.00';         x = 1600; y = 1540; size = 44; angle = 0 }
            @{ text = '18.5';          x = 2060; y = 1540; size = 44; angle = 0 }
        )
    }
)

$codec = [Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -eq 'image/tiff'
$encParams = [Imaging.EncoderParameters]::new(1)
$bitmaps = [Collections.Generic.List[Bitmap]]::new()
$truthOut = [Collections.Generic.List[object]]::new()

try {
    foreach ($spec in $pageSpecs) {
        $bmp = [Bitmap]::new($spec.width, $spec.height, [Imaging.PixelFormat]::Format24bppRgb)
        $bmp.SetResolution($spec.dpi, $spec.dpi)
        $g = [Graphics]::FromImage($bmp)
        $outline = [Pen]::new($spec.ink, 4)
        $thin = [Pen]::new($spec.ink, 2)
        $axis = [Pen]::new([Color]::Gray, 1)
        $axis.DashStyle = [DashStyle]::DashDot
        $brush = [SolidBrush]::new($spec.ink)
        try {
            $g.Clear($spec.bg)
            $g.SmoothingMode = [SmoothingMode]::AntiAlias
            $g.TextRenderingHint = [Text.TextRenderingHint]::AntiAliasGridFit
            $c = $spec.cad
            Draw-CadPart $g $c.x $c.y $c.w $c.h $outline $thin $axis
            foreach ($lbl in $spec.labels) {
                Draw-Label $g $lbl.text $lbl.x $lbl.y $lbl.size $lbl.angle $brush
            }
        } finally {
            $brush.Dispose()
            $axis.Dispose()
            $thin.Dispose()
            $outline.Dispose()
            $g.Dispose()
        }
        $bitmaps.Add($bmp)
        $truthOut.Add(@{
            page = $spec.page
            width_px = $spec.width
            height_px = $spec.height
            dpi = $spec.dpi
            labels = $spec.labels | ForEach-Object { @{ text = $_.text; x = $_.x; y = $_.y } }
        })
    }

    $encParams.Param[0] = [Imaging.EncoderParameter]::new([Imaging.Encoder]::SaveFlag, [long][Imaging.EncoderValue]::MultiFrame)
    $bitmaps[0].Save($tiffPath, $codec, $encParams)
    $encParams.Param[0] = [Imaging.EncoderParameter]::new([Imaging.Encoder]::SaveFlag, [long][Imaging.EncoderValue]::FrameDimensionPage)
    for ($i = 1; $i -lt $bitmaps.Count; $i++) {
        $bitmaps[0].SaveAdd($bitmaps[$i], $encParams)
    }
    $encParams.Param[0] = [Imaging.EncoderParameter]::new([Imaging.Encoder]::SaveFlag, [long][Imaging.EncoderValue]::Flush)
    $bitmaps[0].SaveAdd($encParams)

    $json = $truthOut | ConvertTo-Json -Depth 5
    [System.IO.File]::WriteAllText($truthPath, $json, (New-Object System.Text.UTF8Encoding($false)))
    $total = ($truthOut | ForEach-Object { $_.labels.Count } | Measure-Object -Sum).Sum
    Write-Output "Generated $tiffPath ($($bitmaps.Count) pages, $total labels)"
} finally {
    $encParams.Dispose()
    foreach ($b in $bitmaps) { $b.Dispose() }
    $format.Dispose()
    $fonts.Dispose()
}
