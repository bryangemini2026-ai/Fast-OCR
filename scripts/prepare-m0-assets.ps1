# Manual provisioning on a connected Windows x64 development host only.
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..\local-assets'
New-Item -ItemType Directory -Force -Path $root | Out-Null
$models = 'https://huggingface.co/PaddlePaddle'
$runtime = 'https://github.com/microsoft/onnxruntime/releases/download/v1.31.0'
$archive = 'onnxruntime-win-x64-1.31.0.zip'
$hashes = @{}
foreach ($line in Get-Content -LiteralPath "$PSScriptRoot\..\crates\fastocr-ocr\assets.sha256") {
    $digest, $relative = $line -split '  ', 2
    $hashes[$relative] = $digest
}
function Save-M0Asset([string]$name, [string]$uri, [string]$sha256) {
    $file = Join-Path $root $name
    if (!(Test-Path -LiteralPath $file)) {
        Invoke-WebRequest -Uri $uri -OutFile $file
    }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash -ne $sha256) {
        throw "SHA256 mismatch: $name"
    }
    Write-Output "SHA256 OK $name"
}
Save-M0Asset 'det.onnx' "$models/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx" $hashes['det.onnx']
Save-M0Asset 'rec.onnx' "$models/PP-OCRv5_mobile_rec_onnx/resolve/ed152b8b495f84de93cda5709d768548a9127622/inference.onnx" $hashes['rec.onnx']
Save-M0Asset 'ppocrv5_dict.txt' 'https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/a38c087bcb2579f9ccc2068aea02ec893b1c2311/ppocr/utils/dict/ppocrv5_dict.txt' $hashes['ppocrv5_dict.txt']
Save-M0Asset $archive "$runtime/$archive" '3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195'
$dllName = 'onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll'
$dll = Join-Path $root $dllName
if (!(Test-Path -LiteralPath $dll)) {
    Expand-Archive -LiteralPath (Join-Path $root $archive) -DestinationPath $root
}
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $dll).Hash -ne $hashes[$dllName]) {
    throw 'SHA256 mismatch: onnxruntime.dll'
}
Write-Output 'SHA256 OK onnxruntime.dll'
