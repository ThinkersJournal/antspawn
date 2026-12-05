# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Starts `spawn-egress` unattended (docs/RUNNER-NETWORK.md, ROADMAP row 38). Run by the scheduled task `scripts/egress-task.ps1`
  registers, as the logged-on user. It never elevates.

.DESCRIPTION
  Runs `spawn-egress --config <Config> --log-dir <LogDir> --check-sni` in the foreground; its output goes to egress-run.log.
  Exit 2 (config, approval or usage error) does not fix itself, so this script exits 0 and the task does NOT restart it.
  Any other non-zero code (1: an address cannot be bound yet; a crash) is passed on, so Task Scheduler restarts it.

.PARAMETER Config  The adapter configuration (TOML) whose groups carry `egress_listen`.
.PARAMETER Exe     spawn-egress.exe. Default: in C:\Program Files\antspawn.
.PARAMETER LogDir  Deny logs and egress-run.log. Default %LOCALAPPDATA%\antspawn\egress (private to the user).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Config,
    [string]$Exe = 'C:\Program Files\antspawn\spawn-egress.exe',
    [string]$LogDir = (Join-Path $env:LOCALAPPDATA 'antspawn\egress')
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $LogDir | Out-Null
$log = Join-Path $LogDir 'egress-run.log'

function Say([string]$what) { Add-Content -LiteralPath $log -Value ("{0:u} {1}" -f (Get-Date).ToUniversalTime(), $what) }

if (-not (Test-Path -LiteralPath $Exe)) { Say "spawn-egress.exe not found at $Exe"; exit 0 }
$ErrorActionPreference = 'Continue'   # a native program's stderr is not a script error here
Say 'starting spawn-egress'
& $Exe --config $Config --log-dir $LogDir --check-sni 2>&1 | ForEach-Object { Say "egress: $_" }
$code = $LASTEXITCODE
Say "spawn-egress ended with exit $code"
if ($code -eq 0 -or $code -eq 2) { exit 0 }
exit $code
