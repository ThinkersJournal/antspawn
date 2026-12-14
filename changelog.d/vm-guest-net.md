kind: **BREAKING**: `vm-host.toml` needs `guest_address` and `proxy`
---
- **A runner VM now gets a network.** The pool switch has no DHCP and nothing addressed the guest, so it could not have reached the proxy. After boot the adapter sets the static address, no gateway, no DNS, and the proxy variables, and reads them back; the runner process gets the proxy too. `proxy` must be one of the group's `egress_listen`. In the library, `VmHostConfig` and `VmTransport` gain a `net` field.
- **`scripts/egress-firewall.ps1`** (elevated, dry run by default) installs `spawn-egress.exe` and allows the pool switches to reach it on the proxy port.
- **Measured:** from a guest on `antspawn-sw1`, direct TCP and UDP, DNS and host ports were closed, with positive controls (`docs/MEASUREMENTS.md`). The proxy path is not measured yet.
