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

#[test]
fn the_runner_toml_the_script_writes_is_read_by_the_real_parser() {
    let out = ps(r#"
. '{DIR}\AntSpawnAccountPlan.ps1'
[Console]::Out.Write((Get-RunnerToml -MaxTimeS 600 -MaxRamMb 4096 -AccountName 'antspawn-run-al'))
"#);
    let cfg = antspawn::runner::RunnerConfig::from_toml(&out).expect("the script's text parses");
    assert_eq!(cfg.max_time_s, 600);
    assert_eq!(cfg.max_ram_mb, 4096);
    assert_eq!(cfg.cleanup_account.as_deref(), Some("antspawn-run-al"));
    // Control: the text the script wrote before the fix (bare name) is refused by the same parser.
    let bare = "max_time_s = 600\nmax_ram_mb = 4096\ncleanup_account = antspawn-run-al\n";
    assert!(antspawn::runner::RunnerConfig::from_toml(bare).is_err());
}
