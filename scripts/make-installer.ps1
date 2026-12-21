# Builds the SnapCue: Subtitle Studio MSI installer with WiX Toolset 3.14 (free).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\make-installer.ps1 -SkipPortable
#
# Requirements: runtime\downloads\wix-3.14 (scripts\fetch-wix3.ps1) and the portable package
# in dist\SnapCue-portable (scripts\make-portable.ps1, which this script runs unless -SkipPortable is given).
#
# Verification without installing anything on the system: `light` validates the MSI database and an
# administrative installation (`msiexec /a`) extracts the files to a temporary folder to check the list.
param(
    [switch]$SkipPortable,
    [switch]$AllowSameVersionUpgrade,
    [ValidatePattern('^SnapCue-[a-zA-Z0-9_-]+$')][string]$PortableName = "SnapCue-portable",
    [string]$Out = "",
    [string]$Version = ""
)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$portable = Join-Path $root "dist\$PortableName"
$wixDir = Join-Path $root "runtime\downloads\wix-3.14"
$candle = Join-Path $wixDir "candle.exe"
$light = Join-Path $wixDir "light.exe"
foreach ($tool in $candle, $light) {
    if (-not (Test-Path -LiteralPath $tool)) {
        throw "missing $(Split-Path -Leaf $tool): run scripts\fetch-wix3.ps1"
    }
}
if (-not $Version) {
    $manifest = Get-Content -LiteralPath (Join-Path $root "Cargo.toml") -Raw
    $package = ($manifest -split '(?m)^\[workspace\.package\]\s*$', 2)[1] -split '(?m)^\[', 2
    if ($package[0] -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') {
        throw "missing workspace package version in Cargo.toml"
    }
    $Version = $Matches[1]
}
if (-not $Out) {
    $Out = Join-Path $root ("dist\SnapCue-$Version-x64.msi")
}

if (-not $SkipPortable) {
    Write-Host "assembling the portable package..."
    & powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "make-portable.ps1") -Out $portable
    if ($LASTEXITCODE -ne 0) { throw "make-portable.ps1 failed with code $LASTEXITCODE" }
}
if (-not (Test-Path -LiteralPath (Join-Path $portable "snapcue.exe"))) {
    throw "the portable package is missing in $portable (run scripts\make-portable.ps1)"
}
& (Join-Path $PSScriptRoot "verify-runtime.ps1") -Root $portable
$exeVersion = (Get-Item -LiteralPath (Join-Path $portable "snapcue.exe")).VersionInfo.ProductVersion
if ($exeVersion -and $exeVersion -ne $Version) {
    throw "snapcue.exe is version $exeVersion but the MSI requests $Version. Rebuild the release and portable package."
}

# --- Generates the .wxs (WiX 3) with one component per file -----------------
# It is generated from the real file list so that it does not depend on heat.exe and
# keeps the installer reproducible. WiX 3 requires nesting the directories (it does not
# accept `Parent=`), so the tree is emitted recursively.
$files = Get-ChildItem -LiteralPath $portable -Recurse -File | Sort-Object FullName
$refs = New-Object System.Collections.Generic.List[string]
$byDir = @{}
$directories = New-Object System.Collections.Generic.List[string]

function Get-DirectoryId([string]$relativeDir) {
    if ([string]::IsNullOrEmpty($relativeDir)) { return "INSTALLFOLDER" }
    $id = "DIR"
    foreach ($part in ($relativeDir -split '\\')) {
        $id += "_" + ($part -replace '[^A-Za-z0-9_]', '_')
    }
    return $id
}
function Get-ParentDir([string]$relativeDir) {
    $parts = $relativeDir -split '\\'
    if ($parts.Count -le 1) { return "" }
    return ($parts[0..($parts.Count - 2)] -join '\')
}

$index = 0
$script:exeFileId = $null
foreach ($file in $files) {
    $relative = $file.FullName.Substring($portable.Length).TrimStart('\')
    $relativeDir = Split-Path -Parent $relative
    if ($null -eq $relativeDir) { $relativeDir = "" }
    if (-not $directories.Contains($relativeDir)) { $directories.Add($relativeDir) | Out-Null }
    # Every ancestor must exist so that the tree can be nested.
    $ancestor = Get-ParentDir $relativeDir
    while ($ancestor) {
        if (-not $directories.Contains($ancestor)) { $directories.Add($ancestor) | Out-Null }
        $ancestor = Get-ParentDir $ancestor
    }
    $componentId = "cmp{0:D3}" -f $index
    $fileId = "fil{0:D3}" -f $index
    $source = [System.Security.SecurityElement]::Escape($file.FullName)
    if (-not $byDir.ContainsKey($relativeDir)) { $byDir[$relativeDir] = New-Object System.Collections.Generic.List[string] }
    $extra = ""
    if ($file.Name -eq "snapcue.exe") {
        $script:exeFileId = $fileId
        # Advertised shortcuts in the same component as the executable: the KeyPath is the exe itself
        # (standard WiX pattern).
        $extra = @"
            <Shortcut Id="lnkStartMenu" Directory="AppMenuFolder" Name="SnapCue" Advertise="yes" Icon="SnapCueIcon.ico"
                      Description="SnapCue: Subtitle Studio - subtitle editor" />
            <Shortcut Id="lnkDesktop" Directory="DesktopFolder" Name="SnapCue" Advertise="yes" Icon="SnapCueIcon.ico"
                      Description="SnapCue: Subtitle Studio - subtitle editor" />
            <RemoveFolder Id="rmAppMenuFolder" Directory="AppMenuFolder" On="uninstall" />
"@
    }
    $byDir[$relativeDir].Add(@"
          <Component Id="$componentId" Guid="*">
            <File Id="$fileId" KeyPath="yes" Source="$source" />
$extra          </Component>
"@)
    $refs.Add("      <ComponentRef Id=""$componentId"" />")
    $index++
}

# Recursive directory emitter (with its components inside).
$dirTree = New-Object System.Collections.Generic.List[string]
function Emit-Directory([string]$relativeDir, [int]$indent) {
    $pad = " " * $indent
    $children = $directories | Where-Object { $_ -ne "" -and (Get-ParentDir $_) -eq $relativeDir } | Sort-Object
    foreach ($child in $children) {
        $name = Split-Path -Leaf $child
        $dirTree.Add("$pad<Directory Id=""$(Get-DirectoryId $child)"" Name=""$name"">")
        if ($byDir.ContainsKey($child)) {
            foreach ($component in $byDir[$child]) { $dirTree.Add($component.TrimEnd()) }
        }
        Emit-Directory $child ($indent + 2)
        $dirTree.Add("$pad</Directory>")
    }
}
Emit-Directory "" 10
$components = if ($byDir.ContainsKey("")) { $byDir[""] } else { @() }
if (-not $script:exeFileId) { throw "snapcue.exe was not assigned a file id" }

# --- Brand identity: icon, wizard images and the license as RTF ------------
$brandDir = Join-Path $root "docs\brand"
$iconPath = Join-Path $brandDir "snapcue.ico"
$bannerPath = Join-Path $brandDir "installer\banner.bmp"
$dialogPath = Join-Path $brandDir "installer\dialog.bmp"
foreach ($asset in $iconPath, $bannerPath, $dialogPath) {
    if (-not (Test-Path -LiteralPath $asset)) { throw "missing $asset (run python scripts\brand\make_brand.py)" }
}
function ConvertTo-Rtf([string]$text) {
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.Append('{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fswiss Segoe UI;}}\f0\fs18 ')
    foreach ($ch in $text.ToCharArray()) {
        $code = [int]$ch
        if ($ch -eq '\') { [void]$sb.Append('\\') }
        elseif ($ch -eq '{') { [void]$sb.Append('\{') }
        elseif ($ch -eq '}') { [void]$sb.Append('\}') }
        elseif ($code -eq 10) { [void]$sb.Append('\par ') }
        elseif ($code -eq 13) { }
        elseif ($code -gt 126) { [void]$sb.Append('\u' + $code + '?') }
        else { [void]$sb.Append($ch) }
    }
    [void]$sb.Append('}')
    return $sb.ToString()
}
$licensePath = Join-Path $root "dist\SnapCue-license.rtf"
$licenseText = Get-Content -LiteralPath (Join-Path $root "LICENSE") -Raw -Encoding UTF8
Set-Content -LiteralPath $licensePath -Value (ConvertTo-Rtf $licenseText) -Encoding ASCII

$same = if ($AllowSameVersionUpgrade) { 'AllowSameVersionUpgrades="yes"' } else { '' }
$wxs = @"
<?xml version="1.0" encoding="UTF-8"?>
<!-- Generated by scripts\make-installer.ps1 (WiX 3.14). Do not edit by hand. -->
<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">
  <Product Id="*" Name="SnapCue: Subtitle Studio" Language="1033" Version="$Version"
           Manufacturer="SnapCue" UpgradeCode="{8F3B2C41-5D6E-4A7B-9C0D-1E2F3A4B5C6D}">
    <Package InstallerVersion="500" Compressed="yes" InstallScope="perMachine" Platform="x64"
             Description="SnapCue: Subtitle Studio - subtitle editor with OCR and local voice (Windows x64)" />
    <MajorUpgrade $same DowngradeErrorMessage="A newer version of SnapCue is already installed." />
    <MediaTemplate EmbedCab="yes" />

    <!-- Identity: icon (installed programs and shortcuts) and wizard images. -->
    <Icon Id="SnapCueIcon.ico" SourceFile="$iconPath" />
    <Property Id="ARPPRODUCTICON" Value="SnapCueIcon.ico" />
    <Property Id="ARPCOMMENTS" Value="SnapCue: Subtitle Studio" />
    <WixVariable Id="WixUIBannerBmp" Value="$bannerPath" />
    <WixVariable Id="WixUIDialogBmp" Value="$dialogPath" />
    <WixVariable Id="WixUILicenseRtf" Value="$licensePath" />
    <Property Id="WIXUI_INSTALLDIR" Value="INSTALLFOLDER" />
    <Property Id="WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT" Value="Launch SnapCue now" />
    <Property Id="WIXUI_EXITDIALOGOPTIONALCHECKBOX" Value="1" />
    <Property Id="WixShellExecTarget" Value="[#$exeFileId]" />
    <CustomAction Id="LaunchSnapCue" BinaryKey="WixCA" DllEntry="WixShellExec" Impersonate="yes" />
    <UI>
      <UIRef Id="WixUI_InstallDir" />
      <Publish Dialog="ExitDialog" Control="Finish" Order="999" Event="DoAction" Value="LaunchSnapCue">WIXUI_EXITDIALOGOPTIONALCHECKBOX = 1 AND NOT Installed</Publish>
    </UI>

    <Directory Id="TARGETDIR" Name="SourceDir">
      <Directory Id="ProgramFiles64Folder">
        <Directory Id="INSTALLFOLDER" Name="SnapCue">
$($components -join "`r`n")
$($dirTree -join "`r`n")
        </Directory>
      </Directory>
      <Directory Id="ProgramMenuFolder">
        <Directory Id="AppMenuFolder" Name="SnapCue" />
      </Directory>
      <Directory Id="DesktopFolder" />
    </Directory>

    <Feature Id="Main" Title="SnapCue: Subtitle Studio" Level="1">
$($refs -join "`r`n")
    </Feature>
  </Product>
</Wix>
"@

$objDir = Join-Path $root ("dist\installer-obj-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $objDir | Out-Null
$wxsPath = Join-Path $objDir "SnapCue-installer.wxs"
Set-Content -LiteralPath $wxsPath -Value $wxs -Encoding UTF8
Write-Host "files to install: $($files.Count) ($(($files | Measure-Object -Property Length -Sum).Sum / 1MB) MiB)"
Write-Host "wxs: $wxsPath"

# --- candle + light ---------------------------------------------------------
& $candle -nologo -arch x64 -ext WixUIExtension -ext WixUtilExtension -out (Join-Path $objDir "SnapCue.wixobj") $wxsPath
if ($LASTEXITCODE -ne 0) { throw "candle failed with code $LASTEXITCODE" }
& $light -nologo -ext WixUIExtension -ext WixUtilExtension -out $Out (Join-Path $objDir "SnapCue.wixobj")
if ($LASTEXITCODE -ne 0) { throw "light failed with code $LASTEXITCODE" }

$msi = Get-Item -LiteralPath $Out
"installer: {0} ({1:N1} MiB)" -f $msi.FullName, ($msi.Length / 1MB)

# --- Verification: administrative installation into a temporary folder ------
$extract = Join-Path ([System.IO.Path]::GetTempPath()) ("snapcue-msi-" + [guid]::NewGuid().ToString("N"))
$log = Join-Path $objDir "snapcue-msi-extract.log"
Write-Host "extracting (administrative installation) to $extract..."
$process = Start-Process -WindowStyle Hidden -FilePath "msiexec.exe" -ArgumentList "/a", "`"$Out`"", "/qn", "TARGETDIR=`"$extract`"", "/l*v", "`"$log`"" -Wait -PassThru
if ($process.ExitCode -ne 0) {
    Write-Host "msiexec /a returned $($process.ExitCode); see $log"
    throw "the administrative installation failed"
}
$extracted = Get-ChildItem -LiteralPath $extract -Recurse -File
Write-Host "extracted: $($extracted.Count) files"
$expected = @("snapcue.exe", "ffms2.dll", "libass-9.dll", "README.txt", "whisper.dll", "LICENSE", "THIRD-PARTY.md")
foreach ($name in $expected) {
    if (-not ($extracted | Where-Object { $_.Name -eq $name })) {
        throw "the MSI does not contain $name"
    }
}
foreach ($pattern in "*ppocrv5*", "*licenses*", "*whisper-models*ggml-*.bin") {
    if (-not ($extracted | Where-Object { $_.FullName -like $pattern })) {
        throw "the MSI does not contain $pattern"
    }
}
Write-Host "contents verified (executable, DLLs, OCR and voice models, licenses, README)"
$installed = Join-Path $extract "SnapCue"
$actual = @(Get-ChildItem -LiteralPath $installed -File -Recurse)
if ($actual.Count -ne $files.Count) { throw "MSI extracted $($actual.Count) files, expected $($files.Count)" }
foreach ($src in $files) {
    $rel = $src.FullName.Substring($portable.Length + 1)
    $dst = Join-Path $installed $rel
    if ((Get-FileHash -LiteralPath $src.FullName -Algorithm SHA256).Hash -ne
        (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash) { throw "MSI hash mismatch for $rel" }
}
Write-Host "Verified all $($actual.Count) files by SHA-256"
$resolved = (Resolve-Path -LiteralPath $extract).Path
$temp = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).Path.TrimEnd('\')
if ((Split-Path -Parent $resolved) -ne $temp -or (Split-Path -Leaf $resolved) -notmatch '^snapcue-msi-[a-f0-9]{32}$') {
    throw "Unexpected extraction path $resolved"
}
Remove-Item -LiteralPath $resolved -Recurse -Force
