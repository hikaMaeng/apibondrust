$ErrorActionPreference = 'Stop'
$remote = @'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($env:COMPUTERNAME -ne 'DESKTOP-2G4A3A8') { throw 'Wrong host' }
$root = 'C:\Users\Public\Desktop\APIBond\app'
& "$root\runtime\python\python.exe" "$root\deploy\apibond-live.py" status
if ($LASTEXITCODE) { throw 'Runtime status failed' }
Get-ScheduledTask -TaskName 'APIBond-GF-*' | ForEach-Object {
    [pscustomobject]@{
        Task = $_.TaskName
        State = $_.State
        Trigger = $_.Triggers.CimClass.CimClassName
        Account = $_.Principal.UserId
    }
} | Format-Table -AutoSize
Get-NetTCPConnection -State Listen | Where-Object LocalPort -in 7400,18180,18181,18182,18183,18094,18095,18197 | Sort-Object LocalPort | Format-Table LocalAddress,LocalPort,OwningProcess
$models = Invoke-RestMethod 'http://127.0.0.1:18180/v1/models' -TimeoutSec 8
Write-Output ('Gateway models: ' + $models.data.Count)
$health = Invoke-RestMethod 'http://127.0.0.1:18182/health' -TimeoutSec 8
Write-Output ('Dashboard health: ' + $health.status)
foreach ($port in 18094,18095,18197) {
    $code = & curl.exe -s --max-time 12 -o NUL -w '%{http_code}' "http://127.0.0.1:$port/health"
    Write-Output ("Adapter $port HTTP $code")
}
'@
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($remote))
& ssh.exe -i "$env:USERPROFILE\.ssh\id_ed25519" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=5 gf powershell -NoProfile -EncodedCommand $encoded
if ($LASTEXITCODE) { throw 'GF status check failed' }
