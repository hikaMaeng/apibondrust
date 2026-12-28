[CmdletBinding()]
param(
    [switch]$Prepare,
    [switch]$CheckCandidate,
    [switch]$Rebuild,
    [switch]$CheckOnly,
    [switch]$Rehearse,
    [string]$ResumeRun
)
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
$nodeRoot = Join-Path $PSScriptRoot '..\..\work\helios-deploy\toolchain\node-v26.4.0-win-x64'
if (Test-Path -LiteralPath (Join-Path $nodeRoot 'node.exe')) {
    $env:Path = (Resolve-Path -LiteralPath $nodeRoot).Path + ';' + $env:Path
}
$python = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
$arguments = @((Join-Path $PSScriptRoot 'deploy.py'))
if ($Prepare) { $arguments += '--prepare' }
if ($CheckCandidate) { $arguments += '--check-candidate' }
if ($Rebuild) { $arguments += '--rebuild' }
if ($CheckOnly) { $arguments += '--check-only' }
if ($Rehearse) { $arguments += '--rehearse' }
if ($ResumeRun) { $arguments += @('--resume-run', $ResumeRun) }
& $python @arguments
exit $LASTEXITCODE
