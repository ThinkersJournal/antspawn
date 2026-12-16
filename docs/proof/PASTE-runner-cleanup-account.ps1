# SPDX-License-Identifier: MIT OR Apache-2.0
# Name the dedicated runner account in runner.toml (`cleanup_account`), so the runner's close-time cleanup runs for it.
# ELEVATED to apply (runner.toml is Administrators-write only). Without -Apply it is a DRY RUN: it prints what it would
# write and changes nothing. Run it AFTER the new spawn-runner.exe is in place: an older runner refuses the extra key.
#   & .\PASTE-runner-cleanup-account.ps1                    # dry run
#   & .\PASTE-runner-cleanup-account.ps1 -Apply             # apply
param(
    [string]$Account = 'antspawn-run',
    [string]$Root = (Join-Path $env:ProgramData 'antspawn'),
    [switch]$Apply
)
$ErrorActionPreference = 'Stop'
if ($Account -notmatch '^[A-Za-z0-9._-]{1,20}$') { throw "account name '$Account' is not a plain local account name" }
$file = Join-Path $Root 'runner.toml'
if (-not (Test-Path $file)) { throw "$file does not exist" }
if (-not (Get-LocalUser -Name $Account -ErrorAction SilentlyContinue)) { throw "no local account '$Account' on this machine; nothing to name" }
$text = Get-Content $file -Raw
"file     $file"
"account  $Account (the dedicated runner account; never a person's login: the cleanup removes everything new it owns)"
"current  ---`n$text---"
if ($text -match '(?m)^\s*cleanup_account\s*=') {
    if ($text -match "(?m)^\s*cleanup_account\s*=\s*'$([regex]::Escape($Account))'\s*$") { 'already names this account: nothing to do'; return }
    throw 'runner.toml already has a cleanup_account line naming something else; not changing it'
}
$new = $text.TrimEnd() + "`ncleanup_account = '$Account'`n"
"would write ---`n$new---"
if (-not $Apply) { 'DRY RUN: nothing was changed (add -Apply, elevated)'; return }
$id = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $id.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run this elevated to -Apply' }
Copy-Item $file "$file.bak-pre-cleanup" -Force
Set-Content -Path $file -Value $new -Encoding ascii -NoNewline
$back = Get-Content $file -Raw
if ($back -ne $new) { throw "read-back differs from what was written: $back" }
"written and read back ---`n$back---"
& icacls.exe $file
