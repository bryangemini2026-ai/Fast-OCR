# Manual provisioning of official Apache-2.0 ONNX models and ONNX Runtime 1.31.0 on Windows x64.
param([switch]$IncludeMedium, [switch]$CpuOnly)
$ErrorActionPreference = 'Stop'

$root = Join-Path $PSScriptRoot '..\local-assets'
New-Item -ItemType Directory -Force -Path $root | Out-Null

$modelScopeBase = 'https://www.modelscope.cn/api/v1/models/greatv/oar-ocr/repo?Revision=master&FilePath='
$runtimeBase = 'https://github.com/microsoft/onnxruntime/releases/download/v1.31.0'
$archive = 'onnxruntime-win-x64-1.31.0.zip'
$archiveSha = '3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195'
$dllRel = 'onnxruntime-win-x64-1.31.0/lib/onnxruntime.dll'
$dllSha = '0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c'

$assets = @(
    @{ name = 'pp-ocrv6_small_det.onnx';         sha256 = 'd73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e' },
    @{ name = 'pp-ocrv6_small_rec.onnx';         sha256 = '5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634' },
    @{ name = 'ppocrv6_dict.txt';                sha256 = 'b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d' },
    @{ name = 'korean_pp-ocrv5_mobile_rec.onnx'; sha256 = '2d7ed96308065a86103325d22af07a88c4d06afc009f21602a4882342c0cc054' },
    @{ name = 'ppocrv5_korean_dict.txt';         sha256 = 'a88071c68c01707489baa79ebe0405b7beb5cca229f4fc94cc3ef992328802d7' },
    @{ name = 'pp-lcnet_x1_0_textline_ori.onnx'; sha256 = '6b02efabbedd6be69e3de4c86b8dceed2d7329e75c12a796e6717bfb0d646950' }
)

if ($IncludeMedium) {
    $assets += @(
        @{ name = 'pp-ocrv6_medium_det.onnx'; sha256 = 'eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1' },
        @{ name = 'pp-ocrv6_medium_rec.onnx'; sha256 = '9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba' }
    )
}

function Save-VerifiedFile([string]$relPath, [string]$uri, [string]$expectedSha) {
    $dest = Join-Path $root $relPath
    if (Test-Path -LiteralPath $dest) {
        $existing = (Get-FileHash -Algorithm SHA256 -LiteralPath $dest).Hash.ToLowerInvariant()
        if ($existing -eq $expectedSha) {
            Write-Output "SHA256 OK $relPath"
            return
        }
        Write-Warning "Existing $relPath has wrong SHA256 ($existing); redownloading."
    }
    $tmp = "$dest.part"
    $lastErr = $null
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            & curl.exe -fsSL -o $tmp $uri
            if ($LASTEXITCODE -ne 0) {
                throw "curl failed with exit code $LASTEXITCODE"
            }
            $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $tmp).Hash.ToLowerInvariant()
            if ($actual -ne $expectedSha) {
                Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
                throw "SHA256 mismatch for ${relPath}: expected $expectedSha, got $actual"
            }
            Move-Item -LiteralPath $tmp -Destination $dest -Force
            Write-Output "SHA256 OK $relPath"
            return
        } catch {
            $lastErr = $_
            Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
            Start-Sleep -Seconds 2
        }
    }
    throw $lastErr
}

foreach ($a in $assets) {
    Save-VerifiedFile $a.name ($modelScopeBase + $a.name) $a.sha256
}

$dllPath = Join-Path $root $dllRel
if (!(Test-Path -LiteralPath $dllPath)) {
    Save-VerifiedFile $archive "$runtimeBase/$archive" $archiveSha
    Expand-Archive -LiteralPath (Join-Path $root $archive) -DestinationPath $root -Force
}
$dllActual = (Get-FileHash -Algorithm SHA256 -LiteralPath $dllPath).Hash.ToLowerInvariant()
if ($dllActual -ne $dllSha) {
    throw "SHA256 mismatch for ${dllRel}: expected $dllSha, got $dllActual"
}
Write-Output "SHA256 OK $dllRel"

# Provision only on the staging PC. The application never fetches native code.
if (-not $CpuOnly) {
    $gpu = Join-Path $root 'directml'
    New-Item -ItemType Directory -Force -Path $gpu | Out-Null
    function Install-VerifiedProvider($id, $version, $hash, $entry, $dll, $license) {
        $zip = "$id.$version.zip"
        Save-VerifiedFile $zip "https://api.nuget.org/v3-flatcontainer/$id/$version/$id.$version.nupkg" $hash
        $unpacked = Join-Path $root "$id.$version"
        Expand-Archive -LiteralPath (Join-Path $root $zip) -DestinationPath $unpacked -Force
        Copy-Item -LiteralPath (Join-Path $unpacked $entry) -Destination (Join-Path $gpu $dll) -Force
        Copy-Item -LiteralPath (Join-Path $unpacked $license) -Destination (Join-Path $gpu "$id.LICENSE.txt") -Force
        Copy-Item -LiteralPath (Join-Path $unpacked 'ThirdPartyNotices.txt') -Destination (Join-Path $gpu "$id.NOTICES.txt") -Force
    }
    Install-VerifiedProvider 'microsoft.ml.onnxruntime.directml' '1.24.4' '57e9f11b73437bef7a309496135d4c1f96b1a8e9ddba60013fa27bfc1d788681' 'runtimes/win-x64/native/onnxruntime.dll' 'onnxruntime.dll' 'LICENSE'
    Install-VerifiedProvider 'microsoft.ai.directml' '1.15.4' '4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9' 'bin/x64-win/DirectML.dll' 'DirectML.dll' 'LICENSE.txt'
}
