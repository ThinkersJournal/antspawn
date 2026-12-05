# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Starts `spawn-egress` unattended (docs/RUNNER-NETWORK.md, ROADMAP row 38). Run by the scheduled task
  `scripts/adapter-task.ps1 -Task Egress` registers, as the logged-on user. It never elevates.

.DESCRIPTION
  Runs `spawn-egress --config <Config> --log-dir <LogDir> [--check-sni]` in the foreground and logs what it prints to
  <LogDir>\egress-run.log. Exit 2 (bad config or arguments) and a missing exe are not retried and this script exits 0.
  Any other non-zero exit (a pool address not there yet, a crash) is retried -Retries times, -RetryDelaySeconds apart;
  then the script exits with that code. While the proxy is down no guest has a way out: it fails closed.

.PARAMETER Config   The adapter configuration (TOML).
.PARAMETER Exe      spawn-egress.exe. Default: in C:\Program Files\antspawn.
.PARAMETER LogDir   Deny logs and egress-run.log. Default %LOCALAPPDATA%\antspawn\egress (private to the user).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Config,
    [string]$Exe = 'C:\Program Files\antspawn\spawn-egress.exe',
    [string]$LogDir = (Join-Path $env:LOCALAPPDATA 'antspawn\egress'),
    [switch]$CheckSni,
    [ValidateRange(0, 10)][int]$Retries = 3,
    [ValidateRange(0, 600)][int]$RetryDelaySeconds = 60
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $LogDir | Out-Null
$log = Join-Path $LogDir 'egress-run.log'
function Say([string]$what) { Add-Content -LiteralPath $log -Value ("{0:u} {1}" -f (Get-Date).ToUniversalTime(), $what) }

if (-not (Test-Path -LiteralPath $Exe)) { Say "spawn-egress.exe not found at $Exe"; exit 0 }
$proxyArgs = @('--config', $Config, '--log-dir', $LogDir)
if ($CheckSni) { $proxyArgs += '--check-sni' }
$ErrorActionPreference = 'Continue'   # a native program's stderr is not a script error here
for ($try = 0; ; $try++) {
    Say "starting the proxy (attempt $($try + 1))"
    & $Exe @proxyArgs 2>&1 | ForEach-Object { Say "egress: $_" }
    $code = $LASTEXITCODE
    Say "proxy ended with exit $code"
    if ($code -eq 0 -or $code -eq 2) { exit 0 }
    if ($try -ge $Retries) { exit $code }
    Start-Sleep -Seconds $RetryDelaySeconds
}
