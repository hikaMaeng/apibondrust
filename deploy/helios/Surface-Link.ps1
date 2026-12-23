$ErrorActionPreference = 'Stop'
$ssh = (Get-Command ssh.exe -CommandType Application | Select-Object -First 1).Source
$arguments = @('-N','-T','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ExitOnForwardFailure=yes','-o','ConnectTimeout=5','-o','ServerAliveInterval=15','-o','ServerAliveCountMax=3','-L','127.0.0.1:18196:127.0.0.1:18196','hika0@192.168.0.2')
while ($true) {
    Start-Process -FilePath $ssh -ArgumentList $arguments -WindowStyle Hidden -Wait
    Start-Sleep -Seconds 10
}
