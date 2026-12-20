# The runner inside the sealed base image (ROADMAP rows 46 and 42): design, no image change

Status: **PM ruled B on 2026-12-19** (A and C ruled out; no base or image change); implemented as `adapter::runner_stage` and used by the row 46 probe via `VM_NET_PROBE_RUNNER_ZIP`. The text below is the proposal as written. **No image or base change is made or implied.** Read 2026-12-19 on this box and at
`main` ffa3a6f.

## Why it matters now

Row 46 asks whether the real runner process, started the way the adapter starts it, reaches GitHub only through the egress
proxy. Run 2 on 2026-12-19 (14:02-14:04Z) printed `runner check with proxy ...: not found: C:\runner\Runner.Listener.exe` and
the same for no proxy: the sealed base `C:\vmimages\pilot\core-sealed-base.vhdx` (sha256 `98306bf9...dae8`, 2026-12-14) does
not hold the runner at that path. **Runner check not measured.**

## What exists

- The pin: `src/adapter/runner_pin.rs`, runner 2.338.1; the zip `actions-runner-win-x64-2.338.1.zip` (104,210,469 bytes, sha256
  `478f533a...7ff9`, as checked by `scripts/vm-pilot-install.ps1 -Step Runner` before anything is copied).
- The install step already extracts it to `C:\runner` with no `config.cmd` run and no credentials.
- The earlier bakes (`core-runner-base`, `core-vendor-base`) carried it; the 2026-12-14 rebake to `core-sealed-base` did not
  (read from the probe output; the build log was not re-read).

## Options

**A. Bake it into a new base.** Run the `Runner` step in the pilot VM and bake a new read-only VHDX. Cost: one more image of
about 18 GB on `C:\vmimages` (a new hash; the old file stays), a rebake session with the pilot VM, and the seal question below.
Risk: a second base to keep in step with the runner pin; every pin bump is another image.

**B. Deliver it per VM.** Keep the base untouched. At start the host copies the already-verified zip into the guest over
PowerShell Direct (the adapter already delivers the JIT config that way) and extracts it to `C:\runner` before use. Cost: about
100 MB copy per VM (seconds on the 5 s delivery measured) and a hash check on the host before the copy. Risk: the extract
step runs in a guest that has no runner until then; a pin bump needs no new image.

**C. Measure with a stand-in.** For row 46 only, use any signed HTTPS client already in the base with the same proxy variable
and the runner's own proxy handling untested. Cheapest, but it answers a different question; it is listed so the PM can
rule it out.

## Recommendation

B for the adapter, and the same B step inside the row 46 probe so the measurement needs no image change. Verification stays
as it is today: the host checks the zip's length and sha256 against `runner_pin.rs` immediately before every copy, and the
guest-side tree is never trusted for anything but being the runner.

## How the seal stays sealed (A and B)

The base stays read-only and its hash stays the one in `docs/proof/vm/vm-host.toml`; each VM is a differencing child that is
destroyed at the end. Under A the seal is a new file with a new recorded hash; under B nothing about the base changes.
No credential is placed in any image: the JIT config reaches the runner in memory only (`CLAUDE.md`, board 260).

## Where B's credential comes from

B adds no credential and no file. PowerShell Direct needs the guest's Administrator credential, and the adapter already has one
for every VM it starts: a fresh 256-bit password made per VM (`adapter::guest_secret::fresh`), given to the host PowerShell on
stdin (never a script, argument, environment block or log), set in the guest by the base image's startup task over the VM bus,
and kept only as the per-VM DPAPI CurrentUser blob (`%LOCALAPPDATA%\antspawn\guests\<vm>.cred`, ACL: this user and SYSTEM)
that `guest_secret` already writes and removes when the VM is destroyed. The runner-zip copy and the JIT delivery use that
same credential in the same session. The probe example already works this way (`provision`, then `credential_preamble`).
So B does not need the removed long-lived credential, and it does not need a new store. If the PM wants the per-VM blob gone
too (nothing on disk even for one VM's life), B cannot copy anything over PowerShell Direct and would need another channel;
that is not designed here.

## Needs a ruling

1. A or B (recommendation B). 2. Whether the row 46 probe may copy the verified zip into its throwaway guest. 3. Who rebakes if A
is chosen (the pilot VM needs the Hyper-V Administrator rights the broker account holds).
