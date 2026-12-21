// SPDX-License-Identifier: MIT OR Apache-2.0
//! One throwaway VM on pool slot 1, and `scripts/vm-net-probe.ps1` run inside it (ROADMAP row 44). Run as the interactive user
//! who is in Hyper-V Administrators, from the repository root; never elevates, registers nothing, and always destroys the VM.
//!
//! `cargo run --example vm_net_probe -- <base.vhdx> <base-sha256> <vm_dir> <other host address>...`
//!
//! Runner check (ROW 46): with `VM_NET_PROBE_RUNNER=1` the probe also runs `Runner.Listener.exe --check` in the guest, with the proxy
//! set and again without. To put the runner in the guest first, also set `VM_NET_PROBE_RUNNER_ZIP=<the pinned zip>`: the host checks its
//! length and sha256 against `runner_pin` and copies it in over PowerShell Direct first (`adapter::runner_stage`).
//!
//! It starts no proxy: start `spawn-egress` first to check the proxy lines, or read them as `proxy unreachable`.
//!
//! Forwarding-on control (ROW 44): with `VM_NET_PROBE_GATEWAY=10.77.1.1` set, the guest gets a default route through the host
//! before the probe, so a host that forwards between its switches would let it reach another slot's address. Run it twice,
//! forwarding Disabled (every such line must stay `closed`) and, while the owner has enabled it on `antspawn-sw1`, Enabled
//! (a line against the second guest below must turn OPEN: that is the control seeing the leak). The host's own other
//! addresses cannot show it: the host is strong-host (`WeakHostReceive` Disabled), so it drops them whatever Forwarding says.
//! With `VM_NET_PROBE_PEER=1` a second VM starts on `antspawn-sw2` (`10.77.2.2`, default route `10.77.2.1`, an inbound allow and
//! a listener on TCP 3129 of its own) and `10.77.2.2` is probed from the first guest; Disabled it must read closed, Enabled OPEN.

use std::time::Duration;

use antspawn::adapter::vm_backend::{GuestNet, ScriptHost, VmHost, VmHostConfig};
use antspawn::adapter::{guest_secret, runner_stage};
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
            runner_dir: r"C:\runner".into(),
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
    let peer = "antspawn-run-netprobe-1";
    let peer_on = std::env::var("VM_NET_PROBE_PEER").is_ok();
    let host2 = ScriptHost {
        runner: PowerShell,
        cfg: VmHostConfig {
            switch: "antspawn-sw2".into(),
            net: GuestNet {
                address: "10.77.2.2".parse().expect("address"),
                proxy: "10.77.2.1:3128".parse().expect("proxy"),
            },
            ..host.cfg.clone()
        },
    };
    let mut others = others;
    if peer_on {
        others.push(quote("10.77.2.2").expect("quote"));
    }
    let probe = (|| {
        host.verify_base()?;
        if peer_on {
            host2.create(peer)?;
            host2.start(peer)?;
            guest_secret::fresh()
                .and_then(|p| host2.provision(peer, &p))
                .map_err(|_| "peer provision failed".to_string())?;
            host2
                .wait_ready(peer, Duration::from_secs(300))
                .map_err(|_| "peer ready or network setup failed".to_string())?;
            let pre2 = guest_secret::credential_preamble(&cred, peer)?;
            PowerShell
                .run(&format!(
                    "$ErrorActionPreference='Stop'\n{pre2}Invoke-Command -VMName '{peer}' -Credential $cred -ScriptBlock {{ $i = (Get-NetIPAddress -AddressFamily IPv4 | Where-Object {{ $_.IPAddress -eq '10.77.2.2' }}).InterfaceIndex; New-NetRoute -DestinationPrefix '0.0.0.0/0' -NextHop '10.77.2.1' -InterfaceIndex $i | Out-Null; New-NetFirewallRule -DisplayName netprobe-peer -Direction Inbound -Protocol TCP -LocalPort 3129 -Action Allow | Out-Null; Start-Process powershell.exe -WindowStyle Hidden -ArgumentList '-NoProfile','-Command','$l=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Any,3129);$l.Start();$e=(Get-Date).AddMinutes(20);while((Get-Date) -lt $e){{if($l.Pending()){{$l.AcceptTcpClient().Close()}}else{{Start-Sleep -Milliseconds 100}}}}'; Start-Sleep 8; $c = New-Object Net.Sockets.TcpClient; $ok = $c.ConnectAsync('10.77.2.2', 3129).Wait(2000) -and $c.Connected; $c.Close(); Write-Output ('peer own listener 10.77.2.2:3129: ' + $(if ($ok) {{ 'OPEN' }} else {{ 'closed' }})) }}\n"
                ))
                .map_err(|e| format!("peer setup failed: {e}"))
                .map(|o| print!("{o}"))?;
        }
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
        // ROW 46: copy the host-verified pinned zip into the guest first (length and sha256 checked now)
        if let Ok(zip) = std::env::var("VM_NET_PROBE_RUNNER_ZIP") {
            let stage = runner_stage::stage_script(std::path::Path::new(&zip), vm, &pre)?;
            PowerShell
                .run(&stage)
                .map_err(|e| format!("staging the runner failed: {e}"))
                .map(|o| print!("{o}"))?;
        }
        PowerShell
            .run(&format!(
                "$ErrorActionPreference='Stop'\n{pre}Invoke-Command -VMName '{vm}' -Credential $cred -FilePath {} -ArgumentList '{}',@({}),'{}'\n",
                quote(&script.display().to_string())?,
                net.proxy,
                others.join(","),
                // ROW 46: also run the runner's own connectivity check, with and without the proxy
                if std::env::var("VM_NET_PROBE_RUNNER").is_ok() { "1" } else { "0" }
            ))
            .map_err(|e| format!("the probe did not run: {e}"))
    })();
    let destroyed = host
        .destroy(vm)
        .and(if peer_on { host2.destroy(peer) } else { Ok(()) });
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
