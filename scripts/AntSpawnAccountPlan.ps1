# SPDX-License-Identifier: MIT OR Apache-2.0
# What scripts/account-setup.ps1 grants, as plain data, so a test can compare it with the values the script used before
# the account, root and task names became parameters (tests/account_setup_plan.rs). Dot-sourced by account-setup.ps1.
# Nothing here changes the machine.

# The icacls argument lists of the four folders, in the order the script applies them. $Sid is the account's SID,
# $LauncherUser the user that may spool jobs and trigger the task.
function Get-AccountAclPlan {
    param([Parameter(Mandatory)][string]$Root, [Parameter(Mandatory)][string]$Sid, [Parameter(Mandatory)][string]$LauncherUser)
    @(
        [pscustomobject]@{ Path = $Root; Args = @('/inheritance:r', '/grant:r', '*S-1-5-18:(OI)(CI)F', '*S-1-5-32-544:(OI)(CI)F', "*${Sid}:(OI)(CI)RX", "${LauncherUser}:(OI)(CI)RX") }
        [pscustomobject]@{ Path = "$Root\spool"; Args = @('/grant:r', "${LauncherUser}:(OI)(CI)M", "*${Sid}:(OI)(CI)RX") }
        [pscustomobject]@{ Path = "$Root\results"; Args = @('/grant:r', "*${Sid}:(OI)(CI)M", "${LauncherUser}:(OI)(CI)(RX,D,DC)") }
        [pscustomobject]@{ Path = "$Root\work"; Args = @('/inheritance:r', '/grant:r', '*S-1-5-18:(OI)(CI)F', '*S-1-5-32-544:(OI)(CI)F', "*${Sid}:(OI)(CI)M") }
    )
}

# The task's security descriptor: Administrators and SYSTEM full control; the launcher may read and run it, nothing else.
function Get-TaskSdText {
    param([Parameter(Mandatory)][string]$LauncherSid)
    "D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;$LauncherSid)"
}

# The scheduled task's argument. The default root needs none (the runner finds %ProgramData%\antspawn itself); any other root is named.
function Get-TaskArgument {
    param([Parameter(Mandatory)][string]$Root, [Parameter(Mandatory)][string]$DefaultRoot)
    if ($Root -eq $DefaultRoot) { 'serve' } else { '--root "' + $Root + '" serve' }
}

# The text of runner.toml. Every string value is quoted: the runner's TOML parser refuses a bare one
# (tests/account_setup_plan.rs reads this text through that parser).
function Get-RunnerToml {
    param([Parameter(Mandatory)][int]$MaxTimeS, [Parameter(Mandatory)][int]$MaxRamMb, [Parameter(Mandatory)][string]$AccountName)
    "max_time_s = $MaxTimeS`nmax_ram_mb = $MaxRamMb`ncleanup_account = '$AccountName'`n"
}
