// SPDX-License-Identifier: MIT OR Apache-2.0
//! One throwaway VM on pool slot 1, and `scripts/vm-net-probe.ps1` run inside it (ROADMAP row 44). Run as the interactive user
//! who is in Hyper-V Administrators, from the repository root; never elevates, registers nothing, and always destroys the VM.
//!
//! `cargo run --example vm_net_probe -- <base.vhdx> <base-sha256> <vm_dir> <other host address>...`
//!
//! It starts no proxy: start `spawn-egress` first to check the proxy lines, or read them as `proxy unreachable`.
//!
//! Forwarding-on control (ROW 44): with `VM_NET_PROBE_GATEWAY=10.77.1.1` set, the guest gets a default route through the host
//! before the probe, so a host that forwards between its switches would let it reach another slot's address. Run it twice,
//! forwarding Disabled (every such line must stay `closed`) and, while the owner has enabled it on `antspawn-sw1`, Enabled
//! (a line against another slot's proxy, e.g. `10.77.2.1:3128` with `spawn-egress` listening there, must turn OPEN: that is
//! the control seeing the leak). Anything else read from the two runs is not the control.

use std::time::Duration;

use antspawn::adapter::guest_secret;
use antspawn::adapter::vm_backend::{GuestNet, ScriptHost, VmHost, VmHostConfig};
use antspawn::hyperv::{PowerShell, Runner, quote};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 4 {
        eprintln!("usage: vm_net_probe <base.vhdx> <base-sha256> <vm_dir> <other host address>...");
        std::process::exit(64);
    }
    let cred = guest_secret::default_dir().expect("LOCALAPPDATA");
    let net = GuestNet {
        address: "10.77.1.2".parse().expect("address"),
        proxy: "10.77.1.1:3128".parse().expect("proxy"),
    };
    let host = ScriptHost {
        runner: PowerShell,
        cfg: VmHostConfig {
            base: a[0].clone(),
            base_sha256: a[1].clone(),
            vm_dir: a[2].clone(),
            switch: "antspawn-sw1".into(),
            net,
            memory_mb: 4096,
            vcpus: 2,
            secret_dir: cred.clone(),
        },
    };
    let vm = "antspawn-run-netprobe-0";
    let script = std::env::current_dir()
        .expect("current directory")
        .join("scripts")
        .join("vm-net-probe.ps1");
    let others: Vec<String> = a[3..]
        .iter()
        .map(|s| {
            s.parse::<std::net::Ipv4Addr>()
                .expect("an IPv4 address")
                .to_string()
        })
        .map(|s| quote(&s).expect("quote"))
        .collect();
    let probe = (|| {
        host.verify_base()?;
        host.create(vm)?;
        host.start(vm)?;
        // only ok/failed leaves these: their failure text may come from a step that handled the password
        guest_secret::fresh()
            .and_then(|p| host.provision(vm, &p))
            .map_err(|_| "provision failed".to_string())?;
        host.wait_ready(vm, Duration::from_secs(300))
            .map_err(|_| "ready or guest network setup failed".to_string())?;
        let pre = guest_secret::credential_preamble(&cred, vm)?;
        if let Ok(gw) = std::env::var("VM_NET_PROBE_GATEWAY") {
            let gw: std::net::Ipv4Addr = gw
                .parse()
                .map_err(|_| "VM_NET_PROBE_GATEWAY is not an IPv4 address".to_string())?;
            PowerShell
                .run(&format!(
                    "$ErrorActionPreference='Stop'\n{pre}Invoke-Command -VMName '{vm}' -Credential $cred -ScriptBlock {{ param($g) $i = (Get-NetIPAddress -AddressFamily IPv4 | Where-Object {{ $_.IPAddress -eq '{}' }}).InterfaceIndex; New-NetRoute -DestinationPrefix '0.0.0.0/0' -NextHop $g -InterfaceIndex $i | Out-Null; Write-Output ('guest default route via ' + $g) }} -ArgumentList '{gw}'\n",
                    net.address
                ))
                .map_err(|e| format!("setting the guest gateway failed: {e}"))
                .map(|o| print!("{o}"))?;
        }
        PowerShell
            .run(&format!(
                "$ErrorActionPreference='Stop'\n{pre}Invoke-Command -VMName '{vm}' -Credential $cred -FilePath {} -ArgumentList '{}',@({})\n",
                quote(&script.display().to_string())?,
                net.proxy,
                others.join(",")
            ))
            .map_err(|e| format!("the probe did not run: {e}"))
    })();
    let destroyed = host.destroy(vm);
    match (&probe, &destroyed) {
        (Ok(out), Ok(())) => print!("{out}"),
        (p, d) => {
            eprintln!(
                "probe: {:?}; destroy: {:?}",
                p.as_ref().err(),
                d.as_ref().err()
            );
            std::process::exit(1);
        }
    }
}
