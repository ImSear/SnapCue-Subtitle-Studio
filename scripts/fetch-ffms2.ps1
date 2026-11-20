# Downloads FFMS2 5.0 (MSVC build, x64) from the official release and unpacks it into runtime\downloads\ffms2-5.0-msvc.
#
# FFMS2 5.0 is distributed by its authors (https://github.com/FFMS/ffms2/releases/tag/5.0). The binary
# includes FFmpeg components under GPLv3, which is why the distributed package is GPLv3 (see THIRD-PARTY.md).
# The archive is verified against its SHA256 before it is unpacked; windows 10/11 `tar` reads .7z files.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\fetch-ffms2.ps1
param(
    [string]$Dest = (Join-Path $PSScriptRoot "..\runtime\downloads")
)
$ErrorActionPreference = "Stop"

$url = "https://github.com/FFMS/ffms2/releases/download/5.0/ffms2-5.0-msvc.7z"
$sha256 = "e867a3df7262865107df40f230f5b8e1455905eba9b8852e6f35b1227537caeb"

New-Item -ItemType Directory -Force -Path $Dest | Out-Null
$archive = Join-Path $Dest "ffms2-5.0-msvc.7z"
if (-not (Test-Path -LiteralPath $archive)) {
    Write-Host "downloading $url"
    Invoke-WebRequest -Uri $url -OutFile $archive
}
$actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actual -ne $sha256) {
    Remove-Item -LiteralPath $archive -Force
    throw "SHA256 mismatch for ffms2-5.0-msvc.7z: expected $sha256, got $actual"
}
tar -xf $archive -C $Dest
if ($LASTEXITCODE -ne 0) { throw "could not unpack $archive (tar exit code $LASTEXITCODE)" }
if (-not (Test-Path -LiteralPath (Join-Path $Dest "ffms2-5.0-msvc\x64\ffms2.dll"))) {
    throw "ffms2.dll is missing after unpacking"
}
Write-Host "ready: $(Join-Path $Dest 'ffms2-5.0-msvc\x64\ffms2.dll')"
