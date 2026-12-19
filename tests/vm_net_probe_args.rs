// SPDX-License-Identifier: MIT OR Apache-2.0
//! `examples/vm_net_probe.rs` hands `scripts/vm-net-probe.ps1` three arguments by position (proxy, other host
//! addresses, runner-check flag). A reordered `param(...)` block silently binds the flag to `$Ports` (found on
//! 2026-12-19, ROADMAP row 46), so the declared order is pinned here.

fn declared_parameters(script: &str) -> Vec<String> {
    let start = script.find("param(").expect("the script has a param block");
    let body = &script[start..];
    let end = body.find("\n)").expect("the param block closes");
    body[..end]
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            // a declaration line is `[Type]$Name` or `[Parameter(...)][Type]$Name`, never a comment line
            if l.starts_with('#') {
                return None;
            }
            let dollar = l.find('$')?;
            let name: String = l[dollar + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

#[test]
fn the_third_positional_parameter_is_the_runner_check_flag() {
    let script = include_str!("../scripts/vm-net-probe.ps1");
    let names = declared_parameters(script);
    assert_eq!(
        &names[..3],
        ["Proxy", "HostAddresses", "RunnerCheck"],
        "positional order the host relies on"
    );
    assert!(
        names.contains(&"Ports".to_string()),
        "Ports is still declared"
    );
}

#[test]
fn the_old_order_is_rejected_by_the_check() {
    // control: the order of 0.3.9 (flag declared after Ports) must fail the same predicate
    let old = "param(\n    [string]$Proxy,\n    [string[]]$HostAddresses,\n    [int[]]$Ports = @(22),\n    [string]$RunnerCheck = '0'\n)\n";
    let names = declared_parameters(old);
    assert_ne!(&names[..3], ["Proxy", "HostAddresses", "RunnerCheck"]);
}

#[test]
fn the_host_passes_three_arguments() {
    let example = include_str!("../examples/vm_net_probe.rs");
    assert!(
        example.contains("-ArgumentList '{}',@({}),'{}'"),
        "the example's argument list changed: re-pin the parameter order"
    );
}
