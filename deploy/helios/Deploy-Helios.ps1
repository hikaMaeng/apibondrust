[CmdletBinding()]
param(
    [switch]$Prepare,
    [switch]$CheckCandidate,
    [switch]$Rebuild,
    [switch]$CheckOnly,
    [switch]$Rehearse,
    [string]$ResumeRun
)
& (Join-Path $PSScriptRoot 'Deploy-GF.ps1') @PSBoundParameters
exit $LASTEXITCODE
