# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
  One-time, elevated setup for AntSpawn's `account` launcher. Run by the machine owner, never by a lane.

.DESCRIPTION
  Creates the restricted local account, the scheduled task that runs `spawn-runner serve` AS that
  account, and the spool/results/work directories with their ACLs. The account's password is random,
  is used once to register the task, and is then discarded: nobody holds it, only the service
  manager. DRY-RUN BY DEFAULT: without -Apply it changes nothing and prints what it would do.
  With -Apply it does each step, then READS THE STATE BACK and prints PASS/FAIL per property; the
  exit code is non-zero if any property failed. Safe to re-run.

  It does NOT prove isolation. After -Apply, run the negative tests: `cargo test --test account`.

.PARAMETER Apply         Make the changes (needs an elevated PowerShell).
.PARAMETER BinDir        Folder holding spawn-runner.exe. The account must be able to execute it, so it may NOT be under
                 C:\Users (a standard user cannot read another profile); use e.g. C:\Program Files\antspawn
                 (copy spawn-runner.exe there first, elevated). It must not be writable by the account.
.PARAMETER LauncherUser  The user allowed to spool jobs and trigger the task. Default: the current user.
.PARAMETER DenyPath      Paths the account must not read (ACL deny). Default: C:\Projects.
.PARAMETER MaxTimeS      Longest job time limit the runner accepts.
.PARAMETER MaxRamMb      Largest per-process memory limit the runner accepts.
.PARAMETER AccountName  The restricted account. Default `antspawn-run` (the live runner account). A second account for another launcher user
                 (e.g. one CI runner account): `-AccountName antspawn-run-x -TaskName AntSpawnRunnerX -Root C:\ProgramData\antspawn-x -LauncherUser <that user>`;
                 point `spawn` at it with ANTSPAWN_ACCOUNT, ANTSPAWN_TASK and ANTSPAWN_ROOT (the same three values). The three must be
                 all defaults or all new: the script refuses a mix, so the live account, task and folders are never touched by a second setup.
.PARAMETER TaskName     The scheduled task. Default `AntSpawnRunner` (must equal `antspawn::runner::TASK_NAME`).
.PARAMETER Root         The account's folder (spool, results, work, runner.toml). Default `%ProgramData%\antspawn`.
#>
[CmdletBinding()]
param(
    [switch]$Apply,
    [Parameter(Mandatory)][string]$BinDir,
    [string]$LauncherUser = "$env:USERDOMAIN\$env:USERNAME",
    [string[]]$DenyPath = @('C:\Projects'),
    [int]$MaxTimeS = 600,
    [int]$MaxRamMb = 4096,
    [ValidatePattern('^[A-Za-z0-9._-]{1,20}$')][string]$AccountName = 'antspawn-run',
    [ValidatePattern('^[A-Za-z0-9._-]{1,64}$')][string]$TaskName = 'AntSpawnRunner',      # the default must equal antspawn::runner::TASK_NAME
    [string]$Root = (Join-Path $env:ProgramData 'antspawn')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'AntSpawnSandboxPkg.ps1')
. (Join-Path $PSScriptRoot 'AntSpawnTaskSd.ps1')
. (Join-Path $PSScriptRoot 'AntSpawnAccountPlan.ps1')

$DefaultRoot = Join-Path $env:ProgramData 'antspawn'
$Root = [IO.Path]::GetFullPath($Root).TrimEnd('\')
# The three names are all today's (the one live runner account) or none of them is: a mixed set would re-register the live task
# under another account, or put another account's folders under the live one's root.
$isDefault = @(($AccountName -eq 'antspawn-run'), ($TaskName -eq 'AntSpawnRunner'), ($Root -eq $DefaultRoot))
if (($isDefault -contains $true) -and ($isDefault -contains $false)) {
    throw "-AccountName, -TaskName and -Root must all keep their defaults (the live runner) or all be set to new values; got account=$AccountName task=$TaskName root=$Root."
}
if ($Root.StartsWith((Join-Path $env:SystemDrive 'Users'), [StringComparison]::OrdinalIgnoreCase)) { throw "-Root $Root is under C:\Users: the restricted account cannot use a user profile." }
$BinDir = [IO.Path]::GetFullPath($BinDir)
$Exe = Join-Path $BinDir 'spawn-runner.exe'
$usersRoot = Join-Path $env:SystemDrive 'Users'
if ($BinDir.StartsWith($usersRoot, [StringComparison]::OrdinalIgnoreCase)) {
    throw "BinDir $BinDir is under ${usersRoot}: the restricted account cannot execute files in a user profile. Copy spawn-runner.exe to e.g. 'C:\Program Files\antspawn' and pass that as -BinDir."
}

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($Apply -and -not $elevated) { throw 'Run this in an elevated PowerShell for -Apply (dry-run needs no elevation).' }
if (-not (Test-Path $Exe)) { throw "spawn-runner.exe not found at $Exe" }

$results = [System.Collections.Generic.List[object]]::new()
function Step([string]$What, [scriptblock]$Do) {
    if ($Apply) { Write-Host "APPLY  $What"; & $Do } else { Write-Host "WOULD  $What" }
}
function Check([string]$Property, [scriptblock]$Test) {
    $ok = $false
    try { $ok = [bool](& $Test) } catch { $ok = $false }
    $results.Add([pscustomobject]@{ Property = $Property; Ok = $ok })
    Write-Host ("{0,-5} {1}" -f ($(if ($ok) { 'PASS' } else { 'FAIL' })), $Property)
}
function Acl([string]$Path, [string[]]$IcaclsArgs) {
    & icacls.exe $Path @IcaclsArgs | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "icacls $Path $IcaclsArgs failed ($LASTEXITCODE)" }
}

# --- the account (password: random, used once below, never stored) ---------------------------------
$account = Get-LocalUser -Name $AccountName -ErrorAction SilentlyContinue
$task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
$plain = $null
# -Apply always sets a new password: registering the Windows Sandbox package below needs it, and the task is then re-registered with it.
if ($Apply) {
    # Password policy wants 3 of 4 character classes; insist on them. (RandomNumberGenerator.Fill is .NET Core only: not in Windows PowerShell 5.1.)
    do {
        $bytes = [byte[]]::new(48)
        $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
        $rng.GetBytes($bytes)
        $rng.Dispose()
        $plain = [Convert]::ToBase64String($bytes)
    } until (($plain -cmatch '[A-Z]') -and ($plain -cmatch '[a-z]') -and ($plain -match '[0-9]'))
}
Step "create local user $AccountName (random password, never expires, cannot change it)" {
    if (-not $account) {
        New-LocalUser -Name $AccountName -Password (ConvertTo-SecureString $plain -AsPlainText -Force) `
            -PasswordNeverExpires -UserMayNotChangePassword -AccountNeverExpires `
            -Description 'AntSpawn job runner. Nobody holds this password.' | Out-Null
    } else {
        # The task is re-registered below, which needs a password; a new random one replaces the old.
        Set-LocalUser -Name $AccountName -Password (ConvertTo-SecureString $plain -AsPlainText -Force)
    }
}
$account = Get-LocalUser -Name $AccountName -ErrorAction SilentlyContinue
$sid = if ($account) { $account.SID.Value } else { $null }
$launcherSid = ([Security.Principal.NTAccount]$LauncherUser).Translate([Security.Principal.SecurityIdentifier]).Value

# --- Windows Sandbox package (wsb.exe) for this account: needs the password, so it runs now ---------
$sbx = $null
Step "register the Windows Sandbox package (wsb.exe) for $AccountName by running Add-AppxPackage -RegisterByFamilyName AS that account (Start-Process -Credential -LoadUserProfile), then read back InstallState and wsb.exe" {
    $script:sbx = Register-SandboxPackageAs -AccountName $AccountName -Plain $plain
    Write-Host ("       registration child: Registered={0} TimedOut={1}" -f $script:sbx.Registered, $script:sbx.TimedOut)
}

# --- directories and ACLs --------------------------------------------------------------------------
Step "create $Root with spool, results, work" {
    foreach ($d in @($Root, "$Root\spool", "$Root\results", "$Root\work")) { New-Item -ItemType Directory -Force $d | Out-Null }
}
Step "root: admins+SYSTEM full; account and $LauncherUser read-only; no inheritance from ProgramData" {
    $plan = @(Get-AccountAclPlan -Root $Root -Sid $sid -LauncherUser $LauncherUser)
    Acl $plan[0].Path $plan[0].Args
}
Step "spool: only $LauncherUser writes; the account reads" {
    $plan = @(Get-AccountAclPlan -Root $Root -Sid $sid -LauncherUser $LauncherUser)
    Acl $plan[1].Path $plan[1].Args
}
Step "results: the account writes; $LauncherUser reads and deletes its own job dirs" {
    $plan = @(Get-AccountAclPlan -Root $Root -Sid $sid -LauncherUser $LauncherUser)
    Acl $plan[2].Path $plan[2].Args
}
Step "work: the account only" {
    $plan = @(Get-AccountAclPlan -Root $Root -Sid $sid -LauncherUser $LauncherUser)
    Acl $plan[3].Path $plan[3].Args
}
Step "runner.toml: max_time_s=$MaxTimeS max_ram_mb=$MaxRamMb cleanup_account=$AccountName (admin-written; the account cannot change it)" {
    Set-Content -Path "$Root\runner.toml" -Value (Get-RunnerToml -MaxTimeS $MaxTimeS -MaxRamMb $MaxRamMb -AccountName $AccountName) -Encoding ascii
}
foreach ($p in $DenyPath) {
    Step "deny the account all access to $p (WARNING: the ACE propagates to EVERY file and folder under $p, which can take minutes on a large tree; it affects only $AccountName, no other user or lane)" { Acl $p @('/deny', "*${sid}:(OI)(CI)F") }
}
# No deny on $BinDir: a standard user already has only read+execute under Program Files, and an ACE
# with W includes SYNCHRONIZE, which CreateProcess needs (measured 2026-10-22: task launch failed
# 0x80070005). Remove a deny left by an earlier version of this script.
Step "remove any earlier deny for the account on $BinDir" {
    & icacls.exe $BinDir /remove:d "*${sid}" /T | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "icacls $BinDir /remove:d failed ($LASTEXITCODE)" }
}

# --- 'Log on as a batch job' for the account (the task cannot start without it) --------------------
function Get-BatchRightSids {
    $f = Join-Path ([IO.Path]::GetTempPath()) ("antspawn-sec-" + [guid]::NewGuid().ToString('N') + '.inf')
    try {
        & secedit.exe /export /cfg $f /areas USER_RIGHTS | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "secedit /export failed ($LASTEXITCODE)" }
        $line = Get-Content $f | Where-Object { $_ -match '^SeBatchLogonRight\s*=' }
        # secedit lists groups as *SID but resolvable users by name: normalise everything to *SID
        if ($line) {
            ($line -replace '^[^=]*=\s*', '').Split(',') | ForEach-Object { $_.Trim() } | Where-Object { $_ } | ForEach-Object {
                if ($_.StartsWith('*')) { $_ } else { '*' + ([Security.Principal.NTAccount]$_).Translate([Security.Principal.SecurityIdentifier]).Value }
            }
        } else { @() }
    } finally { Remove-Item $f -ErrorAction SilentlyContinue }
}
Step "grant $AccountName the right 'Log on as a batch job' (SeBatchLogonRight)" {
    $have = @(Get-BatchRightSids)
    if ($have -notcontains "*$sid") {
        $inf = Join-Path ([IO.Path]::GetTempPath()) ("antspawn-sec-" + [guid]::NewGuid().ToString('N') + '.inf')
        $db = [IO.Path]::ChangeExtension($inf, '.sdb')
        try {
            $sids = (@($have) + "*$sid") -join ','
            Set-Content -Path $inf -Encoding unicode -Value "[Unicode]`r`nUnicode=yes`r`n[Version]`r`nsignature=`"`$CHICAGO`$`"`r`nRevision=1`r`n[Privilege Rights]`r`nSeBatchLogonRight = $sids`r`n"
            & secedit.exe /configure /db $db /cfg $inf /areas USER_RIGHTS | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "secedit /configure failed ($LASTEXITCODE)" }
        } finally { Remove-Item $inf, $db -ErrorAction SilentlyContinue }
    }
}

# --- no network for the account --------------------------------------------------------------------
$fw = "${AccountName}: block all outbound"
Step "firewall: block outbound for the account ($fw)" {
    if (-not (Get-NetFirewallRule -DisplayName $fw -ErrorAction SilentlyContinue)) {
        New-NetFirewallRule -DisplayName $fw -Direction Outbound -Action Block `
            -LocalUser "D:(A;;CC;;;$sid)" -Profile Any | Out-Null
    }
}

# --- the task, run AS the account; $LauncherUser may run it but not change it ----------------------
Step "register task ${TaskName} (serve as ${AccountName}); ${LauncherUser} may run it" {
    # Always (re-)registered: the password was just replaced, so an old task would hold a stale one. -Force overwrites it.
    $taskArgument = Get-TaskArgument -Root $Root -DefaultRoot $DefaultRoot
    $action = New-ScheduledTaskAction -Execute $Exe -Argument $taskArgument
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Hours 2) `
        -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    $def = New-ScheduledTask -Action $action -Settings $settings
    Register-ScheduledTask -TaskName $TaskName -InputObject $def -User "$env:COMPUTERNAME\$AccountName" `
        -Password $plain -Force | Out-Null
    $svc2 = New-Object -ComObject Schedule.Service
    $svc2.Connect()
    $t = $svc2.GetFolder('\').GetTask($TaskName)
    # Admins and SYSTEM full control; the launcher user may read and run (GR GX) and nothing else.
    $t.SetSecurityDescriptor((Get-TaskSdText -LauncherSid $launcherSid), 0)
}
$plain = $null

# --- start the task once: registered is not the same as able to log on and run ---------------------
$t0 = [datetime]::MinValue
Step "start task $TaskName once (empty spool, so it should exit 0) and read LastTaskResult; needs the account to be allowed 'Log on as a batch job'" {
    # LastRunTime has whole-second resolution: a start time with a fraction of a second is LATER than the LastRunTime of a task started in
    # that same second, so the run was missed (2026-11-02: the task ran and exited 0, the check FAILed). Truncate to the second.
    $now = Get-Date
    $script:t0 = $now.AddTicks(-($now.Ticks % [TimeSpan]::TicksPerSecond))
    Start-ScheduledTask -TaskName $TaskName
    $deadline = (Get-Date).AddSeconds(60)
    do {
        Start-Sleep -Milliseconds 500
        $i = Get-ScheduledTaskInfo -TaskName $TaskName
        $done = ($i.LastRunTime -ge $script:t0) -and ((Get-ScheduledTask -TaskName $TaskName).State -eq 'Ready')
    } until ($done -or (Get-Date) -gt $deadline)
}

# --- read the state back (a changed exit code is not a changed state) ------------------------------
Write-Host ''
Write-Host 'State read back:'
Check "user $AccountName exists and is enabled" { (Get-LocalUser -Name $AccountName).Enabled }
Check "user $AccountName is in no group beyond Users" {
    $null = Get-LocalUser -Name $AccountName  # absent user: throws, so this FAILs rather than passes vacuously
    $g = Get-LocalGroup | Where-Object { (Get-LocalGroupMember $_ -ErrorAction SilentlyContinue).Name -contains "$env:COMPUTERNAME\$AccountName" }
    -not ($g | Where-Object Name -ne 'Users')
}
Check "task $TaskName runs as $AccountName" { (Get-ScheduledTask -TaskName $TaskName).Principal.UserId -match "$AccountName$" }
Check "task action is `"$Exe`" with its serve argument" { $a = (Get-ScheduledTask -TaskName $TaskName).Actions[0]; ($a.Execute -eq $Exe) -and ($a.Arguments -eq (Get-TaskArgument -Root $Root -DefaultRoot $DefaultRoot)) }
Check "task allows $LauncherUser to run it" {
    $sd = (New-Object -ComObject Schedule.Service | ForEach-Object { $_.Connect(); $_.GetFolder('\').GetTask($TaskName) }).GetSecurityDescriptor(4)
    # Numeric, not the text 'GRGX': Windows prints the mask it was given back as 0x1200a9 once the task is re-registered (same fix as runner-account-setup.ps1, 0.0.61).
    $bad = @(Get-TaskSdProblems -Sddl $sd -LauncherSid $launcherSid -RunAsSid $sid)
    foreach ($b in $bad) { Write-Host "      $b" }
    $bad.Count -eq 0
}
Check "$AccountName holds SeBatchLogonRight" { @(Get-BatchRightSids) -contains "*$sid" }
Check "the account can execute $Exe (read+execute granted, none denied)" {
    $acl = (Get-Acl $Exe).Access
    $allow = $acl | Where-Object { $_.AccessControlType -eq 'Allow' -and $_.FileSystemRights -match 'ReadAndExecute|FullControl|Modify' -and $_.IdentityReference.Value -match "(^|\\)($AccountName|Users|Authenticated Users|Everyone)$" }
    $deny = $acl | Where-Object { $_.AccessControlType -eq 'Deny' -and $_.IdentityReference.Value -match "$AccountName$" }
    $allow -and -not $deny
}
Check "task $TaskName actually started as $AccountName and exited 0 (LastTaskResult)" {
    $i = Get-ScheduledTaskInfo -TaskName $TaskName
    if ($i.LastTaskResult -ne 0) {
        Write-Host ("      LastTaskResult = 0x{0:X} (0x8007052E / 0x80070569 mean logon refused: grant {1} 'Log on as a batch job' in secpol.msc > Local Policies > User Rights Assignment, then re-run)" -f $i.LastTaskResult, $AccountName)
    }
    ($i.LastRunTime -ge $t0) -and ($i.LastTaskResult -eq 0)
}
Check "$Root\runner.toml has the ceilings" { (Get-Content "$Root\runner.toml" -Raw) -match "max_time_s = $MaxTimeS" }
Check "spool grants $LauncherUser modify and nobody else write" {
    $a = (Get-Acl "$Root\spool").Access
    $w = $a | Where-Object { $_.FileSystemRights -match 'Modify|FullControl|Write' -and $_.AccessControlType -eq 'Allow' }
    ($w.IdentityReference.Value | Sort-Object -Unique | Where-Object { $_ -notmatch 'SYSTEM|Administrators' }) -eq $LauncherUser
}
foreach ($p in $DenyPath) {
    Check "the account is denied on $p" {
        (Get-Acl $p).Access | Where-Object { $_.AccessControlType -eq 'Deny' -and $_.IdentityReference.Value -match "$AccountName$" }
    }
}
Check "firewall blocks outbound for the account" { Get-NetFirewallRule -DisplayName $fw -ErrorAction Stop | Where-Object { $_.Action -eq 'Block' } }
Check "Windows Sandbox package: InstallState for $AccountName is Installed (Get-AppxPackage -AllUsers)" {
    $st = Get-SandboxPackageState -Sid $sid
    Write-Host "      InstallState=[$st]"
    $st -eq 'Installed'
}
Check "wsb.exe exists under $AccountName's own profile" {
    $w = Get-SandboxExePath -Sid $sid
    Write-Host "      expected=[$w] child saw=[$($sbx.WsbExe)]"
    $w -and (Test-Path $w)
}
# `wsb list` as the account is reported, not gated: it printed Cancelled on a throwaway account (UNEXPLAINED).
if ($Apply) {
    Write-Host ("INFO  wsb list as ${AccountName}: exit={0}; output follows (a Cancelled status is the known, unexplained result)" -f $sbx.ListExit)
    Write-Host ($sbx.Raw -replace '(?m)^', '        ')
}

if (-not $Apply) { Write-Host "`nDry run: nothing was changed. Re-run with -Apply in an elevated shell." ; exit 0 }
if ($results | Where-Object { -not $_.Ok }) { Write-Host "`nFAILED: see the FAIL lines above."; exit 1 }
Write-Host "`nAll properties read back as expected. Now run: cargo test --test account"
