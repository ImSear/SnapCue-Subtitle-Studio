# Downloads shared FFmpeg (LGPL) for SnapCue GPU playback and places it in
# runtime\downloads\ffmpeg-8.1-lgpl-shared (headers, link libraries and DLLs).
#
# Without this folder the project still builds (snapcue-hwdec remains a stub) and the application uses only FFMS2.
# The folder is not versioned (see .gitignore).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\fetch-ffmpeg.ps1
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root "runtime\downloads\ffmpeg-8.1-lgpl-shared"
if (Test-Path -LiteralPath (Join-Path $target "bin\avcodec-62.dll")) {
    Write-Host "FFmpeg is already in $target"
    exit 0
}
$url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip"
$staging = Join-Path $root "runtime\downloads\_staging_ffmpeg"
New-Item -ItemType Directory -Force -Path $staging | Out-Null
$zip = Join-Path $staging "ffmpeg.zip"
Write-Host "downloading $url (about 80 MB)..."
Invoke-WebRequest -Uri $url -OutFile $zip
Expand-Archive -LiteralPath $zip -DestinationPath $staging -Force
$inner = Get-ChildItem -LiteralPath $staging -Directory | Select-Object -First 1
if (-not $inner) { throw "the downloaded archive has no folder" }
Move-Item -LiteralPath $inner.FullName -Destination $target
Remove-Item -LiteralPath $staging -Recurse -Force
Write-Host "FFmpeg ready in $target"
