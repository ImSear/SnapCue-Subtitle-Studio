# Lists the PE dependencies (import table) of a DLL, optionally as a transitive chain
# inside a directory. Usage:
#   powershell -File scripts\Get-PEImports.ps1 -Path <dll> [-Dir <folder of DLLs>]
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [string]$Dir
)

function Get-PEImports([string]$file) {
    $bytes = [System.IO.File]::ReadAllBytes($file)
    if ($bytes.Length -lt 0x40) { return @() }
    $peOff = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($bytes[$peOff] -ne 0x50 -or $bytes[$peOff + 1] -ne 0x45) { throw "Not a PE file: $file" }
    $numSections = [BitConverter]::ToUInt16($bytes, $peOff + 6)
    $optSize = [BitConverter]::ToUInt16($bytes, $peOff + 20)
    $magic = [BitConverter]::ToUInt16($bytes, $peOff + 24)
    $ddOff = if ($magic -eq 0x20B) { $peOff + 24 + 112 } else { $peOff + 24 + 96 }
    $importRva = [BitConverter]::ToUInt32($bytes, $ddOff + 8)
    if ($importRva -eq 0) { return @() }
    $secOff = $peOff + 24 + $optSize
    $sections = @()
    for ($i = 0; $i -lt $numSections; $i++) {
        $o = $secOff + $i * 40
        $sections += [pscustomobject]@{
            VA      = [BitConverter]::ToUInt32($bytes, $o + 12)
            VSize   = [BitConverter]::ToUInt32($bytes, $o + 8)
            RawSize = [BitConverter]::ToUInt32($bytes, $o + 16)
            RawPtr  = [BitConverter]::ToUInt32($bytes, $o + 20)
        }
    }
    function RvaToOff([uint32]$rva) {
        foreach ($s in $sections) {
            if ($rva -ge $s.VA -and $rva -lt ($s.VA + [Math]::Max($s.VSize, $s.RawSize))) {
                return [int]($rva - $s.VA + $s.RawPtr)
            }
        }
        return -1
    }
    $names = @()
    $o = RvaToOff $importRva
    if ($o -lt 0) { return @() }
    while ($true) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $o + 12)
        $oft = [BitConverter]::ToUInt32($bytes, $o + 0)
        $ft = [BitConverter]::ToUInt32($bytes, $o + 16)
        if ($nameRva -eq 0 -and $oft -eq 0 -and $ft -eq 0) { break }
        $no = RvaToOff $nameRva
        if ($no -lt 0) { break }
        $end = $no
        while ($bytes[$end] -ne 0) { $end++ }
        $names += [System.Text.Encoding]::ASCII.GetString($bytes, $no, $end - $no)
        $o += 20
    }
    return $names
}

$root = (Get-Item $Path).FullName
"## $([System.IO.Path]::GetFileName($root))"
$direct = Get-PEImports $root
$direct | ForEach-Object { "  $_" }

if ($Dir) {
    $known = @{}
    Get-ChildItem $Dir -Filter *.dll | ForEach-Object { $known[$_.Name.ToLowerInvariant()] = $_.FullName }
    $queue = New-Object System.Collections.Queue
    $direct | ForEach-Object { $queue.Enqueue($_) }
    $seen = @{}
    $missing = @()
    while ($queue.Count -gt 0) {
        $name = $queue.Dequeue()
        $key = $name.ToLowerInvariant()
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        if ($key -match '^(kernel32|user32|gdi32|advapi32|ole32|oleaut32|shell32|shlwapi|ws2_32|dwrite|d2d1|usp10|winmm|version|bcrypt|ncrypt|secur32|iphlpapi|crypt32|wintrust|dbghelp|msvcrt|api-ms-|ext-ms-)') { continue }
        if ($known.ContainsKey($key)) {
            $sub = Get-PEImports $known[$key]
            $sub | ForEach-Object { if (-not $seen.ContainsKey($_.ToLowerInvariant())) { $queue.Enqueue($_) } }
        }
        else {
            $missing += $name
        }
    }
    ""
    if ($missing.Count -eq 0) { "No missing dependencies within $Dir" }
    else { "DLLs not present in ${Dir}:"; $missing | Sort-Object -Unique | ForEach-Object { "  $_" } }
}
