kind: `vm_net_probe` example: guest gateway and peer guest options; forwarding-on control recorded as unmeasured
---
- **`examples/vm_net_probe.rs`** gains `VM_NET_PROBE_GATEWAY` (a default route for the guest) and `VM_NET_PROBE_PEER=1` (a second guest on `antspawn-sw2` with its own listener, probed from the first). Examples only; the library and the launchers are unchanged.
- **Measured, negative:** with `antspawn-sw1` forwarding Enabled in two elevated windows the probe still read the other slot closed, so the forwarding-on switch control of ROADMAP row 44 is **unmeasured**; the closed paths and the proxy path stand (`docs/MEASUREMENTS.md`, 2026-12-15).
