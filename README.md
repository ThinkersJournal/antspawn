# AntSpawn

Run **one job** in a **clean sandboxed environment** on a Windows host (for CI runners and agent harnesses that need a fresh, confined run per job): create it, load only what the job declares,
run, collect the declared outputs, destroy it. Command: `spawn`. Licence: MIT OR Apache-2.0 ([MIT](LICENSE-MIT), [Apache-2.0](LICENSE-APACHE)). Source: <https://github.com/ThinkersJournal/antspawn>.

Launchers (`account`, `windows-sandbox`, later `sandboxie`, `hyperv`, `container`) are pluggable, and
what each can do is **tested, never asserted**: a capability is off until its row in `matrix/` says
`yes`, and every test has a known-bad control that must fail the launcher it should fail.

Status: pre-1.0 (the version is in `Cargo.toml`; a breaking change moves the second number). Two launchers are certified by `matrix/launchers.tsv`: `account` (a restricted Windows account
on the host) and `windows-sandbox` (a fresh Windows Sandbox VM); `naive` is the known-bad control that fails every
test. Which capability each has is whatever `spawn matrix` prints; nothing here overrides it. Design:
[docs/DESIGN.md](docs/DESIGN.md); measurements, with their dates and refs: [docs/MEASUREMENTS.md](docs/MEASUREMENTS.md);
work queue: [ROADMAP.md](ROADMAP.md). Launchers never elevate or create accounts; one-time privileged setup is the
operator's, and a launcher that finds it missing says so and stops.

## Build and requirements

Windows host, Rust 1.95 or newer (edition 2024): `cargo build --release` builds `spawn` and the helper binaries into `target/release`.
`spawn matrix`, `spawn check` and `spawn providers` need nothing else. Running a job needs a launcher that is set up: `account`
needs a one-time, elevated setup by the machine's owner (`scripts/account-setup.ps1`; AntSpawn never elevates or creates accounts
itself), and `windows-sandbox` needs the Windows Sandbox feature turned on. A launcher that finds its setup missing says so and stops.

## A job

`job.toml` (strict: an unknown key is an error; the fields are listed in [docs/DESIGN.md](docs/DESIGN.md)):

```toml
[job]
name = "hello"
cmd = ["cmd", "/c", "echo hello> out.txt"]

[limits]
time_s = 30

[needs]
network = "off"

[[output]]
guest = "out.txt"
name = "hello"
```

`spawn check job.toml` validates it and lists the capabilities it needs (here the four isolation ones plus `network.off`);
`spawn run job.toml` runs it in a launcher that has all of them and collects the declared outputs.

## Commands

```
spawn check job.toml          # validate a job spec and list the capabilities it needs
spawn providers job.toml      # every launcher, those that satisfy the spec first, naming what each lacks
spawn matrix                  # print the recorded capability matrix
spawn run job.toml            # provision, run, collect declared outputs, destroy
spawn session --workspace copy --root DIR    # one long-lived session driven by JSON lines on stdin
spawn adapter --config FILE   # turn queued GitHub Actions jobs into runners (needs a configuration file)
```

`spawn session` reaches a real project folder in one of two modes: `copy` (edits come back as a reviewed change
set that is applied by hash) or `bind` (the account edits the folder in place, and the grant is removed at close).
In `bind` mode the account cannot write the protected paths that existed at open (`.git`, `.github`, `CLAUDE.md`
and the like), nor rename, move or delete the folders that hold them. A protected path it creates is not denied:
the harness reads those from `new_protected_paths`. At close, files the account made are taken back to their
parent's access list without following links; one it locked to itself makes `close` fail by name.

With `ANTSPAWN_POOL=account:task,...` set, `spawn session` leases one account of the pool per session, so sessions
can run side by side ([docs/ACCOUNT-POOL-SETUP.md](docs/ACCOUNT-POOL-SETUP.md)). Tested with fakes only: no live pool
run has happened, and the pool serves `copy` mode and plain sessions, not `bind`.

Not yet: `spawn adapter`'s live run is not measured end to end. No launcher
other than the two above is in the matrix; a Hyper-V runner VM path sits behind `spawn adapter` instead
([docs/RUNNER-VM-PATH.md](docs/RUNNER-VM-PATH.md)), with its measurements in `docs/MEASUREMENTS.md`.
