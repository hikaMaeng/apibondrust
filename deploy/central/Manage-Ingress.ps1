[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Prepare', 'Check', 'Enable', 'Disable', 'Status')]
    [string]$Action
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$runtime = Join-Path $repo 'work\live\central-https'
$exe = Join-Path $runtime 'apibond-https.exe'
$marker = Join-Path $repo 'work\live\.apibond\native-https.enabled'
$lease = Join-Path $runtime 'ready'
$taskName = 'ApibondRust-Https-Native'
$account = [Security.Principal.WindowsIdentity]::GetCurrent()
$task = Get-ScheduledTask -TaskName $taskName -TaskPath '\' -ErrorAction SilentlyContinue
$listener = @(Get-NetTCPConnection -LocalPort 18445 -State Listen -ErrorAction SilentlyContinue)
$active = @(Get-NetTCPConnection -LocalPort 443 -State Established -ErrorAction SilentlyContinue)
if ($Action -eq 'Status') {
    [pscustomobject]@{
        NativeTask = $task.State
        NativeListener = $listener.LocalAddress
        NativePID = $listener.OwningProcess
        Enabled = ((Test-Path -LiteralPath $marker) -and [IO.File]::ReadAllText($marker) -ceq 'on')
        ReadyUTC = [IO.File]::GetLastWriteTimeUtc($lease)
        Established443 = $active.Count
        IngressTask = (Get-ScheduledTask -TaskName 'ApibondRust-Https-Ingress' -ErrorAction SilentlyContinue).State
    }
    return
}

if ($Action -eq 'Disable') {
    [IO.File]::WriteAllText($marker, 'off')
    Write-Output 'New TLS connections use NPM. Existing connections drain normally.'
    return
}

function Test-NativeIngress {
    $current = @(Get-NetTCPConnection -LocalPort 18445 -State Listen -ErrorAction SilentlyContinue)
    if ($current.Count -ne 1 -or $current[0].LocalAddress -ne '127.0.0.1' -or
        (Get-Process -Id $current[0].OwningProcess).Path -ne $exe) {
        throw 'Unexpected native listener. No probe sent.'
    }
    if ([IO.File]::GetLastWriteTimeUtc($lease) -lt [DateTime]::UtcNow.AddSeconds(-45)) {
        throw 'No current lease. Check NPM config, certificates, and GF reachability.'
    }
    & python -B (Join-Path $PSScriptRoot 'check_ingress.py')
    if ($LASTEXITCODE -ne 0) { throw 'Native endpoint check failed' }
}

if ($Action -eq 'Prepare') {
    if ($task -and ($task.Actions.Count -ne 1 -or $task.Actions[0].Execute -ne $exe)) {
        throw 'Existing task is not managed by this script.'
    }
    if ($listener.Count -or ($task -and $task.State -eq 'Running')) {
        throw 'Native listener or task already active. Disable, drain and stop before rebuilding.'
    }
    if (Test-Path -LiteralPath $runtime) {
        if ((Get-Item -LiteralPath $runtime).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected runtime reparse point.'
        }
    } else {
        New-Item -ItemType Directory -Path $runtime | Out-Null
    }
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($sid in @($account.User.Value, 'S-1-5-18', 'S-1-5-32-544')) {
        $identity = [Security.Principal.SecurityIdentifier]::new($sid)
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($identity,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
    }
    # Persist only the DACL, without requesting audit privileges on reinstall.
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        [IO.Directory]::SetAccessControl($runtime, $acl)
    } else {
        [IO.FileSystemAclExtensions]::SetAccessControl([IO.DirectoryInfo]::new($runtime), $acl)
    }
    $env:CGO_ENABLED = '0'
    & go -C $PSScriptRoot test ./...
    if ($LASTEXITCODE -ne 0) { throw 'Native tests failed' }
    & go -C $PSScriptRoot build -buildvcs=false -trimpath -ldflags '-H=windowsgui' -o $exe .
    if ($LASTEXITCODE -ne 0) { throw 'Native build failed' }
    $check = Start-Process -FilePath $exe -ArgumentList ('-repo "' + $repo + '" -check') -WindowStyle Hidden -Wait -PassThru
    if ($check.ExitCode -ne 0) { throw 'NPM policy, certificate, key or gateway preflight failed' }
    $start = New-ScheduledTaskAction -Execute $exe -Argument ('-repo "' + $repo + '"') -WorkingDirectory $repo
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $account.Name
    $principal = New-ScheduledTaskPrincipal -UserId $account.Name -LogonType Interactive -RunLevel Limited
    $options = New-ScheduledTaskSettingsSet -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName $taskName -TaskPath '\' -Action $start -Trigger $trigger -Principal $principal -Settings $options -Force | Out-Null
    $started = [DateTime]::UtcNow
    Start-ScheduledTask -TaskName $taskName -TaskPath '\'
    for ($attempt = 0; $attempt -lt 30; $attempt++) {
        Start-Sleep -Seconds 1
        if ([IO.File]::GetLastWriteTimeUtc($lease) -ge $started) { break }
    }
    if ([IO.File]::GetLastWriteTimeUtc($lease) -lt $started) { throw 'Native startup failed' }
}
Test-NativeIngress
if ($Action -eq 'Enable') {
    [IO.File]::WriteAllText($marker, 'on')
    Write-Output 'Native HTTPS enabled for new APIBond connections on updated Python listeners.'
}
