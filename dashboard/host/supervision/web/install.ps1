[CmdletBinding()]
param([int]$WebPort, [int]$BridgePort)
[Console]::OutputEncoding=[Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$account = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$name = 'ApibondRust-Dashboard-Monitor'
$homeDir = Join-Path $env:LOCALAPPDATA 'ApiBond\dashboard-monitor'
$base = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$scriptPath = Join-Path $homeDir 'check.py'
$python = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
$docker = (Get-Command docker.exe -CommandType Application | Select-Object -First 1).Source
$context = & $docker context show
if ($LASTEXITCODE -ne 0) { throw 'Docker context unavailable' }
$endpoint = & $docker context inspect $context --format '{{.Endpoints.docker.Host}}'
if ($LASTEXITCODE -ne 0 -or $endpoint -notlike 'npipe:*') { throw 'Expected a local Docker context' }
if ($WebPort -notin (10000..59999) -or $BridgePort -notin (10000..59999)) { throw 'Invalid port' }
if ((Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue) -or (Test-Path -LiteralPath $homeDir)) {
    throw 'A dashboard monitor already exists'
}
$web = Invoke-RestMethod -Uri "http://127.0.0.1:$WebPort/health" -TimeoutSec 4
if ($web.service -ne 'dashboard' -or $web.status -ne 'ok') { throw 'Unexpected dashboard endpoint' }
$null = New-Item -ItemType Directory -Path $homeDir
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'check.py') -Destination $scriptPath
$settings = @{
    web=$WebPort; bridge=$BridgePort; base=$base; docker=$docker; context=$context
    shell=(Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe')
}
[IO.File]::WriteAllText((Join-Path $homeDir 'dashboard.json'), ($settings | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
$argsLine = '-I -B -X utf8 "{0}"' -f $scriptPath
$action = New-ScheduledTaskAction -Execute (Join-Path (Split-Path -Parent $python) 'pythonw.exe') -Argument $argsLine -WorkingDirectory $homeDir
$principal = New-ScheduledTaskPrincipal -UserId $account -LogonType Interactive -RunLevel Limited
$opts = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -StartWhenAvailable -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 2)
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $account
Register-ScheduledTask -TaskName $name -Action $action -Principal $principal -Trigger $trigger -Settings $opts | Out-Null
Start-ScheduledTask -TaskName $name
