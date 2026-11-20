# Downloads WiX Toolset 3.14 (free, MS-RL) to build the MSI installer.
#
# WiX v4+ requires accepting the Open Source Maintenance Fee (paid for commercial use),
# so the installer is built with WiX 3.14, which does not have that requirement. The tools
# are kept in runtime\downloads\wix-3.14 (nothing is installed on the system).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-wix3.ps1
param(
    [string]$Out = "",
    [switch]$Force
)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) {
    $Out = Join-Path $root "runtime\downloads\wix-3.14"
}
$url = "https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip"
$sha256 = "6AC824E1642D6F7277D0ED7EA09411A508F6116BA6FAE0AA5F2C7DAA2FF43D31"

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$zip = Join-Path $Out "wix314-binaries.zip"
if ($Force -or -not (Test-Path -LiteralPath (Join-Path $Out "candle.exe"))) {
    if ($Force -or -not (Test-Path -LiteralPath $zip)) {
        Write-Host "downloading $url"
        Invoke-WebRequest -Uri $url -OutFile $zip -TimeoutSec 900
    }
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
    if ($hash -ne $sha256) {
        Remove-Item -LiteralPath $zip -Force
        throw "SHA256 of wix314-binaries.zip does not match (expected $sha256, got $hash)"
    }
    Write-Host "SHA256 verified: $hash"
    Write-Host "extracting..."
    Expand-Archive -LiteralPath $zip -DestinationPath $Out -Force
}
foreach ($tool in "candle.exe", "light.exe") {
    if (-not (Test-Path -LiteralPath (Join-Path $Out $tool))) {
        throw "missing $tool in $Out"
    }
}
$notice = @"
WiX Toolset 3.14.1 - provenance
===============================

Official binaries (wix314-binaries.zip) downloaded from
https://github.com/wixtoolset/wix3/releases/tag/wix3141rtm

License: Microsoft Reciprocal License (MS-RL), free of charge and without the Open Source
Maintenance Fee required by WiX v4+. `candle` and `light` are used from this
directory to build dist\SearSubAI-<version>-x64.msi
(scripts\make-installer.ps1); nothing is installed on the system.
"@
Set-Content -LiteralPath (Join-Path $Out "PROVENANCE-wix3.md") -Value $notice -Encoding UTF8
Write-Host "WiX 3.14 ready in $Out"
