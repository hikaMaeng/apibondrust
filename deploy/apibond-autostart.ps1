[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Register', 'Unregister', 'Status', 'Run')]
    [string] $Action,
    [string] $Python
)

$ErrorActionPreference = 'Stop'
$taskName = 'ApibondRust-Production-Logon'
$taskPath = '\'
$root = Split-Path -Parent $PSScriptRoot
$account = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$scriptPath = $PSCommandPath
$manager = Join-Path $root 'deploy\apibond-live.py'
$live = Join-Path $root 'work\live'

function Get-OwnedTask {
    $item = Get-ScheduledTask -TaskName $taskName -TaskPath $taskPath -ErrorAction SilentlyContinue
    if ($null -ne $item) {
        $actions = @($item.Actions)
        $expected = '"{0}" -Action Run' -f $scriptPath
        if ($actions.Count -ne 1 -or -not $actions[0].Arguments.Contains($expected)) {
            throw "Task $taskName is already owned by another launcher."
        }
    }
    return $item
}

function Resolve-Python {
    if (-not $Python) {
        return (Get-Command python.exe -CommandType Application | Select-Object -First 1).Source
    }
    return (Get-Item -LiteralPath $Python).FullName
}

function Show-Status {
    $task = Get-OwnedTask
    if ($null -eq $task) {
        [pscustomobject]@{ Name = $taskName; Registered = $false }
        return
    }
    $info = Get-ScheduledTaskInfo -InputObject $task
    [pscustomobject]@{
        Name = $taskName
        Registered = $true
        State = $task.State.ToString()
        User = $task.Principal.UserId
        LogonType = $task.Principal.LogonType.ToString()
        TriggerClass = $task.Triggers[0].CimClass.CimClassName
        LastRunTime = $info.LastRunTime
        LastTaskResult = $info.LastTaskResult
    }
}

switch ($Action) {
    'Register' {
        $null = Get-OwnedTask
        $pythonExe = Resolve-Python
        $stateFile = Join-Path $live 'managed-runtime.json'
        $state = Get-Content -LiteralPath $stateFile -Encoding UTF8 -Raw | ConvertFrom-Json
        foreach ($component in @('server', 'worker', 'gateway')) {
            if (-not $state.releases.$component) { throw "Select the installed release for $component first." }
        }
        $shell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        $argument = '-NoProfile -NonInteractive -WindowStyle Hidden -File "{0}" -Action Run -Python "{1}"' -f $scriptPath, $pythonExe
        $taskAction = New-ScheduledTaskAction -Execute $shell -Argument $argument -WorkingDirectory $root
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $account
        $principal = New-ScheduledTaskPrincipal -UserId $account -LogonType Interactive -RunLevel Limited
        $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Minutes 3) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskName $taskName -TaskPath $taskPath -Action $taskAction -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
        Show-Status
    }
    'Unregister' {
        if ($null -ne (Get-OwnedTask)) {
            Unregister-ScheduledTask -TaskName $taskName -TaskPath $taskPath -Confirm:$false
        }
        Show-Status
    }
    'Status' {
        Show-Status
    }
    'Run' {
        $pythonExe = Resolve-Python
        $logs = Join-Path $live 'runtime-logs'
        New-Item -Path $logs -ItemType Directory -Force | Out-Null
        $tag = 'logon-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff')
        $processParams = @{
            FilePath = $pythonExe
            ArgumentList = ('"{0}" start' -f $manager)
            WorkingDirectory = $root
            WindowStyle = 'Hidden'
            Wait = $true
            PassThru = $true
            RedirectStandardOutput = (Join-Path $logs "$tag.stdout.log")
            RedirectStandardError = (Join-Path $logs "$tag.stderr.log")
        }
        $process = Start-Process @processParams
        exit $process.ExitCode
    }
}
