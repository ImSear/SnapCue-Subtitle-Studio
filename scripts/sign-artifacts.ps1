# Code signing of the SnapCue artifacts (optional).
#
# This project has no certificate: obtaining one involves a purchase and identity
# verification, which require the maintainer's authorization. This script
# prepares the procedure for when a certificate exists.
#
# Usage (certificate from the Windows store, by thumbprint):
#   powershell -ExecutionPolicy Bypass -File scripts\sign-artifacts.ps1 -Thumbprint ABC123... -Msi
# Usage (.pfx file):
#   powershell -ExecutionPolicy Bypass -File scripts\sign-artifacts.ps1 -Pfx certificate.pfx -Password "..." -Msi
# Without a certificate (the default) it reports the blocker and exits with code 2.
param(
    [string]$Thumbprint = "",
    [string]$Pfx = "",
    [string]$Password = "",
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$Msi,
    [switch]$PortableExe
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

if (-not $Thumbprint -and -not $Pfx) {
    Write-Host "signing: no certificate configured."
    Write-Host "The MSI and the executable are delivered UNSIGNED; Windows will show the unknown publisher warning."
    Write-Host "When an authorized certificate exists, use -Thumbprint or -Pfx (see the script header)."
    exit 2
}

# signtool comes with the Windows SDK; if it is not found, common paths are searched.
$signtool = (Get-Command signtool.exe -ErrorAction SilentlyContinue)
if (-not $signtool) {
    $candidates = Get-ChildItem -Path "C:\Program Files (x86)\Windows Kits\10\bin" -Filter "signtool.exe" -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -like "*x64*" } | Sort-Object FullName -Descending
    if ($candidates) { $signtool = $candidates[0] }
}
if (-not $signtool) {
    throw "signtool.exe not found (install the Windows SDK) - cannot sign"
}
$signtoolExe = if ($signtool.Source) { $signtool.Source } else { $signtool.FullName }

$targets = @()
if ($Msi) {
    $targets += Get-ChildItem -Path (Join-Path $root "dist") -Filter "*.msi" -ErrorAction SilentlyContinue
}
if ($PortableExe) {
    $targets += Get-Item -LiteralPath (Join-Path $root "dist\SnapCue-portable\snapcue.exe") -ErrorAction SilentlyContinue
}
if (-not $targets) {
    throw "no artifacts to sign (use -Msi and/or -PortableExe; build first with make-installer.ps1 / make-portable.ps1)"
}

foreach ($target in $targets) {
    $args = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256")
    if ($Pfx) {
        $args += @("/f", $Pfx)
        if ($Password) { $args += @("/p", $Password) }
    } else {
        $args += @("/sha1", $Thumbprint)
    }
    $args += $target.FullName
    Write-Host "signing $($target.Name)..."
    & $signtoolExe @args
    if ($LASTEXITCODE -ne 0) { throw "signtool failed with code $LASTEXITCODE on $($target.Name)" }
}
Write-Host "signing: $($targets.Count) artifact(s) signed"
