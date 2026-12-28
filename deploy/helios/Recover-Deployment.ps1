$ErrorActionPreference = 'Stop'
$root = 'C:\Users\Public\Desktop\APIBond'
if ($env:COMPUTERNAME -ne 'DESKTOP-2G4A3A8') { throw 'Wrong host' }
$active = Join-Path $root 'deployments\active.json'
if (!(Test-Path -LiteralPath $active)) { return }
$record = Get-Content -LiteralPath $active -Encoding UTF8 -Raw | ConvertFrom-Json
if ($record.runId -notmatch '^\d{8}T\d{6}Z-[0-9a-f]{12}$') { throw 'Invalid deployment journal' }
if ($record.attempts -ge 3) { return }
$task = Get-ScheduledTask -TaskName ('APIBond-Deploy-' + $record.runId) -ErrorAction Stop
if ($task.Actions.Arguments -notlike ('*deployments\' + $record.runId + '\remote.py*')) { throw 'Deployment task identity mismatch' }
if ($task.State -ne 'Running') { Start-ScheduledTask -InputObject $task }
