// SPDX-License-Identifier: MIT OR Apache-2.0
//! `scripts/account-setup.ps1` took its account, task and root names as parameters. With the defaults it must grant exactly what
//! it granted before: `scripts/AntSpawnAccountPlan.ps1` holds the folder grants and the task descriptor as data, and the
//! expected text below is copied from the script as it was at main `4c0c0ff` (lines 109-119 and 187). Nothing here touches the machine.
#![cfg(windows)]

use std::path::PathBuf;

fn ps(body: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let cmd = body.replace("{DIR}", &dir.display().to_string());
    let out = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &cmd,
        ])
        .output()
        .expect("powershell.exe");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn the_default_grants_are_the_ones_the_script_made_before_it_had_parameters() {
    let out = ps(r#"
. '{DIR}\AntSpawnAccountPlan.ps1'
foreach ($p in Get-AccountAclPlan -Root 'C:\ProgramData\antspawn' -Sid 'S-1-5-21-1-2-3-1000' -LauncherUser 'PC\cires') {
  $p.Path + ' | ' + ($p.Args -join ' ')
}
Get-TaskSdText -LauncherSid 'S-1-5-21-1-2-3-1001'
Get-TaskArgument -Root 'C:\ProgramData\antspawn' -DefaultRoot 'C:\ProgramData\antspawn'
"#);
    let want = r"C:\ProgramData\antspawn | /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F *S-1-5-21-1-2-3-1000:(OI)(CI)RX PC\cires:(OI)(CI)RX
C:\ProgramData\antspawn\spool | /grant:r PC\cires:(OI)(CI)M *S-1-5-21-1-2-3-1000:(OI)(CI)RX
C:\ProgramData\antspawn\results | /grant:r *S-1-5-21-1-2-3-1000:(OI)(CI)M PC\cires:(OI)(CI)(RX,D,DC)
C:\ProgramData\antspawn\work | /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F *S-1-5-21-1-2-3-1000:(OI)(CI)M
D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;S-1-5-21-1-2-3-1001)
serve
";
    assert_eq!(out, want);
}

#[test]
fn another_root_names_itself_in_the_task_and_grants_the_other_launcher_user_only() {
    let out = ps(r#"
. '{DIR}\AntSpawnAccountPlan.ps1'
foreach ($p in Get-AccountAclPlan -Root 'C:\ProgramData\antspawn-x' -Sid 'S-1-5-21-1-2-3-2000' -LauncherUser 'PC\ghr-x') {
  $p.Path + ' | ' + ($p.Args -join ' ')
}
Get-TaskArgument -Root 'C:\ProgramData\antspawn-x' -DefaultRoot 'C:\ProgramData\antspawn'
"#);
    assert!(out.contains(r"C:\ProgramData\antspawn-x\spool | /grant:r PC\ghr-x:(OI)(CI)M"));
    assert!(!out.contains("cires"), "{out}");
    assert!(
        out.ends_with("--root \"C:\\ProgramData\\antspawn-x\" serve\n"),
        "{out}"
    );
}

#[test]
fn the_script_defaults_are_the_live_account_task_and_root() {
    let out = ps(r#"
$t = $null; $e = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile('{DIR}\account-setup.ps1', [ref]$t, [ref]$e)
if ($e.Count) { throw ($e | Out-String) }
foreach ($p in $ast.ParamBlock.Parameters) {
  $n = $p.Name.VariablePath.UserPath
  if ($n -in 'AccountName','TaskName','Root','LauncherUser') { $n + '=' + $p.DefaultValue.Extent.Text }
}
"#);
    assert!(out.contains("AccountName='antspawn-run'"), "{out}");
    assert!(out.contains("TaskName='AntSpawnRunner'"), "{out}");
    assert!(
        out.contains("Root=(Join-Path $env:ProgramData 'antspawn')"),
        "{out}"
    );
}
