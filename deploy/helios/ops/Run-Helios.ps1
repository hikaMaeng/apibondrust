param([Parameter(Mandatory)][ValidateSet('Runtime','Bridge','Dashboard')][string]$Component)
& (Join-Path $PSScriptRoot 'Run-GF.ps1') -Component $Component
