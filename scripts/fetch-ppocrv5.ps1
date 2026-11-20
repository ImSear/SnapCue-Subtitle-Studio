# Fetches the PP-OCRv5 mobile det/rec ONNX models and the recognition
# dictionary used by the Rust OCR engine (no Python at runtime).
#
# Source: RapidOCR 3.10.0 model mirror on ModelScope (Apache-2.0 models
# published by PaddlePaddle/RapidAI). Hashes are the official SHA256 values
# from RapidOCR's default_models.yaml (v3.10.0).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/fetch-ppocrv5.ps1
param(
    [string]$Dest = (Join-Path $PSScriptRoot "..\runtime\downloads\ppocrv5")
)
$ErrorActionPreference = "Stop"

$files = @(
    @{
        Name = "ch_PP-OCRv5_det_mobile.onnx"
        Url  = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx"
        Sha256 = "4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae"
    },
    @{
        Name = "ch_PP-OCRv5_rec_mobile.onnx"
        Url  = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx"
        Sha256 = "5825fc7ebf84ae7a412be049820b4d86d77620f204a041697b0494669b1742c5"
    },
    @{
        Name = "ppocrv5_dict.txt"
        Url  = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/paddle/PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile/ppocrv5_dict.txt"
        Sha256 = "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"
    }
)

New-Item -ItemType Directory -Force -Path $Dest | Out-Null

foreach ($file in $files) {
    $target = Join-Path $Dest $file.Name
    if (Test-Path $target) {
        $hash = (Get-FileHash -Algorithm SHA256 $target).Hash.ToLower()
        if (-not $file.Sha256 -or $hash -eq $file.Sha256.ToLower()) {
            "already present: $($file.Name) ($hash)"
            continue
        }
        Remove-Item $target
    }
    "downloading: $($file.Name)"
    $partial = "$target.part"
    Invoke-WebRequest -Uri $file.Url -OutFile $partial -UseBasicParsing
    $hash = (Get-FileHash -Algorithm SHA256 $partial).Hash.ToLower()
    if ($file.Sha256 -and $hash -ne $file.Sha256.ToLower()) {
        Remove-Item $partial
        throw "SHA256 mismatch for $($file.Name): $hash"
    }
    Move-Item -Force $partial $target
    "ok: $($file.Name) ($((Get-Item $target).Length) bytes, sha256 $hash)"
}
