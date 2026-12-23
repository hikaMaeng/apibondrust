$ErrorActionPreference = 'Stop'
$ports = @{
    18196 = 18196
}
$ssh = (Get-Command ssh.exe -CommandType Application | Select-Object -First 1).Source
$arguments = @('-N','-T','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ExitOnForwardFailure=yes','-o','ConnectTimeout=5','-o','ServerAliveInterval=15','-o','ServerAliveCountMax=3')
foreach ($entry in $ports.GetEnumerator()) {
    $arguments += @('-R', ('127.0.0.1:{0}:127.0.0.1:{1}' -f $entry.Key,$entry.Value))
}
$arguments += 'helios'
while ($true) {
    Start-Process -FilePath $ssh -ArgumentList $arguments -WindowStyle Hidden -Wait
    Start-Sleep -Seconds 5
}
