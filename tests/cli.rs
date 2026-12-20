// SPDX-License-Identifier: MIT OR Apache-2.0
//! `spawn run` refuses a launcher the matrix does not certify, and says why.

use std::process::Command;

fn spec_file(tag: &str, extra: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("antspawn-cli-{tag}-{}.toml", std::process::id()));
    std::fs::write(
        &path,
        format!("[job]\nname = \"t\"\ncmd = [\"x\"]\n{extra}"),
    )
    .unwrap();
    path
}

#[test]
fn run_refuses_the_uncertified_naive_launcher() {
    let spec = spec_file("naive", "");
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(["run", spec.to_str().unwrap(), "--launcher", "naive"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(spec);
    assert_eq!(out.status.code(), Some(125));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not certified"), "stderr was: {err}");
    assert!(
        err.contains("isolation.no-read-outside"),
        "stderr was: {err}"
    );
}

#[test]
fn run_without_a_launcher_says_none_is_certified_for_an_unmet_need() {
    // `account` is certified for the default needs now, so ask for something no launcher has.
    let spec = spec_file("auto", "[needs]\nrequire = [\"gpu.vulkan\"]\n");
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(["run", spec.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(spec);
    assert_eq!(out.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no launcher is certified"));
}

fn run_with_results(
    tag: &str,
    extra: &str,
    args: &[&str],
) -> (Option<i32>, String, serde_json::Value) {
    let spec = spec_file(tag, extra);
    let results =
        std::env::temp_dir().join(format!("antspawn-cli-res-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&results);
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .arg("run")
        .arg(&spec)
        .args(args)
        .arg("--results")
        .arg(&results)
        .output()
        .unwrap();
    let doc = std::fs::read_to_string(results.join("spawn-result.json")).unwrap_or_default();
    let _ = std::fs::remove_file(spec);
    let _ = std::fs::remove_dir_all(&results);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        serde_json::from_str(&doc).unwrap_or(serde_json::Value::Null),
    )
}

#[test]
fn a_refusal_exits_125_and_says_refused_in_spawn_result_json() {
    let (code, _, doc) = run_with_results("refuse", "[needs]\nrequire = [\"gpu.vulkan\"]\n", &[]);
    assert_eq!(code, Some(125));
    assert_eq!(doc["status"], "refused");
    assert!(doc["exit_code"].is_null());
    assert!(
        doc["message"]
            .as_str()
            .unwrap()
            .contains("no launcher is certified")
    );
}

#[test]
fn an_uncertified_named_launcher_is_also_a_refusal() {
    let (code, _, doc) = run_with_results("named", "", &["--launcher", "naive"]);
    assert_eq!(code, Some(125));
    assert_eq!(doc["status"], "refused");
    assert_eq!(doc["launcher"], "naive");
}

#[test]
fn control_a_bad_spec_is_an_error_not_a_refusal() {
    let spec = std::env::temp_dir().join(format!("antspawn-cli-bad-{}.toml", std::process::id()));
    std::fs::write(&spec, "this is not a job").unwrap();
    let results = std::env::temp_dir().join(format!("antspawn-cli-res-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&results);
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .arg("run")
        .arg(&spec)
        .arg("--results")
        .arg(&results)
        .output()
        .unwrap();
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(results.join("spawn-result.json")).unwrap())
            .unwrap();
    let _ = std::fs::remove_file(spec);
    let _ = std::fs::remove_dir_all(&results);
    assert_eq!(out.status.code(), Some(126));
    assert_eq!(doc["status"], "error");
}

#[test]
fn an_output_named_like_a_result_file_is_refused_as_a_bad_spec() {
    let (code, stderr, _) = run_with_results(
        "reserved",
        "[[output]]\nguest = \"o\"\nname = \"stdout.tail\"\n",
        &[],
    );
    assert_eq!(code, Some(126));
    assert!(stderr.contains("reserved"), "{stderr}");
}

#[test]
fn session_workspace_needs_a_root_and_an_uncertified_launcher_is_refused_before_anything_opens() {
    let spawn = env!("CARGO_BIN_EXE_spawn");
    let no_root = Command::new(spawn)
        .args(["session", "--workspace", "bind"])
        .output()
        .unwrap();
    assert!(!no_root.status.success());
    assert!(
        String::from_utf8_lossy(&no_root.stderr).contains("--root"),
        "stderr was: {}",
        String::from_utf8_lossy(&no_root.stderr)
    );
    // naive has no certified `session` row, so even a bind on it is refused, with nothing opened.
    let dir = std::env::temp_dir().join(format!("antspawn-cli-ws-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let refused = Command::new(spawn)
        .args([
            "session",
            "--launcher",
            "naive",
            "--workspace",
            "bind",
            "--root",
        ])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty(), "no `opened` line on a refusal");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not certified"));
    // a mode that does not exist is refused, never defaulted
    let bad = Command::new(spawn)
        .args([
            "session",
            "--launcher",
            "naive",
            "--workspace",
            "auto",
            "--root",
        ])
        .arg(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!bad.status.success());
}

fn check(tag: &str, body: &str) -> (Option<i32>, String, String) {
    let path =
        std::env::temp_dir().join(format!("antspawn-check-{tag}-{}.toml", std::process::id()));
    std::fs::write(&path, body).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(["check", path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(path);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn check_control_a_valid_spec_is_accepted_and_lists_needs() {
    let (code, stdout, stderr) = check("ok", "[job]\nname = \"t\"\ncmd = [\"x\"]\n");
    assert_eq!(code, Some(0), "stderr was: {stderr}");
    assert!(stdout.contains("job `t` is valid"), "{stdout}");
}

#[test]
fn check_rejects_what_a_spec_must_not_say() {
    let cases: &[(&str, &str, &str)] = &[
        ("notoml", "this is not a job", "not valid TOML"),
        (
            "emptycmd",
            "[job]\nname = \"t\"\ncmd = []\n",
            "job.cmd is empty",
        ),
        (
            "emptyname",
            "[job]\nname = \" \"\ncmd = [\"x\"]\n",
            "job.name is empty",
        ),
        (
            "secrets",
            "[job]\nname = \"t\"\ncmd = [\"x\"]\nsecrets = [\"TOKEN\"]\n",
            "secrets",
        ),
        (
            "scratchhost",
            "[job]\nname = \"t\"\ncmd = [\"x\"]\n[[mount]]\nguest = \"g\"\nmode = \"scratch\"\nhost = \"C:/h\"\n",
            "scratch mount has no host path",
        ),
        (
            "rwnohost",
            "[job]\nname = \"t\"\ncmd = [\"x\"]\n[[mount]]\nguest = \"g\"\nmode = \"rw\"\n",
            "need a host path",
        ),
        (
            "badoutput",
            "[job]\nname = \"t\"\ncmd = [\"x\"]\n[[output]]\nguest = \"o\"\nname = \"a/b\"\n",
            "single path segment",
        ),
        (
            "reserved",
            "[job]\nname = \"t\"\ncmd = [\"x\"]\n[[output]]\nguest = \"o\"\nname = \"stdout.tail\"\n",
            "reserved",
        ),
    ];
    for (tag, body, expect) in cases {
        let (code, stdout, stderr) = check(tag, body);
        assert_ne!(code, Some(0), "{tag} was accepted: {stdout}");
        assert!(stderr.contains(expect), "{tag}: stderr was: {stderr}");
        assert!(!stdout.contains("is valid"), "{tag}: {stdout}");
    }
}

fn spawn(args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spawn"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn providers_names_what_the_naive_launcher_lacks_and_an_unmet_need_shows_for_every_launcher() {
    let plain = spec_file("prov", "");
    let (code, out, err) = spawn(&["providers", plain.to_str().unwrap()]);
    let _ = std::fs::remove_file(plain);
    assert_eq!(code, Some(0), "stderr: {err}");
    let naive = out.lines().find(|l| l.starts_with("naive\t")).expect(&out);
    assert!(
        naive.starts_with("naive\tlacks: ") && naive.contains("isolation.no-read-outside"),
        "{naive}"
    );

    // control: a need no launcher has turns every line into a `lacks:` line naming it
    let gpu = spec_file("provgpu", "[needs]\nrequire = [\"gpu.vulkan\"]\n");
    let (code, out, _) = spawn(&["providers", gpu.to_str().unwrap()]);
    let _ = std::fs::remove_file(gpu);
    assert_eq!(code, Some(0));
    assert!(out.lines().count() >= 1, "{out}");
    for l in out.lines() {
        assert!(l.contains("\tlacks: ") && l.contains("gpu.vulkan"), "{l}");
    }
}

#[test]
fn providers_on_a_missing_spec_fails_with_exit_2_and_names_the_file() {
    let (code, out, err) = spawn(&["providers", "C:/no/such/antspawn-spec.toml"]);
    assert_eq!(code, Some(2));
    assert!(out.is_empty(), "{out}");
    assert!(
        err.starts_with("spawn: cannot read ") && err.contains("antspawn-spec.toml"),
        "{err}"
    );
}

#[test]
fn matrix_prints_the_recorded_table_with_one_column_count_throughout() {
    let (code, out, err) = spawn(&["matrix"]);
    assert_eq!(code, Some(0), "stderr: {err}");
    let mut lines = out.lines();
    let header = lines.next().expect("a header");
    assert!(
        header.starts_with("subject_kind\tsubject\tbackend\t"),
        "{header}"
    );
    let tabs = header.matches('\t').count();
    let rows: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
    assert!(
        rows.iter().any(|l| l.contains("\tnaive\t")),
        "no naive row in the matrix"
    );
    for r in &rows {
        assert_eq!(r.matches('\t').count(), tabs, "ragged row: {r}");
    }
}

#[test]
fn adapter_check_stops_on_an_unreadable_or_malformed_config_with_exit_2() {
    let (code, out, err) = spawn(&["adapter", "--config", "C:/no/such/adapter.toml", "--check"]);
    assert_eq!(code, Some(2));
    assert!(out.is_empty(), "{out}");
    assert!(
        err.starts_with("spawn: cannot read ") && err.contains("adapter.toml"),
        "{err}"
    );

    let bad = std::env::temp_dir().join(format!("antspawn-cli-badcfg-{}.toml", std::process::id()));
    std::fs::write(&bad, "not toml [[[").unwrap();
    let (code, _, err) = spawn(&["adapter", "--config", bad.to_str().unwrap(), "--check"]);
    let _ = std::fs::remove_file(bad);
    assert_eq!(code, Some(2));
    assert!(
        err.contains("spawn: ") && err.contains("key with no value"),
        "{err}"
    );
}
