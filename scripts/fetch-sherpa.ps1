# Fetches the sherpa-onnx Windows x64 shared libraries and, optionally, the
# speech-recognition model packages used by SnapCue. No Python at runtime.
#
# The libraries are extracted to runtime\downloads\sherpa-onnx (not versioned).
# Models are extracted to runtime\downloads\sherpa-models (not versioned) for
# development and tests; the application downloads them into
# %LOCALAPPDATA%\SearSubAI\models with the in-app downloader.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-sherpa.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-sherpa.ps1 -Models
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-sherpa.ps1 -Cuda 12
#
# CUDA note: the CUDA build needs a matching NVIDIA driver, CUDA 12.x/13.x and
# cuDNN 9 installed system-wide. The CPU build is the safe default.
param(
    [string]$Version = "2.0.0",
    [ValidateSet("MT", "MD")] [string]$Runtime = "MT",
    [ValidateSet("", "12", "13")] [string]$Cuda = "",
    [switch]$Models,
    [switch]$Force
)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root "runtime\downloads\sherpa-onnx"
$modelsTarget = Join-Path $root "runtime\downloads\sherpa-models"

# SHA-256 published by the GitHub release API for v2.0.0.
$libHashes = @{
    "sherpa-onnx-v2.0.0-win-x64-shared-MT-Release.tar.bz2" = "a66a89c6f3401f3f26a6f53d39ea632900884cbd6a116155e2a85f434b6a7bda"
    "sherpa-onnx-v2.0.0-win-x64-shared-MD-Release.tar.bz2" = "509a008a1703ae04f71b1c3902d92835ab57ceb3f6142ae7857c225e9a4315af"
    "sherpa-onnx-v2.0.0-cuda-12.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2" = "3f26bc3ab384cb62e001fcd4eeadb7ab93fb61c8443593cbe1cd831034557efd"
    "sherpa-onnx-v2.0.0-cuda-13.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2" = "9ebf79f814d3c26df501647042cc08383121b473d3a43d22a17c4f35d524b128"
}

$modelPackages = @(
    @{
        Id = "parakeet-v3"
        Folder = "parakeet-tdt-0.6b-v3"
        Asset = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2"
        Sha256 = "5793d0fd397c5778d2cf2126994d58e9d56b1be7c04d13c7a15bb1b4eafb16bf"
    },
    @{
        Id = "sensevoice"
        Folder = "sensevoice-small"
        Asset = "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2"
        Sha256 = "7305f7905bfcf77fa0b39388a313f3da35c68d971661a65475b56fb2162c8e63"
    },
    @{
        Id = "moonshine-base"
        Folder = "moonshine-base"
        Asset = "sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2"
        Sha256 = "43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891"
    },
    @{
        Id = "moonshine-tiny"
        Folder = "moonshine-tiny"
        Asset = "sherpa-onnx-moonshine-tiny-en-quantized-2026-02-27.tar.bz2"
        Sha256 = "9ec31b342d8fa3240c3b81b8f82e1cf7e3ac467c93ca5a999b741d5887164f8d"
    },
    @{
        Id = "moonshine-base-es"
        Folder = "moonshine-base-es"
        Asset = "sherpa-onnx-moonshine-base-es-quantized-2026-02-27.tar.bz2"
        Sha256 = "850c3dcc5dfccc8b1feb10bb221b11d6039b6f5c626241729f46863771016383"
    },
    @{
        Id = "qwen3-asr-0.6b"
        Folder = "qwen3-asr-0.6b"
        Asset = "sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25.tar.bz2"
        Sha256 = "393f8a14e2f5fb96746aaab342997a40641001fbd5bf9592a080a8329178ee96"
    }
)

function Get-VerifiedFile([string]$Url, [string]$Dest, [string]$Sha256) {
    if ((Test-Path -LiteralPath $Dest) -and -not $Force) {
        $hash = (Get-FileHash -LiteralPath $Dest -Algorithm SHA256).Hash.ToLower()
        if (-not $Sha256 -or $hash -eq $Sha256.ToLower()) {
            Write-Host "already exists: $Dest"
            return
        }
        Remove-Item -LiteralPath $Dest -Force
    }
    Write-Host "downloading $Url"
    $partial = "$Dest.part"
    if (Test-Path -LiteralPath $partial) { Remove-Item -LiteralPath $partial -Force }
    Invoke-WebRequest -Uri $Url -OutFile $partial -UseBasicParsing
    $hash = (Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash.ToLower()
    if ($Sha256 -and $hash -ne $Sha256.ToLower()) {
        Remove-Item -LiteralPath $partial -Force
        throw "SHA-256 mismatch for $Dest (expected $Sha256, got $hash)"
    }
    Move-Item -LiteralPath $partial -Destination $Dest -Force
    Write-Host "ok: $Dest ($hash)"
}

function Expand-TarBz2([string]$Archive, [string]$Destination, [int]$Strip) {
    if ($Strip -le 0) {
        New-Item -ItemType Directory -Force -Path $Destination | Out-Null
        & tar.exe -xjf $Archive -C $Destination
        if ($LASTEXITCODE -ne 0) { throw "tar failed on $Archive" }
        return
    }
    $staging = "$Destination._staging"
    if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $staging | Out-Null
    & tar.exe -xjf $Archive -C $staging
    if ($LASTEXITCODE -ne 0) { throw "tar failed on $Archive" }
    $inner = Get-ChildItem -LiteralPath $staging -Directory | Select-Object -First 1
    if (Test-Path -LiteralPath $Destination) { Remove-Item -LiteralPath $Destination -Recurse -Force }
    if ($inner) {
        Move-Item -LiteralPath $inner.FullName -Destination $Destination
    } else {
        New-Item -ItemType Directory -Force -Path $Destination | Out-Null
        Get-ChildItem -LiteralPath $staging -Force | Move-Item -Destination $Destination -Force
    }
    Remove-Item -LiteralPath $staging -Recurse -Force
}

New-Item -ItemType Directory -Force -Path $target | Out-Null

if ($Cuda) {
    $asset = "sherpa-onnx-v$Version-cuda-$Cuda.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2"
} else {
    $asset = "sherpa-onnx-v$Version-win-x64-shared-$Runtime-Release.tar.bz2"
}
$url = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$Version/$asset"
$archive = Join-Path $target $asset
$dllDir = Join-Path $target ([IO.Path]::GetFileNameWithoutExtension([IO.Path]::GetFileNameWithoutExtension($asset)))
if ((Test-Path -LiteralPath (Join-Path $dllDir "lib\sherpa-onnx-c-api.dll")) -and -not $Force) {
    Write-Host "sherpa-onnx is already in $dllDir"
} else {
    Get-VerifiedFile $url $archive $libHashes[$asset]
    Write-Host "extracting $asset"
    Expand-TarBz2 $archive $dllDir 0
    Write-Host "sherpa-onnx ready in $dllDir"
}

if ($Models) {
    New-Item -ItemType Directory -Force -Path $modelsTarget | Out-Null
    foreach ($model in $modelPackages) {
        $folder = Join-Path $modelsTarget $model.Folder
        $marker = Join-Path $folder "tokens.txt"
        if ($model.Id -eq "qwen3-asr-0.6b") { $marker = Join-Path $folder "conv_frontend.onnx" }
        if ((Test-Path -LiteralPath $marker) -and -not $Force) {
            Write-Host "model already present: $($model.Id)"
            continue
        }
        $modelUrl = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/$($model.Asset)"
        $modelArchive = Join-Path $modelsTarget $model.Asset
        Get-VerifiedFile $modelUrl $modelArchive $model.Sha256
        Write-Host "extracting $($model.Asset) into $folder"
        if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
        Expand-TarBz2 $modelArchive $folder 1
        Remove-Item -LiteralPath $modelArchive -Force
    }
}

Write-Host "Done. The application looks for the DLLs in SEARSUB_SHERPA_DLL / SEARSUB_SHERPA_DIR, next to the executable and in runtime\downloads\sherpa-onnx."
