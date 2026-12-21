# Verify the deployment tree without loading any native code. Check every
# binary, including plugins which do not appear in the executable import table.
param(
    [Parameter(Mandatory = $true)][string]$Root,
    [switch]$WriteManifest
)
$ErrorActionPreference = 'Stop'
$dir = (Get-Item -LiteralPath $Root).FullName.TrimEnd('\')
$exe = Join-Path $dir 'snapcue.exe'
$required = @('snapcue.exe','ffms2.dll','libass-9.dll')
if (Test-Path -LiteralPath (Join-Path $dir 'sherpa-onnx')) {
    $required += @('sherpa-onnx\lib\sherpa-onnx-c-api.dll','sherpa-onnx\lib\onnxruntime.dll')
}
foreach ($name in $required) {
    if (!(Test-Path -LiteralPath (Join-Path $dir $name) -PathType Leaf)) {
        throw "Missing runtime file $name"
    }
}
# Platform libraries supplied by Windows, independent of the build host's PATH.
$windows = @(
    'advapi32','avrt','bcrypt','bcryptprimitives','cfgmgr32','combase','comctl32','comdlg32',
    'crypt32','d2d1','d3d11','d3d12','dbghelp','dnsapi','dwmapi','dwrite','dxgi','gdi32',
    'imm32','iphlpapi','kernel32','msimg32','msvcrt','ncrypt','ntdll','ole32','oleaut32',
    'opengl32','propsys','rpcrt4','secur32','setupapi','shell32','shlwapi','ucrtbase',
    'uiautomationcore','user32','userenv','usp10','uxtheme','version','winmm','wintrust','ws2_32'
)
$files = Get-ChildItem -LiteralPath $dir -Recurse -File | Where-Object { $_.Extension -in '.exe','.dll' } | Sort-Object FullName
$entries = foreach ($item in $files) {
    $rel = $item.FullName.Substring($dir.Length + 1)
    $imports = @(& (Join-Path $PSScriptRoot 'Get-PEImports.ps1') -Path $item.FullName |
        Where-Object { $_ -match '^  ' } | ForEach-Object { $_.Trim().ToLowerInvariant() } | Sort-Object -Unique)
    if ($rel -eq 'snapcue.exe' -and !$imports.Count) { throw "Empty PE import table in $rel" }
    foreach ($name in $imports) {
        if ($name -match '^(api|ext)-ms-win-' -or [IO.Path]::GetFileNameWithoutExtension($name) -in $windows) { continue }
        if ($name -ne [IO.Path]::GetFileName($name)) { throw "Unexpected import path $name in $rel" }
        if (!(Test-Path -LiteralPath (Join-Path $item.DirectoryName $name) -PathType Leaf) -and
            !(Test-Path -LiteralPath (Join-Path $dir $name) -PathType Leaf)) {
            throw "Missing import $name required by $rel"
        }
    }
    [ordered]@{path=$rel; sha256=(Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash; imports=$imports}
}
$record = [ordered]@{version=(Get-Item -LiteralPath $exe).VersionInfo.ProductVersion; binaries=@($entries)}
$manifest = Join-Path $dir 'runtime-manifest.json'
if ($WriteManifest) {
    $record | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $manifest -Encoding UTF8
} elseif (Test-Path -LiteralPath $manifest) {
    $saved = Get-Content -Raw -LiteralPath $manifest | ConvertFrom-Json
    if ($saved.version -ne $record.version -or $saved.binaries.Count -ne $entries.Count) { throw 'Runtime manifest mismatch' }
    foreach ($entry in $entries) {
        $match = @($saved.binaries | Where-Object { $_.path -eq $entry.path })
        if ($match.Count -ne 1 -or $match[0].sha256 -ne $entry.sha256) { throw "Changed binary $($entry.path)" }
    }
}
Write-Host "Verified $($entries.Count) PE files including indirect imports for $($record.version)"
