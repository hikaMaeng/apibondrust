param([Parameter(Mandatory)][ValidateSet('ipad-ocr','ipad-services','surface-ocr')][string]$Adapter)
$ErrorActionPreference = 'Stop'
$root = Join-Path (Split-Path $PSScriptRoot) 'app'
$logs = Join-Path (Split-Path $PSScriptRoot) 'logs'
$python = Join-Path $root 'runtime\python\python.exe'
$env:PYTHONUTF8 = '1'
$env:Path = (Join-Path $root 'runtime\ffmpeg') + ';' + $env:Path
$entry = @{ 'ipad-ocr' = 'bridge.py'; 'ipad-services' = 'services.py'; 'surface-ocr' = 'run.py' }[$Adapter]
$cwd = Join-Path $root "adapters\$Adapter"
$tag = $Adapter + '-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
$result = Start-Process -FilePath $python -ArgumentList @('-u', $entry) -WorkingDirectory $cwd -WindowStyle Hidden -Wait -PassThru `
    -RedirectStandardOutput (Join-Path $logs "$tag.stdout.log") -RedirectStandardError (Join-Path $logs "$tag.stderr.log")
exit $result.ExitCode
