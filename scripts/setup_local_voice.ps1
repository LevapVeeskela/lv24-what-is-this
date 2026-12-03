# Optional foreground LV24 Voice API bootstrap. Requires trusted LV24 source.
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Source,
    [string]$DataDir = (Join-Path $env:LOCALAPPDATA 'LV24\WhatIsThis\voice-runtime'),
    [ValidateRange(1024,65535)][int]$Port = 3792,
    [switch]$Prepare,
    [switch]$PrepareOnly
)
$ErrorActionPreference = 'Stop'
$sourceDir = (Resolve-Path -LiteralPath $Source).Path
$requirements = Join-Path $sourceDir 'requirements.txt'
if (!(Test-Path -LiteralPath (Join-Path $sourceDir 'app.py') -PathType Leaf) -or
    !(Test-Path -LiteralPath $requirements -PathType Leaf)) {
    throw 'Source must point to the trusted LV24 voice-api directory.'
}
$root = [IO.Path]::GetFullPath($DataDir)
$venv = Join-Path $root 'venv'
$python = Join-Path $venv 'Scripts\python.exe'
$env:HF_HOME = Join-Path $root 'models'
$env:HF_HUB_DISABLE_TELEMETRY = '1'
$env:HF_HUB_DISABLE_IMPLICIT_TOKEN = '1'
$env:WHISPER_MODEL = 'small'
$env:WHISPER_COMPUTE_TYPE = 'int8'
$env:WHISPER_CPU_THREADS = '4'
$env:PYTHONDONTWRITEBYTECODE = '1'
if ($Prepare -or $PrepareOnly) {
    # Explicit opt-in: network access to Python package registry and HF Hub.
    # Never install to the system interpreter or change voice.json.
    $uv = (Get-Command uv.exe -ErrorAction Stop).Source
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    if (!(Test-Path -LiteralPath $python -PathType Leaf)) {
        if (Test-Path -LiteralPath $venv) { throw 'Existing voice venv is incomplete; inspect it first.' }
        & $uv venv --python 3.12 --no-python-downloads $venv
        if ($LASTEXITCODE -ne 0) { throw 'Could not create Python 3.12 environment.' }
    }
    & $uv pip install --python $python -r $requirements
    if ($LASTEXITCODE -ne 0) { throw 'Voice dependency installation failed.' }
    $env:HF_HUB_OFFLINE = '0'
    & $python -c "from faster_whisper.utils import download_model; import os; download_model('small', cache_dir=os.environ['HF_HOME'])"
    if ($LASTEXITCODE -ne 0) { throw 'Whisper Small download failed.' }
}
if (!(Test-Path -LiteralPath $python -PathType Leaf)) {
    throw 'Voice runtime not prepared. Run again with -Prepare.'
}
$env:HF_HUB_OFFLINE = '1'
# Validate the offline runtime before advertising it as ready.
& $python -c "from faster_whisper import WhisperModel; import os; WhisperModel('small', device='cpu', compute_type='int8', cpu_threads=4, download_root=os.environ['HF_HOME'], local_files_only=True)"
if ($LASTEXITCODE -ne 0) { throw 'Offline Whisper validation failed. Inspect the cache or run -Prepare.' }
if ($PrepareOnly) { Write-Output 'VOICE_PREPARE=PASS'; exit 0 }
Write-Output "Local transcription endpoint: http://127.0.0.1:$Port/transcribe"
Write-Output 'Keep this terminal open while using voice input. Ctrl+C stops the service.'
& $python -m uvicorn app:app --app-dir $sourceDir --host 127.0.0.1 --port $Port --no-access-log
exit $LASTEXITCODE
