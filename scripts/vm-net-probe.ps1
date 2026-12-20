# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Runs INSIDE a runner VM (Invoke-Command -FilePath, by examples/vm_net_probe.rs): what the guest can reach (ROADMAP row 44).
  Prints one line per check and changes nothing but two short-lived listeners of its own.

.DESCRIPTION
  Every "closed" line needs the positive control to mean anything: the same TCP and UDP checks are first run against listeners
  the guest opens on its own address. A port on the host is "closed" whether a filter dropped it or nothing listens there, so
  read the host's listening ports beside this output.
#>
param(
    [Parameter(Mandatory)][string]$Proxy,          # ip:port, this slot's
    [Parameter(Mandatory)][string[]]$HostAddresses, # other addresses of the host (other slots, the LAN address)
    # Third POSITIONAL parameter on purpose: the host passes (proxy, others, flag) by position, so this must come before $Ports.
    # '1' (ROADMAP row 46): also run a process the way the runner would, with and without the proxy set. Off by default.
    [string]$RunnerCheck = '0',
    [int[]]$Ports = @(22, 53, 80, 135, 139, 443, 445, 2179, 3128, 3129, 3389, 5357, 5985, 9962, 49664),
    [string]$RunnerExe = 'C:\runner\bin\Runner.Listener.exe',
    [string]$RunnerArgs = '--check --url https://github.com/ThinkersJournal --pat none'
)
$ErrorActionPreference = 'Stop'

function Test-Tcp([string]$Address, [int]$Port) {
    $c = New-Object Net.Sockets.TcpClient
    try {
        if ($c.ConnectAsync($Address, $Port).Wait(2000) -and $c.Connected) { return 'OPEN' }
        return 'closed'
    } catch { return 'closed' } finally { $c.Close() }
}

# One DNS A query for example.com; 'ANSWER' if anything comes back.
function Test-Udp([string]$Address, [int]$Port) {
    $q = [byte[]](0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 7) + [Text.Encoding]::ASCII.GetBytes('example') + [byte[]](3) + [Text.Encoding]::ASCII.GetBytes('com') + [byte[]](0, 0, 1, 0, 1)
    $u = New-Object Net.Sockets.UdpClient
    try {
        $u.Client.ReceiveTimeout = 2000
        [void]$u.Send($q, $q.Length, $Address, $Port)
        $from = New-Object Net.IPEndPoint ([Net.IPAddress]::Any), 0
        [void]$u.Receive([ref]$from)
        return 'ANSWER'
    } catch { return 'none' } finally { $u.Close() }
}

function Test-Connect([string]$Target) {
    $ip, $port = $Proxy -split ':'
    $c = New-Object Net.Sockets.TcpClient
    try {
        if (-not ($c.ConnectAsync($ip, [int]$port).Wait(3000) -and $c.Connected)) { return 'proxy unreachable' }
        $s = $c.GetStream()
        $s.ReadTimeout = 10000
        $b = [Text.Encoding]::ASCII.GetBytes("CONNECT ${Target}:443 HTTP/1.1`r`nHost: ${Target}:443`r`n`r`n")
        $s.Write($b, 0, $b.Length)
        return (New-Object IO.StreamReader($s)).ReadLine()
    } catch { return 'proxy unreachable' } finally { $c.Close() }
}

# Bytes through the tunnel: CONNECT, then TLS to the target and one small GET, counting what came back.
function Test-Tunnel([string]$Target) {
    $ip, $port = $Proxy -split ':'
    $c = New-Object Net.Sockets.TcpClient
    try {
        if (-not ($c.ConnectAsync($ip, [int]$port).Wait(3000) -and $c.Connected)) { return 'proxy unreachable' }
        $n = $c.GetStream()
        $n.ReadTimeout = 15000
        $b = [Text.Encoding]::ASCII.GetBytes("CONNECT ${Target}:443 HTTP/1.1`r`nHost: ${Target}:443`r`n`r`n")
        $n.Write($b, 0, $b.Length)
        $head = ''
        while ($head -notmatch "`r`n`r`n") { $x = $n.ReadByte(); if ($x -lt 0) { return "closed in the proxy reply: $head" }; $head += [char]$x }
        $status = ($head -split "`r`n")[0]
        if ($status -notmatch ' 200') { return "no tunnel: $status" }
        $tls = New-Object Net.Security.SslStream ($n, $false)
        $tls.AuthenticateAsClient($Target)
        $req = [Text.Encoding]::ASCII.GetBytes("GET /zen HTTP/1.1`r`nHost: ${Target}`r`nUser-Agent: antspawn-net-probe`r`nConnection: close`r`n`r`n")
        $tls.Write($req, 0, $req.Length)
        $buf = New-Object byte[] 4096
        $got = 0; $first = $null
        while (($r = $tls.Read($buf, 0, $buf.Length)) -gt 0) { if ($null -eq $first) { $first = ([Text.Encoding]::ASCII.GetString($buf, 0, $r) -split "`r`n")[0] }; $got += $r }
        return "tunnel $status; tls ok; reply '$first'; $got bytes back"
    } catch { return "failed: $($_.Exception.Message)" } finally { $c.Close() }
}

# Runs $Exe with $Arguments in a child whose environment has (or lacks) the proxy variables, prints at most 12 lines of what it
# said and its exit code. Nothing is registered, written or kept: the check only talks to the network (row 46).
function Test-Process([string]$Exe, [string]$Arguments, [string]$ProxyUrl) {
    if (-not (Test-Path -LiteralPath $Exe)) { return "not found: $Exe" }
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = $Arguments
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($v in 'HTTPS_PROXY', 'https_proxy', 'HTTP_PROXY', 'http_proxy') { [void]$psi.Environment.Remove($v) }
    if ($ProxyUrl) { $psi.Environment['HTTPS_PROXY'] = $ProxyUrl; $psi.Environment['https_proxy'] = $ProxyUrl }
    $p = [Diagnostics.Process]::Start($psi)
    $out = $p.StandardOutput.ReadToEndAsync()
    $err = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(60000)) { $p.Kill(); return 'timed out after 60 s (killed)' }
    $text = ($out.Result + "`n" + $err.Result) -split "`r?`n" | Where-Object { $_.Trim() } | Select-Object -First 12
    return "exit $($p.ExitCode); " + ($text -join ' | ')
}

function Test-Ping([string]$Address) {
    try { if ((New-Object Net.NetworkInformation.Ping).Send($Address, 2000).Status -eq 'Success') { return 'ANSWER' } } catch { }
    return 'none'
}

$me = (Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -ne '127.0.0.1' }).IPAddress
"guest address: $($me -join ',')"
"guest default routes: $(@(Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue).Count)"
"guest dns servers: $(@(Get-DnsClientServerAddress -AddressFamily IPv4 | ForEach-Object { $_.ServerAddresses }).Count)"

# positive controls
$tl = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Parse($me)), 45999
$tl.Start()
"control tcp own listener: $(Test-Tcp $me 45999)"
$tl.Stop()
"control tcp after stop: $(Test-Tcp $me 45999)"
$ul = New-Object Net.Sockets.UdpClient (New-Object Net.IPEndPoint ([Net.IPAddress]::Parse($me)), 45998)
$job = $ul.ReceiveAsync()
$s = New-Object Net.Sockets.UdpClient
[void]$s.Send([byte[]](1), 1, $me, 45998)
"control udp own listener: $(if ($job.Wait(2000)) { 'ANSWER' } else { 'none' })"
$s.Close(); $ul.Close()
"control ping own address: $(Test-Ping $me)"

foreach ($t in 'api.github.com', 'example.com') { "proxy CONNECT ${t}: $(Test-Connect $t)" }
"proxy tunnel api.github.com: $(Test-Tunnel 'api.github.com')"
foreach ($a in '1.1.1.1', '140.82.112.6', '8.8.8.8') { "direct tcp ${a}:443: $(Test-Tcp $a 443)" }
foreach ($a in @(($Proxy -split ':')[0]) + $HostAddresses) {
    $open = @(foreach ($p in $Ports) { if ((Test-Tcp $a $p) -eq 'OPEN') { $p } })
    "host $a tcp open of $($Ports -join '/'): $(if ($open.Count) { $open -join ',' } else { 'none' })"
    "host $a udp 53: $(Test-Udp $a 53)"
    "host $a ping: $(Test-Ping $a)"
}
foreach ($a in '1.1.1.1', '8.8.8.8') { "direct udp ${a}:53: $(Test-Udp $a 53)" }
"dns name lookup: $(try { [Net.Dns]::GetHostAddresses('example.com') | Out-Null; 'RESOLVED' } catch { 'failed' })"

if ($RunnerCheck -eq '1') {
    "runner check with proxy http://${Proxy}: $(Test-Process $RunnerExe $RunnerArgs "http://$Proxy")"
    "runner check with no proxy: $(Test-Process $RunnerExe $RunnerArgs '')"
}
