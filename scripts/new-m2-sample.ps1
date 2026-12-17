# Recreate the synthetic M1 pair from the M0 plate, on Windows only.
param([string]$OutputPath = "$PSScriptRoot\..\local-samples\m1-plate-pair.tif")
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputPath)
if (Test-Path -LiteralPath $path) { throw "Output already exists: $path" }
$inputPath = (Resolve-Path -LiteralPath "$PSScriptRoot\..\local-samples\plate.tiff").Path
$codec = [Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object MimeType -eq 'image/tiff'
$first = [Drawing.Bitmap]::new($inputPath)
$second = [Drawing.Bitmap]::new($first)
$param = [Drawing.Imaging.EncoderParameters]::new(1)
function Set-M2FrameMode([Drawing.Imaging.EncoderValue]$mode) {
    $param.Param[0] = [Drawing.Imaging.EncoderParameter]::new([Drawing.Imaging.Encoder]::SaveFlag, [long]$mode)
}
try {
    $second.RotateFlip([Drawing.RotateFlipType]::Rotate90FlipNone)
    $second.SetResolution(200,200)
    Set-M2FrameMode MultiFrame
    $first.Save($path,$codec,$param)
    Set-M2FrameMode FrameDimensionPage
    $first.SaveAdd($second,$param)
    Set-M2FrameMode Flush
    $first.SaveAdd($param)
} finally {
    $param.Dispose()
    $second.Dispose()
    $first.Dispose()
}
