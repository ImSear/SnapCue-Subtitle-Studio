# Provisions libass for SearSub AI from the official MSYS2 packages (ucrt64 repo).
# Reason: libass does not publish Windows binaries and there is no local C++ toolchain
# to build it from source. MSYS2 is the standard source on Windows (other programs that
# package libass for mingw-w64 use it too).
#
# Usage: powershell -File scripts\fetch-libass-msys2.ps1
# Output: runtime/downloads/libass-0.17.5-ucrt64/{x64,licenses,PROVENANCE.md}
# It does not download tools: only runtime DLLs + licenses + fontconfig config.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$staging = Join-Path $root 'runtime\downloads\_staging_libass'
$target = Join-Path $root 'runtime\downloads\libass-0.17.5-ucrt64'
New-Item -ItemType Directory -Force -Path $staging, $target, (Join-Path $target 'x64'), (Join-Path $target 'licenses') | Out-Null

$base = 'https://mirror.msys2.org/mingw/ucrt64/'
$wanted = @('libass','freetype','fribidi','harfbuzz','fontconfig','libiconv','libunibreak',
            'expat','glib2','graphite2','libpng','zlib','zlib-ng-compat','pcre2','libffi','gettext','brotli','bzip2','cc-libs',
            'gcc-libs','libwinpthread','libgcc','libstdc++') | Select-Object -Unique

Write-Host "Fetching the package listing $base ..."
$html = (Invoke-WebRequest $base -UseBasicParsing).Content
$links = [regex]::Matches($html, 'href="(mingw-w64-ucrt-x86_64-[^"]+-any\.pkg\.tar\.zst)"') |
    ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique |
    ForEach-Object { [pscustomobject]@{ Decoded = [uri]::UnescapeDataString($_); Raw = $_ } }
Write-Host "Links found: $($links.Count)"

function Get-VersionKey([string]$v) {
    $v = ($v -replace '[^0-9\.].*$','')
    $parts = $v.Split('.') | ForEach-Object { if ($_ -eq '') { 0 } else { [int]$_ } }
    while ($parts.Count -lt 4) { $parts += 0 }
    return ($parts[0..3] -join '.')
}

$selected = @()
foreach ($name in $wanted) {
    $rx = '^mingw-w64-ucrt-x86_64-' + [regex]::Escape($name) + '-([0-9][0-9A-Za-z\.]*)-([0-9]+)-any\.pkg\.tar\.zst$'
    $hits = $links | Where-Object { $_.Decoded -match $rx } |
        ForEach-Object {
            $null = $_.Decoded -match $rx
            [pscustomobject]@{
                File = $_.Decoded
                Raw = $_.Raw
                Name = $name
                Version = $Matches[1]
                Rel = [int]$Matches[2]
                Key = Get-VersionKey $Matches[1]
            }
        }
    if (-not $hits) { throw "No package found for $name" }
    $best = $hits | Sort-Object -Property @{Expression={ [version]$_.Key }}, @{Expression={$_.Rel}} -Descending | Select-Object -First 1
    $selected += $best
}

$manifest = @()
foreach ($p in $selected) {
    $url = $base + $p.Raw
    $out = Join-Path $staging $p.File
    if (-not (Test-Path $out)) {
        Write-Host "Downloading $($p.File)"
        curl.exe -L --fail --retry 3 -C - -sS -o $out $url
        if ($LASTEXITCODE -ne 0) { throw "curl failed ($LASTEXITCODE) downloading $($p.File)" }
    }
    $sha = (Get-FileHash $out -Algorithm SHA256).Hash.ToLowerInvariant()
    $manifest += [pscustomobject]@{ name = $p.Name; version = "$($p.Version)-$($p.Rel)"; file = $p.File; sha256 = $sha }
    $ex = Join-Path $staging ('x-' + $p.Name)
    if (-not (Test-Path $ex)) {
        New-Item -ItemType Directory -Force -Path $ex | Out-Null
        tar -xf $out -C $ex
        if ($LASTEXITCODE -ne 0) { throw "tar failed extracting $($p.File) (exit $LASTEXITCODE)" }
    }
}

# Copy runtime DLLs and licenses
$dlls = Get-ChildItem $staging -Recurse -Filter '*.dll' -File -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match '\\ucrt64\\bin\\' }
foreach ($d in $dlls) { Copy-Item $d.FullName (Join-Path $target 'x64') -Force }
$lic = Get-ChildItem $staging -Recurse -Directory -Filter 'licenses' -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match '\\ucrt64\\share\\licenses' }
foreach ($l in $lic) {
    foreach ($pkgDir in Get-ChildItem $l.FullName -Directory) {
        $dst = Join-Path $target ('licenses\' + $pkgDir.Name)
        New-Item -ItemType Directory -Force -Path $dst | Out-Null
        Copy-Item (Join-Path $pkgDir.FullName '*') $dst -Recurse -Force
    }
}
# fontconfig: conf + conf.d in etc/fonts (the app auto-detects fonts.conf next to the DLL).
# Note: Copy-Item of a directory to a non-existent destination RENAMES the source;
# that is why etc/ is created first and the copy is done explicitly as etc/fonts.
$fcEtc = Get-ChildItem $staging -Recurse -Directory -Filter 'fonts' -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match '\\ucrt64\\etc\\fonts' } | Select-Object -First 1
$dstEtc = Join-Path $target 'etc'
if (Test-Path $dstEtc) { Remove-Item $dstEtc -Recurse -Force }
if ($fcEtc) {
    New-Item -ItemType Directory -Force -Path $dstEtc | Out-Null
    Copy-Item $fcEtc.FullName (Join-Path $dstEtc 'fonts') -Recurse -Force
}

# PROVENANCE.md
$lines = @('# libass ucrt64 runtime bundle provisioned from MSYS2',
"",
"Provisioning date: $(Get-Date -Format 'yyyy-MM-dd') (local). Source: https://mirror.msys2.org/mingw/ucrt64/",
"Only runtime DLLs, licenses and fonts.conf/conf.d (no headers or tools).",
"",
"| package | version | sha256 |", "|---|---|---|")
foreach ($m in $manifest) { $lines += "| mingw-w64-ucrt-x86_64-$($m.name) | $($m.version) | $($m.sha256) |" }
$lines += @("", "Licenses per package in licenses/. libass: ISC.", "Review the licenses of the dependencies (LGPL fribidi/glib) before distributing with the app.")
[System.IO.File]::WriteAllText((Join-Path $target 'PROVENANCE.md'), ($lines -join "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
Write-Host "Done: $target"
Get-ChildItem (Join-Path $target 'x64') | Measure-Object -Property Length -Sum | ForEach-Object { "DLLs: $($_.Count), bytes: $($_.Sum)" }
