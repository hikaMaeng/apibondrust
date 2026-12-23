$ErrorActionPreference = 'Stop'
$ssh = (Get-Command ssh.exe -CommandType Application | Select-Object -First 1).Source
$arguments = @('-N','-T','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ExitOnForwardFailure=yes','-o','ConnectTimeout=5','-o','ServerAliveInterval=15','-o','ServerAliveCountMax=3','-L','0.0.0.0:18180:127.0.0.1:18180','-L','127.0.0.1:18182:127.0.0.1:18182','helios')
while ($true) {
    Start-Process -FilePath $ssh -ArgumentList $arguments -WindowStyle Hidden -Wait
    Start-Sleep -Seconds 5
}
