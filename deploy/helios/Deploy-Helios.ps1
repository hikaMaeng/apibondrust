[CmdletBinding()]
param(
    [switch]$CheckOnly,
    [switch]$Rehearse,
    [string]$ResumeRun
)
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
$python = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
$arguments = @((Join-Path $PSScriptRoot 'deploy.py'))
if ($CheckOnly) { $arguments += '--check-only' }
if ($Rehearse) { $arguments += '--rehearse' }
if ($ResumeRun) { $arguments += @('--resume-run', $ResumeRun) }
& $python @arguments
exit $LASTEXITCODE
