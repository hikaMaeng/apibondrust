[CmdletBinding()]
param([Parameter(Mandatory)][ValidateSet('Runtime','Bridge','Dashboard')][string]$Component)
$ErrorActionPreference = 'Stop'
$root = Join-Path (Split-Path $PSScriptRoot) 'app'
$logs = Join-Path (Split-Path $PSScriptRoot) 'logs'
$python = Join-Path $root 'runtime\python\python.exe'
$web = Join-Path $root 'dashboard\apps\dashboard'
$tag = $Component + '-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
if ($Component -eq 'Runtime') {
    $exe = $python
    $arguments = '"' + (Join-Path $root 'deploy\apibond-live.py') + '" start'
    $cwd = $root
} elseif ($Component -eq 'Bridge') {
    $exe = $python
    $arguments = '-u "' + (Join-Path $root 'dashboard\host\bridge.py') + '" --port 18183'
    $cwd = $root
} else {
    $exe = Join-Path $root 'runtime\node\node.exe'
    $arguments = 'dist/server/index.js'
    $cwd = $web
    foreach ($line in [IO.File]::ReadAllLines((Join-Path $web 'docker\.env'), [Text.Encoding]::UTF8)) {
        if ($line -match '^([A-Z_]+)=(.*)$') { [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], 'Process') }
    }
}
$env:PYTHONUTF8 = '1'
$result = Start-Process -FilePath $exe -ArgumentList $arguments -WorkingDirectory $cwd -WindowStyle Hidden -Wait -PassThru `
    -RedirectStandardOutput (Join-Path $logs "$tag.stdout.log") -RedirectStandardError (Join-Path $logs "$tag.stderr.log")
exit $result.ExitCode
