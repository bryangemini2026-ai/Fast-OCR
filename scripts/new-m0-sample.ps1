# Fixed, single-page test fixture. All coordinates are pixels at 300 dpi.
using namespace System.Drawing
using namespace System.Drawing.Drawing2D
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$dir = Join-Path $PSScriptRoot '..\local-samples'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tiff = Join-Path $dir 'plate.tiff'
$truth = Join-Path $dir 'plate.truth.json'
if ((Test-Path -LiteralPath $tiff) -or (Test-Path -LiteralPath $truth)) {
    throw 'Fixture already present. Use the existing pair or archive it before regenerating.'
}

$labels = @(
    @{text='120.00±0.05'; x=780;  y=100}
    @{text='C5';          x=165;  y=195}
    @{text='R12';         x=1390; y=195}
    @{text='Ø20';         x=780;  y=365}
    @{text='60.0';        x=1440; y=520}
    @{text='30.0';        x=420;  y=885}
    @{text='60.00';       x=780;  y=885}
)
$image = [Bitmap]::new(1600, 1040, [Imaging.PixelFormat]::Format24bppRgb)
$image.SetResolution(300,300)
$g = [Graphics]::FromImage($image)
$fonts = [Text.PrivateFontCollection]::new()
$fonts.AddFontFile((Join-Path $env:WINDIR 'Fonts\malgun.ttf'))
$font = [Font]::new($fonts.Families[0], 44, [GraphicsUnit]::Pixel)
$format = [StringFormat]::new()
$format.Alignment = $format.LineAlignment = [StringAlignment]::Center
$outline = [Pen]::new([Color]::Black, 4)
$thin = [Pen]::new([Color]::Black, 2)
$axis = [Pen]::new([Color]::Gray, 1)
$axis.DashStyle = [DashStyle]::DashDot
$arrow = [Pen]::new([Color]::Black, 2)
$arrow.CustomEndCap = [AdjustableArrowCap]::new(5,9)
try {
    $g.Clear([Color]::White)
    $g.SmoothingMode = [SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [Text.TextRenderingHint]::AntiAliasGridFit
    # 8 px/mm. A chamfer, a fillet and two bores.
    $g.DrawLines($outline, [Point[]]@(
        [Point]::new(1260,376), [Point]::new(1260,760), [Point]::new(300,760),
        [Point]::new(300,320), [Point]::new(340,280), [Point]::new(1164,280)))
    $g.DrawArc($outline,1068,280,192,192,270,90)
    foreach ($x in 540,1020) {
        $g.DrawEllipse($outline,($x-80),440,160,160)
        $g.DrawLine($axis,$x,415,$x,625)
        $g.DrawLine($thin,$x,635,$x,958)
        $g.DrawLine($arrow,780,404,$x,520)
    }
    $g.DrawLine($axis,435,520,1125,520)
    $g.DrawLine($arrow,225,200,320,300)
    $g.DrawLine($arrow,1315,200,1232,308)
    foreach ($x in 300,1260) {
        $g.DrawLine($thin,$x,130,$x,262)
        $g.DrawLine($arrow,780,150,$x,150)
    }
    $g.DrawLine($thin,300,775,300,958)
    $g.DrawLine($arrow,420,935,300,935)
    $g.DrawLine($arrow,420,935,540,935)
    $g.DrawLine($arrow,780,935,540,935)
    $g.DrawLine($arrow,780,935,1020,935)
    foreach ($y in 280,760) {
        $g.DrawLine($thin,1275,$y,1535,$y)
        $g.DrawLine($arrow,1515,520,1515,$y)
    }
    foreach ($label in $labels) {
        $g.DrawString($label.text, $font, [Brushes]::Black, [PointF]::new($label.x,$label.y), $format)
    }
    $image.Save($tiff, [Imaging.ImageFormat]::Tiff)
    $labels | ConvertTo-Json | Set-Content -LiteralPath $truth -Encoding utf8
} finally {
    foreach ($resource in $arrow,$axis,$thin,$outline,$format,$font,$fonts,$g,$image) { $resource.Dispose() }
}
