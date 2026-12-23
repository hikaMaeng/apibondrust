[CmdletBinding()]
param([switch]$BridgeOnly, [switch]$DockerDevelopment)

$ErrorActionPreference = 'Stop'
$base = $PSScriptRoot
if (-not $BridgeOnly -and -not $DockerDevelopment) {
    & (Join-Path (Split-Path $base) 'deploy/helios/Deploy-Helios.ps1')
    exit $LASTEXITCODE
}
$dockerDir = Join-Path $base 'apps/dashboard/docker'
$envFile = Join-Path $dockerDir '.env'
$bridgeScript = Join-Path $base 'host/bridge.py'
$python = Get-Command python.exe -CommandType Application | Select-Object -First 1 -ExpandProperty Source
$state = Join-Path $base 'work'
$utf8 = [Text.UTF8Encoding]::new($false)

[void](New-Item -ItemType Directory -Force -Path $state)
$lock = [IO.File]::Open((Join-Path $state 'launch.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    if (-not (Test-Path -LiteralPath $envFile)) {
        Copy-Item -LiteralPath (Join-Path $dockerDir 'env.defaults') -Destination $envFile
    }
    $settings = [IO.File]::ReadAllText($envFile, $utf8)
    $original = $settings
    if ($settings -notmatch '(?m)^APIBOND_BRIDGE_URL=([^\r\n]+)') {
        $default = (Get-Content -LiteralPath (Join-Path $dockerDir 'env.defaults') -Encoding UTF8 |
            Where-Object { $_ -like 'APIBOND_BRIDGE_URL=*' })
        $settings = $settings.TrimEnd() + "`n$default`n"
    }
    if ($settings -notmatch '(?m)^APIBOND_BRIDGE_URL=(http://host\.docker\.internal:([0-9]+))\r?$') {
        throw 'APIBOND_BRIDGE_URL must point to host.docker.internal and an explicit port'
    }
    $bridgePort = [int]$Matches[2]
    if ($bridgePort -lt 10000 -or $bridgePort -gt 59999) {
        throw 'Bridge port must be between 10000 and 59999'
    }
    if ($settings -notmatch '(?m)^APIBOND_BRIDGE_TOKEN=') {
        $bytes = [byte[]]::new(32)
        $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
        try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
        $newToken = [Convert]::ToBase64String($bytes).TrimEnd('=').Replace('+','-').Replace('/','_')
        $settings = $settings.TrimEnd() + "`nAPIBOND_BRIDGE_TOKEN=$newToken`n"
    }
    if ($settings -ne $original) {
        $temp = Join-Path $dockerDir ('.env.' + [Guid]::NewGuid().ToString('N'))
        [IO.File]::WriteAllText($temp, $settings, $utf8)
        [IO.File]::Replace($temp, $envFile, $temp + '.previous')
        [IO.File]::Delete($temp + '.previous')
    }
    if ($settings -notmatch '(?m)^APIBOND_BRIDGE_TOKEN=([A-Za-z0-9_-]{43})\r?$') {
        throw 'The native bridge token is invalid'
    }
    $headers = @{ Authorization = 'Bearer ' + $Matches[1] }
    $ping = "http://127.0.0.1:$bridgePort/ping"

    function Test-Bridge {
        try {
            $reply = Invoke-RestMethod -Uri $ping -Headers $headers -TimeoutSec 2
            return $reply.service -eq 'apibond-dashboard-bridge'
        } catch {
            return $false
        }
    }

    if (-not (Test-Bridge)) {
        $arguments = @('-u', ('"' + $bridgeScript + '"'), '--port', $bridgePort)
        $child = Start-Process -FilePath $python -ArgumentList $arguments -WorkingDirectory $base `
            -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $state 'bridge.stdout.log') `
            -RedirectStandardError (Join-Path $state 'bridge.stderr.log')
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while (-not (Test-Bridge)) {
            Start-Sleep -Milliseconds 250
            if ($child.HasExited -or $clock.Elapsed.TotalSeconds -gt 8) {
                throw 'Native bridge did not become ready. See dashboard/work/bridge.stderr.log'
            }
        }
        [IO.File]::WriteAllText((Join-Path $state 'bridge.pid'), [string]$child.Id, $utf8)
    }
    Write-Output "Native dashboard bridge ready at 127.0.0.1:$bridgePort"
} finally {
    $lock.Dispose()
}

if (-not $BridgeOnly) {
    $gitCommand = Get-Command git.exe -CommandType Application | Select-Object -First 1 -ExpandProperty Source
    $gitBash = Join-Path (Split-Path (Split-Path $gitCommand)) 'bin/bash.exe'
    if (Test-Path -LiteralPath $gitBash) {
        $env:Path = "$(Split-Path $gitBash);$env:Path"
    }
    Push-Location -LiteralPath $base
    try {
        npm.cmd run deploy:docker dashboard
        if ($LASTEXITCODE -ne 0) { throw "Dashboard deploy failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}
