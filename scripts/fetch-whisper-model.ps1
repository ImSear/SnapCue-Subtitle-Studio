# Downloads a GGML Whisper model (transcription) or a Silero VAD model for local
# voice activity (phase 7).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-whisper-model.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-whisper-model.ps1 -Model base
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-whisper-model.ps1 -Model small -Out "C:\path"
#   powershell -ExecutionPolicy Bypass -File scripts\fetch-whisper-model.ps1 -Vad
#
# Transcription models (names from ggerganov/whisper.cpp on Hugging Face):
#   tiny (74 MiB), base (142 MiB), small (466 MiB), medium (1.5 GiB),
#   large-v3-turbo (1.5 GiB) and their .en variants (English only).
# VAD model (ggml-org/whisper-vad): silero-v5.1.2 (885 KiB) and silero-v6.2.0.
#   The whisper.cpp VAD is enabled with `-Vad`; without it the app uses its energy-based VAD.
# Default destination: runtime\downloads\whisper-models\<file>.bin
param(
    [string]$Model = "tiny",
    [switch]$Vad,
    [string]$VadModel = "silero-v5.1.2",
    [string]$Out = "",
    [switch]$Force
)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) {
    $Out = Join-Path $root "runtime\downloads\whisper-models"
}

# SHA256 of the published models (verified on download). Models that are not in the table
# are downloaded without verification (with a warning).
$known = @{
    "tiny"  = "BE07E048E1E599AD46341C8D2A135645097A538221678B7ACDD1B1919C6E1B21"
    "base"  = "60ED5BC3DD14EEA856493D334349B405782DDCAF0028D4B5DF4088345FBA2EFE"
    "small" = "1BE3A9B2063867B937E64E2EC7483364A79917E157FA98C5D94B5C1FFFEA987B"
}
$knownVad = @{
    "silero-v5.1.2" = "29940D98D42B91FBD05CE489F3ECF7C72F0A42F027E4875919A28FB4C04EA2CF"
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null

function Get-Model([string]$Name, [string]$Url, [string]$Dest, [hashtable]$Table, [string]$Key) {
    if ((Test-Path -LiteralPath $Dest) -and -not $Force) {
        Write-Host "already exists: $Dest"
    } else {
        Write-Host "downloading $Url"
        Invoke-WebRequest -Uri $Url -OutFile $Dest -TimeoutSec 3600
    }
    $hash = (Get-FileHash -LiteralPath $Dest -Algorithm SHA256).Hash
    if ($Table.ContainsKey($Key)) {
        $expected = $Table[$Key]
        if ($hash -ne $expected) {
            Remove-Item -LiteralPath $Dest -Force
            throw "SHA256 mismatch for $Name (expected $expected, got $hash); file deleted"
        }
        Write-Host "SHA256 verified: $hash"
    } else {
        Write-Host "warning: '$Key' has no SHA256 in the table; computed hash: $hash"
    }
    $item = Get-Item -LiteralPath $Dest
    "model: {0} ({1:N1} MiB)" -f $item.FullName, ($item.Length / 1MB)
}

if ($Vad) {
    $file = "ggml-$VadModel.bin"
    $url = "https://huggingface.co/ggml-org/whisper-vad/resolve/main/$file"
    $dest = Join-Path $Out $file
    Get-Model $file $url $dest $knownVad $VadModel
    Write-Host "Enable the whisper.cpp VAD with -Vad; without a model the app uses its energy-based VAD."
} else {
    $file = "ggml-$Model.bin"
    $url = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/$file"
    $dest = Join-Path $Out $file
    Get-Model $file $url $dest $known $Model
    Write-Host "The application looks for it in SEARSUB_WHISPER_MODEL, in %LOCALAPPDATA%\SearSubAI\models\whisper and in runtime\downloads\whisper-models."
}
