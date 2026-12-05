// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tracked docs and scripts hold no control bytes. A Windows path written through an escaping layer turns `\a`,
//! `\b` or `\v` into one (found in two docs and a script comment, 2026-12-04).

use std::process::Command;

fn control_bytes(b: &[u8]) -> usize {
    b.iter()
        .filter(|&&c| c < 32 && !matches!(c, b'\t' | b'\n' | b'\r'))
        .count()
}

#[test]
fn tracked_docs_and_scripts_hold_no_control_bytes() {
    let root = env!("CARGO_MANIFEST_DIR");
    let out = Command::new("git")
        .args(["ls-files", "-z", "--", "*.md", "*.ps1", "*.toml"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success());
    let files: Vec<&str> = std::str::from_utf8(&out.stdout)
        .unwrap()
        .split_terminator('\0')
        .collect();
    assert!(
        files.contains(&"README.md"),
        "enumeration is empty or wrong"
    );
    let bad: Vec<&&str> = files
        .iter()
        .filter(|f| {
            std::fs::read(std::path::Path::new(root).join(f)).is_ok_and(|b| control_bytes(&b) > 0)
        })
        .collect();
    assert!(bad.is_empty(), "control bytes in {bad:?}");
}

#[test]
fn control_a_mangled_path_is_seen() {
    assert_eq!(control_bytes(b"C:\\x\x07ntspawn"), 1);
    assert_eq!(control_bytes(b"C:\\x\\antspawn\r\n"), 0);
}
