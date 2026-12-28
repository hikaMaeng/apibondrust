[CmdletBinding()]
param([Parameter(Mandatory)][string]$ResultFile)
$ErrorActionPreference = 'Stop'
$ports = @(8889,23765,18781)
$central = '192.168.0.6'
$gf = '192.168.0.128'
$registry = 'HKLM:\SYSTEM\CurrentControlSet\Services\PortProxy\v4tov4\tcp'
$report = [Collections.Generic.List[string]]::new()
try {
    if ($env:COMPUTERNAME -ne 'hikaTR' -or -not (Get-NetIPAddress -AddressFamily IPv4 -IPAddress $central -ErrorAction SilentlyContinue)) {
        throw 'Wrong host or network address'
    }
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator rights required' }
    if ((Get-Service iphlpsvc).Status -ne 'Running') { throw 'IP Helper service is not running' }
    foreach ($port in $ports) {
        $name = "$central/$port"
        $targetPort = if ($port -eq 8889) { 8890 } else { $port }
        $desired = "127.0.0.1/$targetPort"
        $entry = (Get-ItemProperty -LiteralPath $registry -Name $name -ErrorAction SilentlyContinue).$name
        if ($entry -and $entry -ne $desired) { throw "Unrelated existing port proxy on $central`:$port" }
        $listeners = @(Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction SilentlyContinue)
        $direct = @($listeners | Where-Object LocalAddress -in $central,'0.0.0.0')
        if (-not $entry -and -not $direct) {
            & netsh.exe interface portproxy add v4tov4 "listenaddress=$central" "listenport=$port" 'connectaddress=127.0.0.1' "connectport=$targetPort" | Out-Null
            if ($LASTEXITCODE) { throw "Port proxy creation failed for $port" }
            $report.Add("Added $central`:$port -> 127.0.0.1:$targetPort")
        } else {
            $report.Add("Existing listener or port proxy for $port retained")
        }
        $ruleName = "APIBond GF backend TCP $port"
        $rule = Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue
        if ($rule) {
            $addresses = $rule | Get-NetFirewallAddressFilter
            $portFilter = $rule | Get-NetFirewallPortFilter
            if ($rule.Direction -ne 'Inbound' -or $rule.Action -ne 'Allow' -or $rule.Enabled -ne 'True' -or
                $addresses.LocalAddress -ne $central -or $addresses.RemoteAddress -ne $gf -or $portFilter.LocalPort -ne "$port" -or $portFilter.Protocol -ne 'TCP') {
                throw "Existing firewall rule $ruleName differs"
            }
        } else {
            New-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Action Allow -Protocol TCP `
                -LocalAddress $central -RemoteAddress $gf -LocalPort $port | Out-Null
            $report.Add("Allowed GF TCP $port")
        }
    }
    $report.Add('SUCCESS')
} catch {
    $report.Add('FAILED: ' + $_.Exception.Message)
    throw
} finally {
    [IO.File]::WriteAllLines($ResultFile,$report,[Text.UTF8Encoding]::new($false))
}
