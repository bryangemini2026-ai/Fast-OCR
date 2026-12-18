# Manual provisioning on a connected Windows x64 development host only.
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..\local-assets'
New-Item -ItemType Directory -Force -Path $root | Out-Null
$models = 'https://huggingface.co/PaddlePaddle'
$runtime = 'https://github.com/microsoft/onnxruntime/releases/download/v1.31.0'
$archive = 'onnxruntime-win-x64-1.31.0.zip'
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
Save-M0Asset 'det.onnx' "$models/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx" 'a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d'
Save-M0Asset 'rec.onnx' "$models/PP-OCRv5_mobile_rec_onnx/resolve/ed152b8b495f84de93cda5709d768548a9127622/inference.onnx" 'da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092'
Save-M0Asset 'ppocrv5_dict.txt' 'https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/a38c087bcb2579f9ccc2068aea02ec893b1c2311/ppocr/utils/dict/ppocrv5_dict.txt' 'd1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b'
Save-M0Asset $archive "$runtime/$archive" '3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195'
$dll = Join-Path $root 'onnxruntime-win-x64-1.31.0\lib\onnxruntime.dll'
if (!(Test-Path -LiteralPath $dll)) {
    Expand-Archive -LiteralPath (Join-Path $root $archive) -DestinationPath $root
}
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $dll).Hash -ne '0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c') {
    throw 'SHA256 mismatch: onnxruntime.dll'
}
Write-Output 'SHA256 OK onnxruntime.dll'
