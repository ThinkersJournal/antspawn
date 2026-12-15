// SPDX-License-Identifier: MIT OR Apache-2.0
//! `scripts/egress-firewall.ps1`, read as text: what it may and may not do. It is run elevated by a person; no test runs it.

const SCRIPT: &str = include_str!("../scripts/egress-firewall.ps1");

/// Every `New-NetFirewallRule` line allows one program, one TCP port, one pool interface; nothing wider.
fn narrow(line: &str) -> bool {
    [
        "-Direction Inbound",
        "-Action Allow",
        "-Program $Dest",
        "-Protocol TCP",
        "-LocalPort $ProxyPort",
        "-InterfaceAlias \"vEthernet (antspawn-sw$i)\"",
    ]
    .iter()
    .all(|w| line.contains(w))
}

#[test]
fn the_only_rule_it_makes_is_narrow() {
    let made: Vec<&str> = SCRIPT
        .lines()
        .filter(|l| l.trim_start().starts_with("New-NetFirewallRule"))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(narrow(made[0]), "{}", made[0]);
    // control: the same check refuses a rule for any program
    assert!(!narrow(&made[0].replace("-Program $Dest", "")));
}

#[test]
fn it_is_a_dry_run_unless_asked_and_needs_elevation_to_act() {
    let gate = SCRIPT.find("if (-not $Apply) {").expect("a dry-run stop");
    for change in [
        "Copy-Item",
        "New-NetFirewallRule -Name",
        "New-Item -ItemType Directory",
    ] {
        assert!(
            SCRIPT.find(change).expect(change) > gate,
            "{change} before the dry-run stop"
        );
    }
    assert!(SCRIPT.contains("Run this in an elevated PowerShell"));
    assert!(
        !SCRIPT.contains("-Verb RunAs"),
        "it must not elevate itself"
    );
}
