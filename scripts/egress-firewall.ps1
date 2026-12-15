# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  Lets a runner VM reach the egress proxy, and only the proxy (ROADMAP rows 38/39/44): installs spawn-egress.exe under
  Program Files and adds one inbound Allow rule per pool switch for that program and TCP port. Dry run unless -Apply or
  -Undo; both need an elevated PowerShell. This script never elevates itself.

.DESCRIPTION
  The pool's Block rules (broker-pool.ps1) leave the proxy port out, but Windows' default inbound action still refuses it
  until a rule allows it. The rule names the program in Program Files, which only an administrator can write.
  A rule Windows made from a "allow this app?" prompt for another copy of spawn-egress.exe allows that path on any port:
  the dry run lists them, and -Apply removes them.

.PARAMETER Exe     The built spawn-egress.exe to install (-Apply).
.PARAMETER Sha256  Its expected SHA-256 (-Apply); the installed copy is read back against it.
#>
[CmdletBinding()]
param(
    [switch]$Apply,
    [switch]$Undo,
    [string]$Exe,
    [ValidatePattern('^([0-9A-Fa-f]{64})?$')][string]$Sha256,
    [ValidateRange(1, 32)][int]$Slots = 4,
    [ValidateRange(1, 65535)][int]$ProxyPort = 3128
)
$ErrorActionPreference = 'Stop'
if ($Apply -and $Undo) { throw 'Choose -Apply or -Undo, not both.' }
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (($Apply -or $Undo) -and -not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this in an elevated PowerShell for -Apply or -Undo (the dry run needs none).'
}
$RulePrefix = 'antspawn-egress-allow-'
$Dest = Join-Path $env:ProgramFiles 'antspawn\spawn-egress.exe'

# Allow rules for any spawn-egress.exe that are not ours.
function Get-Stray {
    Get-NetFirewallApplicationFilter | Where-Object { $_.Program -like '*\spawn-egress.exe' } | ForEach-Object {
        $program = $_.Program
        $_ | Get-NetFirewallRule | Where-Object { $_.Action -eq 'Allow' -and $_.Direction -eq 'Inbound' -and $_.Name -notlike "$RulePrefix*" } |
            ForEach-Object { [pscustomobject]@{ Name = $_.Name; Program = $program } }
    }
}

if ($Undo) {
    foreach ($i in 1..32) {
        $name = "$RulePrefix$i"
        if (Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue) {
            Remove-NetFirewallRule -Name $name
            if (Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue) { throw "rule $name is still there" }
            Write-Host "OK     removed rule $name (read back: gone)"
        }
    }
    if (Test-Path -LiteralPath $Dest) { Remove-Item -LiteralPath $Dest -Force; Write-Host "OK     removed $Dest" }
    return
}

$strays = @(Get-Stray)
foreach ($i in 1..$Slots) {
    Write-Host "PLAN   allow inbound TCP $ProxyPort on 'vEthernet (antspawn-sw$i)' for $Dest (rule $RulePrefix$i)"
}
foreach ($s in $strays) { Write-Host "PLAN   remove inbound Allow rule '$($s.Name)' (program $($s.Program))" }
if (-not $Apply) { Write-Host 'Dry run complete. -Apply -Exe <built spawn-egress.exe> -Sha256 <its hash> does the above.'; return }

if (-not $Exe -or -not $Sha256) { throw '-Apply needs -Exe and -Sha256.' }
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Exe).Hash -ne $Sha256) { throw "$Exe does not have the expected SHA-256; nothing was changed." }
New-Item -ItemType Directory -Force (Split-Path $Dest) | Out-Null
Copy-Item -LiteralPath $Exe -Destination $Dest -Force
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Dest).Hash -ne $Sha256) { Remove-Item -LiteralPath $Dest -Force; throw 'the installed copy does not match; removed it.' }
Write-Host "OK     installed $Dest (hash read back)"
foreach ($i in 1..$Slots) {
    $name = "$RulePrefix$i"
    if (Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue) { Remove-NetFirewallRule -Name $name }
    New-NetFirewallRule -Name $name -DisplayName "antspawn egress proxy: slot $i" -Direction Inbound -Action Allow -Program $Dest -Protocol TCP -LocalPort $ProxyPort -InterfaceAlias "vEthernet (antspawn-sw$i)" -Profile Any | Out-Null
    $r = Get-NetFirewallRule -Name $name
    if ($r.Action -ne 'Allow' -or $r.Enabled -ne 'True') { throw "rule $name read back wrong" }
    Write-Host "OK     rule $name read back: Inbound Allow"
}
foreach ($s in $strays) {
    Remove-NetFirewallRule -Name $s.Name
    Write-Host "OK     removed rule '$($s.Name)'"
}
