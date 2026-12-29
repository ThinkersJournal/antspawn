# Measurements

Each entry: what was measured, over what, on which ref, on which date. Nothing here certifies a
launcher; only a `yes` row in `matrix/launchers.tsv` does.

> **Superseded statements (corrected 2026-10-30):** the lines below that say the Windows Sandbox "never starts" or "cannot run" from a tool shell (the 2026-10-22 entry's
> "which a tool shell lacks", the 2026-10-23 entry's "cannot run from a tool shell", and the 2026-10-24 slangc entry's "from this lane's tool shell the sandbox never starts") describe the
> `WindowsSandbox.exe <file>.wsb` stub. Since 0.0.29 the launcher drives `wsb.exe`, and the `windows-sandbox` tests run from a tool shell without elevation (see "Windows
> Sandbox crash: cause found" below, the 2/2 run). The older entries stay as history.

## 2026-10-22: runner mechanics without the restricted account (ref: PR2b branch, 0.0.4)

`spawn-runner serve` run as the invoking user against a throwaway root (`tests/runner.rs`, Windows,
6 tests, all passed): the Job Object kills a forked survivor before `exit.code` is published; the
work dir is wiped; a file left by one job is absent for the next; `time_s = 1` stops a 20 s sleep;
copy-in/copy-out round trips; a spec above the `runner.toml` ceiling is refused before anything is
spooled; a missing setup is `NotProvisioned`.

Not measured: anything that depends on the account being a different principal (read-outside,
ACLs, firewall, the task trigger). `tests/account.rs` prints `UNVERIFIED` until
`scripts/account-setup.ps1 -Apply` has been run.

## 2026-10-22: `naive` baseline for the timing harness (ref: PR7 branch on a3cbe55, 0.0.7)

`cargo run --example measure -- naive 5`, debug build, this box: median ms provision=0 run=24 collect=0
destroy=0; 5 jobs of a 2 s sleep at once finished in 2039 ms (ok=5), so `naive` runs jobs in parallel with
about 40 ms overhead. This is the control for the real launchers: it has no isolation to pay for. `account`
and `windows-sandbox` printed UNVERIFIED (no `runner.toml`; no `WindowsSandbox.exe`); their numbers wait on the
elevated setup.

## 2026-10-22: `account` launcher live (ref: pr9-account-setup-fix on fd5b2cb, 0.0.9)

Setup was run elevated by CireSnave with `C:\Program Files\antspawn`. First task start failed with
LastTaskResult 0x80070005 (task event 203): the script's deny ACE (W,D,DC) on BinDir includes SYNCHRONIZE, which
CreateProcess needs, and `SeBatchLogonRight` had not been granted. After granting the right and removing the deny
the task ran as `antspawn-run`, LastTaskResult 0 (PM read-back). PR9 fixes the script; the fixed script itself has
NOT been re-run elevated (UNVERIFIED).

`cargo test --test account` (clean worktree of origin/main + PR9, debug): 3 passed, 0 failed, 0 ignored, 45 s:
`account_cannot_read_a_host_file_outside_its_environment`, `account_leaves_nothing_for_the_next_run`,
`account_kills_a_forked_survivor`. Known-bad control: `tests/negative.rs` runs the same probes against `naive`,
which must fail every one (passes in CI; not re-run this session).

`cargo run --example measure -- account` (5 rounds, debug): median ms provision=4 run=461 collect=0 destroy=11.
5 jobs of a 2 s sleep at once: ok=5, wall 11284 ms, so jobs run SERIALLY (about 5 x 2 s plus about 0.25 s each);
the task is registered `MultipleInstances IgnoreNew` and `serve` handles one job at a time. `concurrent` is not
claimed for `account`.

Not measured: `schtasks /Run` by a non-admin vs a named pipe; the matrix was not regenerated.

## 2026-10-22: slangc proof and `windows-sandbox` (ref: pr10-sandbox-proof on 6faf909, 0.0.10)

`cargo test --test slangc_proof -- --nocapture` (debug): `slangc_through_account_matches_the_host` PASSED twice, SPIR-V
(168 bytes) byte-identical to the host's, total 11.9 s (cold) and 2.4 s.

`windows-sandbox`: **no job has completed.** `WindowsSandbox.exe` is now present, but the logon command never ran:
`tests/slangc_proof.rs` timed out at 120 s, and again at 240 s with absolute guest paths; a hand-written `.wsb` whose
only logon command was `cmd.exe /c echo hi > C:\antspawn\out\x.txt` produced no file in 200 s; a launcher spec running
`whoami` timed out. The Application log shows APPCRASH of `WindowsSandboxRemoteSession.exe` (0.8.107.0, KERNELBASE.dll
10.0.26100.9711) around these launches (not matched one-to-one with each). Cause unknown; one suspicion is that the
remote-session client needs an interactive desktop, which a tool shell lacks (untested). Not claimed: that the feature
fails when started interactively.

Correction to the PR7 harness: `measure -- windows-sandbox` printed `run=61 s` and `ok=...`; 61 s is the harness's own
`time_s = 60` limit expiring, not a boot time, and the harness does not check `Exit`. Ignore those numbers. The matrix
row stays `no`.

## 2026-10-23: `slangc_proof` from an interactive desktop (ref: origin/main 3a6432b, 0.0.10; run by CireSnave, pasted output relayed by the PM)

`account` PASSED: provision_s=0.11 total_s=16.29 spirv_bytes=168, matches the host.

`windows-sandbox` FAILED at `tests/slangc_proof.rs:75`, which is `env.destroy().unwrap()`, with `Io(Os code 32 "being used
by another process")`: a sharing violation removing the job's temp root, not an APPCRASH. `run` and `collect` returned
`Ok` before it, so from an interactive desktop the VM boots and runs the logon command (the exit code was never
compared, since `through` unwrapped `destroy` first, so SPIR-V equality is still UNVERIFIED). The tool-shell failures
above therefore point at the non-interactive session, not at the feature. Cause of the sharing violation: the VM
holds its mapped folders open for a while after its client is killed (inferred, not observed); the fix retries
the removal (`remove_dir_retrying`, unit-tested with a held file). Not yet re-run on the desktop.

## 2026-10-23: GitHub client against the live App (ref: pr13-github-client on e0d79ba, 0.0.13)

`cargo run --example github_proof -- probe <adapter.toml>` as `cires` (the account that holds the DPAPI key), App
`antspawn-runner` (id 5441608), org installation 174476958 on ThinkersJournal: DPAPI decrypt, RS256 JWT and installation
token exchange succeeded, and `GET /orgs/ThinkersJournal/actions/runners` answered with 0 runners; the first call,
including key load, JWT and token exchange, took 760 ms (debug build, one sample). Before the PM created the group,
`runner_group` answered `Rejected: runner group ... does not exist` (the same call is the known-bad control for the run below).

Then, with the PM's group `antspawn-account` (id 3, visibility `selected`, only `ThinkersJournal/antspawn-proof`, id
1431038343, public repos off): `probe` read it back as `visibility=selected repos=["ThinkersJournal/antspawn-proof"]`, and
`github_proof -- jit <adapter.toml> antspawn-account` (through `Minter`, so `verify_group` ran first) printed:

    PROOF minted runner `antspawn-proof-1792759671` in 1763 ms (jit config 4096 bytes, not shown)
    PROOF registered: id=123 status=offline busy=false
    PROOF removed: runner `antspawn-proof-1792759671` absent from the list = true

exit 0. A `probe` afterwards listed 0 runners in the org (the same client reads before and after, so this is not an
independent check). The mint-to-listed and delete calls are verified once, debug build, one sample; no job ran, so
runner start-up and an unused runner's cleanup by GitHub's own expiry are not measured. UNVERIFIED: rate-limit
handling against GitHub, paging past 100 groups/repos/runners, and the ubuntu build of `ring`/`ureq` (CI will say).

## 2026-10-23: `windows-sandbox` STATUS_DLL_NOT_FOUND and `account` timing variance (ref: pr14-sandbox-crt on e0d79ba, 0.0.14)

CireSnave's desktop re-run on 0.0.12 (relayed by the PM): the retry fix worked (VM ran, collected, destroyed), but
`slangc` exited `Code(-1073741515)` = 0xC0000135 STATUS_DLL_NOT_FOUND. `dumpbin /dependents` (VS 18, 14.52.36815) on
`slangc.exe` and each of the seven `slang*`/`glslang*` DLLs the test stages (VulkanSDK 1.4.350.0) lists, besides OS DLLs
(kernel32, advapi32, user32, shell32, ole32 and the `api-ms-win-crt-*` Universal CRT, which Windows ships), exactly
`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`. The test copied none of them. Red-first: the new test
`staged_tools_carry_the_visual_cpp_runtime_slangc_imports` failed with all three "not staged"; after `stage_tools` copies
them from `System32` (the installed Visual C++ Redistributable; test-time only, not committed) it passes, and the `account`
proof still passes (spirv_bytes=168). Whether the sandbox now loads them is UNVERIFIED: it cannot run from a tool shell and
needs CireSnave's next desktop run. Other missing dependencies would show as the same exit code; this fixes the three found.

`account` timing: CireSnave saw total_s 16.29, then 108.72 on the next run. Here, same code, on an otherwise ordinary
dev box (CPU 20-40% from other work), eight runs gave total_s 11.88 (cold), 2.40, 5.59, 2.16, 9.59, then five steady at
2.21-2.64 (per-phase after this PR: provision 0.05, run 2.1-2.5, collect 0.00, destroy 0.07-0.09). So the cost sits in
the run phase (Task Scheduler start plus `slangc`), varies by about 4x here with load, and 108 s was NOT reproduced; the cause
is unknown (load, Defender scanning of the 74 MB tools copy, or scheduler start latency are candidates, none tested). The
`MEASURE` line now splits the phases, so the next slow run says which phase it was.

## 2026-10-23: pinned runner fetch and unpack (ref: pr16-runner-fetch on 0e1cb0f + PR15, 0.0.16)

`cargo run --release --example runner_fetch -- <cache> <dir>` as `cires`, empty cache: download plus pinned-digest check
took 2842 ms, a second `verify_file` passed, unpack took 6995 ms (one sample each, release build, home network), and
`run.cmd`, `config.cmd`, `bin/Runner.Listener.exe` were present. The known-bad controls are unit tests (path-climbing
entry refused with no file written outside; a tampered cached file is deleted, not reused). The runner was not started.

## 2026-10-23: `account` certified (ref: pr17-certify-account on 0.0.16 + this change, 0.0.17)

`cargo test --test account -- --test-threads=1` as `cires`: 5 of 5 pass (read-outside, write-outside, clean slate, forked survivor
killed, no network), then `cargo run --example matrix` wrote `yes` rows for those five capabilities. The network probe
connects to 1.1.1.1:443; its control (this process connecting to the same address) succeeded, and the same probe run through
`naive` connected, so the probe can fail. `account` refuses nothing it was not already built to refuse; `write-outside` targets a
file under the launcher user's temp dir, which the account has no ACL on. Afterwards `spawn providers` lists `account` as
satisfying all default needs and `spawn run <cmd.exe /c dir spec> --launcher account` exited 0. One sample each; the firewall
rule (`antspawn-run: block all outbound`) is the claimed cause of the network result and was not toggled to test that.

## JobSource live (2026-10-23, main 75688eb + the `queued` mode of 0.0.22)

`cargo run --example github_proof -- queued <adapter.toml> ThinkersJournal/antspawn-proof` as `cires`: the JWT and installation-token
exchange worked (the same App listed runners in the earlier `probe`), then `GET /repos/ThinkersJournal/antspawn-proof/actions/runs`
failed `HTTP 403: Resource not accessible by integration`. Cause read from the message: the installation lacks the repository
permission `Actions: read`. Not retried; the App's permissions are CireSnave's to change. `JobSource` remains UNVERIFIED against
GitHub. Control not re-run this session: the earlier `probe` and `jit` runs (above) used the same App and token path and succeeded.

Board 264 (2026-10-23 17:57, same code at main 00b2aad): CireSnave granted `Actions: Read-only`. `queued` now answers `ok: 0
queued job(s) in 916 ms` (no 403); `github_proof perms` reads back `actions=read`, `metadata=read`,
`organization_self_hosted_runners=write` (3 granted). Zero jobs cannot tell "works" from "sees nothing", and `antspawn-proof` is
empty (contents API 404, no workflow), so there is no positive control yet: `JobSource` stays UNVERIFIED until a queued job
is listed.

Positive control (2026-10-23 18:00, same code): the PM pushed a never-running workflow `queue-probe.yml` to `antspawn-proof` (commit
417f87a2) and dispatched run 40047740331 on `[self-hosted, antspawn-nonexistent]`; `queued` then printed `ok: 1 queued job(s) in
1851 ms` and `QueuedJob { run_id: 40047740331, job_id: 120733219368, labels: ["self-hosted", "antspawn-nonexistent"] }`. Zero
before, one after, and the run id and labels are the dispatched ones, so `JobSource` is VERIFIED for the queued-run listing.
Not covered: paging past 100 runs, rate-limit handling. The PM cancels the run and removes the file after this row.

## 2026-10-24: `windows-sandbox` slangc `TimedOut` diagnosed (ref: main 00b2aad, 0.0.22; fix in 0.0.23)

CireSnave's desktop run of 0.0.22 (relayed by the PM): `account` PASSED (run_s=3.29, 168 bytes, identical to the host);
`windows-sandbox` `exit=TimedOut provision_s=0.00 run_s=241.34 destroy_s=2.02`. `provision_s=0.00` is expected, not a symptom:
`provision` only writes files, the VM starts in `run`. Cause found on this box, no VM needed: `job.cmd` ended `echo %RC%>
"...\exit.code"`, and cmd reads a one-digit number before `>` as a handle (`0>`), so the redirect never happens. Probe, cmd
batch, `RC=0`: `echo %RC%> f` left f at 0 bytes; `RC=17` left 4 bytes; `>f echo %RC%` with `RC=0` left 3 bytes. An empty
`exit.code` does not parse, so `run` polled to the 240 s limit. The 0.0.12 run returned `-1073741515` only because that code
has more digits. This fits every number in the report; it does not explain the pop-up dialog CireSnave saw, which is
UNVERIFIED on his desktop (0.0.23 adds `trace.log`/`cmd.log` and event capture to show it). Separately, from this lane's
tool shell the sandbox never starts, and now there is a reason: 0.3 s after `WindowsSandbox.exe` starts,
`WindowsSandboxRemoteSession.exe` (package 0.8.107.0) dies, Application log APPCRASH, `System.IO.FileNotFoundException: Could
not load file or assembly 'WinRT.Runtime, Version=2.2.0.0 ...'` at `InitializeGlobalVtableLookup` (event 17:50:53, test start
17:50:52.78; the same crash is logged on 10-22 and earlier on 10-23, i.e. every start from here; `WinRT.Runtime.dll` exists
in the package folder, its version unread). `guest trace.log` was never produced, so the guest never ran. Whether CireSnave's
pop-up is this crash is UNVERIFIED: the same `Get-WinEvent` on his run would show it. Tests: the generated script is run on the host;
the old form is the known-bad control (empty file for `hostname`'s code 0). Not run in a VM here. The next desktop run decides.

## Windows Sandbox crash: cause found, launcher moved to `wsb.exe` (2026-10-23 local, main bba0da5 + 0.0.29)

Replaces the earlier "host health" note, whose "cause UNKNOWN / suspect launch context" is retracted.

- Not the package, the feature or virtualization: `WinRT.Runtime.dll` (2.2.0.0) is in the package folder, Authenticode Valid,
  readable by Users, same SHA-256 in a copy; hypervisor present, `vmcompute`/`vmms`/`HvHost` running, WSL2 VMs running, no
  pending reboot, 21 GB free RAM, VBS on. The host was a console session of the same user as CireSnave's desktop.
- Cause: the client crashes only when started WITHOUT package identity. Every crash event (ours and CireSnave's 20:35) has an
  empty "Faulting package full name". Running `...\WindowsApps\<pkg>\WindowsSandboxRemoteSession.exe` directly reproduced
  `0xe0434352 FileNotFoundException WinRT.Runtime 2.2.0.0` (with `COREHOST_TRACE`, the file is in the trusted-assembly list);
  a copy of the folder run from `%TEMP%` got past that load and died with a plain `System.Exception`, the text of the pop-up
  "Windows Sandbox failed to initialize. Exception of type 'System.Exception' was thrown."; started through the package's
  app-execution alias the client stayed up and `vmmemWindowsSandbox` started, and CireSnave saw a full desktop.
- So `System32\WindowsSandbox.exe <file>.wsb`, which this launcher used through 0.0.28, starts the client without identity here.
  UNVERIFIED: why that worked on 2026-10-23 afternoon (the run that reached `destroy`). Why identity matters for the load is
  not established; the fix does not depend on it.
- Fix (0.0.29): the launcher drives the package's own CLI, `%LOCALAPPDATA%\Microsoft\WindowsApps\wsb.exe`: `start -c <config>`
  (id in about 6 s), `exec --id <id> -r System -c "cmd.exe /c C:\antspawn\in\job.cmd"`, `stop --id <id>`. A `LogonCommand` in the
  start configuration never ran (126 s, no interactive guest logon); `exec -r ExistingLogin` answers `A specified logon
  session does not exist (0x80070520)`, so the job runs as SYSTEM inside the throwaway VM (see `docs/DESIGN.md`).
- `slangc_through_windows_sandbox_matches_the_host` (run from a tool shell, no elevation, no one at the desktop): exit 0, 168
  SPIR-V bytes identical to the host's, provision 0.01 s, run 38.1 s, destroy 3.6 s, total 41.8 s; `wsb list` empty after. One sample.
- `cargo test --test windows_sandbox -- --test-threads=1` (2/2): inside the VM `C:\Projects` and the host profile are not
  readable, a read-only mount is not writable, `ping 1.1.1.1` fails; controls: `C:\Windows` readable and `%TEMP%` writable in
  the guest, and the same probe script run on the host reports `read_profile=LEAK` and `net=LEAK`. A run killed outright leaves
  its VM listed (control), and the next run's `reap_orphans` stops it. Not measured: other hosts, concurrent sandboxes, GPU.
  The matrix row for `windows-sandbox` stays `no` until the matrix probes certify it.
- A first probe of the read-only mount reported a false `LEAK`: `echo x> file >nul` lets the last redirect win and the write
  went to `nul`. The probe now uses `copy nul`; the earlier reading was a test bug, not a hole (read-only mount checked by hand: no
  file appeared on the host).

## windows-sandbox certified in the matrix (2026-10-24, 0.0.30 on main 3ab115d)

- `cargo run --example matrix` on this host re-earned 5 `yes` for `windows-sandbox` (read, write, write+exists, fork, connect), one VM per
  probe, and the 5 `account` and 5 `no` `naive` rows again; rows gained a new `probed_at` only. `--check` green with and without `--no-privileged`.
- The guest runs the Smart App Control policy (`VerifiedAndReputableDesktop`, event 3096 in its CodeIntegrity log). It lets an UNSIGNED exe
  start once per VM and then blocks it: `spawn-probe.exe sleep 0` printed rc=0 at t+1 s and "blocked by your organization's Device Guard policy"
  (rc 1073751882) on every later start, in 3 VMs; signed Windows tools (`cmd`, `curl.exe`, `powershell`) were never blocked. Consequences: (1) the
  `fork` probe could not start its own sleeper, (2) a blocked first-use exits 1, which the old probe protocol read as "no, isolated", a possible
  false pass. Fix: the sandbox probes are a `cmd` script of signed tools; `spawn-probe` now answers "no" with exit 10 and every other code is
  inconclusive; each script step checks its own tool first (exit 3). Not established: why the first start is allowed (cache or evaluation),
  and slangc staying allowed across runs (not checked whether it is signed). A job that runs its own unsigned exe twice in a VM will fail.
- Known-bad control: the same `probe.cmd` on the host answers 0 for read, write, exists and connect (and 10 for a missing file), so the
  VM's "no" answers could have been "yes". Fork probe: a signed `ping` started by PowerShell, then `destroy`, then `wsb list` empty within 30 s.

## Smart App Control switched off inside the guest (2026-10-24, 0.0.32 on main 0325da0)

- `Runner.Listener.exe --version` in a VM (runner v2.338.1 mapped read-only): first start `FileLoadException Runner.Listener.dll ... An
  Application Control policy has blocked this file (0x800711C7)`, later starts "blocked by your organization's Device Guard policy"
  (rc 1073751882); the same with `Networking` enabled. 14 files of that runner are `NotSigned` on the host (233 `Valid`).
- In the guest as SYSTEM, `reg add ...\CI\Policy /v VerifiedAndReputablePolicyState /d 0` plus `CiTool --refresh` took the state from 0x2
  to 0x0, after which `Runner.Listener.exe` started (and stopped at a read-only `C:\runner\_diag`, a mapping choice, not a block).
- A fresh guest reads 0x2 (evaluation) or 0x1 at job start. One write was lost once in four fresh VMs (the state came back as 0x1), so
  `job.cmd` repeats the write until it reads 0x0. `unsigned_exes_start_repeatedly_in_three_consecutive_sandboxes_and_host_policy_is_untouched`:
  control (raw `wsb`, no switch-off) start1=0, start2=start3=1073751882; through the launcher 9 consecutive VMs (3 runs x 3), every one of 3
  starts of an unsigned exe exit 0, `[sac-after tries=1]` in 7 and `tries=2` in 2; the host's state value and the SHA-256 of every active
  policy file identical before and after each run. Not measured: a full runner job (needs the live adapter, next PR).

## Stale control: the raw guest no longer blocks unsigned exes (2026-10-29, main 033823a, wsb package 0.8.107.0)

- **Symptom.** `cargo test --test windows_sandbox -- --test-threads=1` fails its raw-`wsb` control (`start1=start2=start3=0`, expected 0 then 1073751882) on
  unmodified main 033823a and on PR #38; the other 4 tests pass. Last recorded green run of it: 2026-10-24 (layer below). Matrix probes do not use this control.
- **Measured today (10:38-10:45 PM local, raw `wsb`, no launcher code, no switch-off):** 7 fresh VMs read `VerifiedAndReputablePolicyState = 0x2` at start;
  an unsigned exe started 24/24 times in one VM over 2 minutes (every 5 s, state stayed `0x2`) and 3/3 in each of 3 more VMs. The guest's active SAC policy is
  `{1283ac0f...} VerifiedAndReputableDesktopEvaluation` (event 3096), not the enforcing `VerifiedAndReputableDesktop` named on 2026-10-24. Guest OS 10.0.26100.9818.
  Guest `CI\Policy` carries `SAC_PreviousState=0xffffffff` and `OOBESafetyTimer` = 2026-10-30T03:10:31Z (76 s after the host's boot).
- **What changed on the host since 2026-10-24** (read, not guessed): the Sandbox layer `1ef1ee21` (created 10-22 09:33) was superseded by layer `adff5482`
  (created 10-28 16:57, last written 10-29 20:09:37); a new snapshot `583c85a8` was created 10-29 20:12:34; KB5132402 installed 10-28; Endpoint Security policy
  `{60fd87f8}` rewritten 10-28 16:09; two reboots 10-29 20:07 and 20:09; KB5127936 (2026-10 preview) installed 10-29 20:12. The package is the same 0.8.107.0.
  Host SAC state is `0` with `SAC_PreviousState=1`, key last written **2026-07-30 16:07**, so the host's own setting did not change and is not the cause.
- **Working hypothesis, not established:** the guest image was rebuilt on 10-28/10-29 and its SAC evaluation restarted, so the guest audits instead of enforcing.
  Nothing here separates the 10-28 layer from the 10-29 update, and no way was found to boot the old layer for a before/after.
- **Layer diff attempted, read-only, not possible cheaply (PM: only if cheap).** The new layer `adff5482` is readable; its 8 active CI policy files are the same names as the host's
  (SHA-256 prefixes recorded by name only; `{60fd87f8}` dated 10-28 16:09). The old layer `1ef1ee21`'s files are not readable ("The file cannot be accessed by the
  system" on every `.cip`) and its 5 `*_BASE` hives are 0 bytes, so no content diff was made. Left open.
- **Positive control failed to bite.** Forcing `VerifiedAndReputablePolicyState=1` plus `CiTool --refresh` inside one fresh guest read back `0x1` but the
  exe still started 3/3, so this probe has not yet been shown able to see a block in today's image. One VM; not conclusive either way.
- **Consequence.** Documents that said the guest blocks unsigned exes are annotated (DESIGN) and withdrawn (CHANGELOG 0.0.39) until re-proven. The 3-consecutive-VM
  pass in "Smart App Control switched off inside the guest" is vacuous today (it would pass without the switch-off). Not measured: whether the runner's unsigned DLLs
  load without the switch-off in this image; whether enforcement returns later (evaluation periods end).

## Matrix regeneration (2026-10-24, main 767b614, capant 0.0.7)

- `cargo run --example matrix` on this host, `account` set up: its probes ran (read, write, write+exists, fork, connect) and
  re-earned 5 `yes`; `naive` rows unchanged (5 `no`, each naming its probe; the rest untested). Rows gained `probed_at`
  only. `cargo test --test account -- --test-threads=1`: 5/5. `--check` green with and without `--no-privileged`.

## `wsb exec` forwards no stdin (2026-10-29, main 630257b, wsb from MicrosoftWindows.WindowsSandbox)

- `wsb exec --help` lists --id, -c, -d, -r, --raw: no stdin option. Measured: `printf SECRETPROBE123 | wsb exec --id <id> -r System -c
  'cmd.exe /c findstr "^" > C:\antspawn\out\stdin.txt'` in a fresh VM (Networking Disable, `out` mapped rw) ran (`Process exited with
  code: 1`, findstr's code for no input) and left `stdin.txt` at 0 bytes. The piped bytes never reached the guest process.
- Consequence: board 260's anonymous-pipe hand-off cannot cross `wsb exec`; the shim inside the guest needs another channel that is not a
  file, argument or variable (proposal to the PM, not built). One VM, one run: a single measurement, no control that stdin works elsewhere
  (host `findstr` reads piped stdin by definition).

## Windows Sandbox: latency and concurrency (2026-10-29, main 55221cc, 0.0.36)

- `cargo run --example measure -- windows-sandbox 2` on this host, debug build, probe plus VC++ runtime DLLs in a mapped folder (the example
  could not run this launcher before: it mapped a file at a relative guest path; fixed). Sequential, 2 rounds, no-op job: median
  provision 2 to 4 ms, **run 5.5 to 6.9 s** (VM start to `exit.code`), collect 4 to 5 ms, **destroy 3.0 s**. Two runs, not a distribution.
- **Concurrency: not available.** Two jobs started at once: one ran, the other failed at `wsb start` with `0x800401F6
  CO_E_APPSINGLEUSE` ("Application cannot be run more than once"); wall 9.8 s (about serial). So Windows Sandbox runs one VM at a time on
  this build, and the launcher must never claim `concurrent`. Control: the same example runs 2 sequential rounds fine. `wsb list` empty after.

## Toolchain loading cost per job (2026-10-30, main f08a257 + examples/toolchain.rs, 0.0.42)

- `cargo run --example toolchain 3` on this host, debug build, Windows Sandbox, sequential, variants round-robined, median of 3. Toolchain =
  `slangc.exe` + `slang*`/`glslang*` DLLs + VC++ runtime = **54.2 MiB** (VulkanSDK 1.4.350.0). Job compiles a trivial compute shader to SPIR-V.
- Run phase (VM start to `exit.code`): `none` (hostname.exe, the VM alone) **4354 ms**; `mapped` (slangc straight from the read-only mapped folder)
  **5780 ms**; `copied` (xcopy the folder to the guest disk, then run from there) **5483 ms**. Total with provision, collect and destroy: 6842 / 8297 / 7287 ms.
- **SUPERSEDED by the 2026-10-31 entry below** (it reported medians of 3 with no spread; with the spread shown, the 1.1 to 1.4 s difference is inside the
  host's noise). Originally: the toolchain costs about 1.1 to 1.4 s per job over the bare VM, and copying it in first is not slower than running from the
  mapping. There is no "golden image" to compare: Windows Sandbox boots a fresh image every
  job, so the only choices are a mapped cache or a copy. Not measured: a larger toolchain (the 54 MiB set is small), a cold host file cache, `account`.
- Control: the `none` variant uses the same launcher, folders mapped and VM lifecycle; a launcher or mount problem would fail it, and it ran.

## Toolchain loading cost per job, with spread and a larger set (2026-10-31, main d446332 + examples/toolchain.rs `PAD_MIB`, 0.0.66)

`cargo run --release --example toolchain 5` on this host, Windows Sandbox, sequential, variants round-robined, **median (min to max) in ms, 5 rounds**.
`PAD_MIB=512` adds a 512 MiB synthetic filler file the job never reads to the toolchain folder (total 566.2 MiB), so a mapped folder pays nothing for it and a
copy pays for every byte; a real toolchain's unused share will differ. The host was **loaded**: CPU 60% before the second run and 90% after, 1.2 GB free memory, several `claude` processes and `bun` running;
the load before the first run was not recorded.

| Toolchain | Variant | Run phase | Total (provision to destroy) |
|---|---|---|---|
| 54.2 MiB | none | 12598 (9164 to 15143) | 15330 (13453 to 18570) |
| 54.2 MiB | mapped | 14820 (7524 to 18493) | 18939 (10152 to 23324) |
| 54.2 MiB | copied | 14538 (9391 to 16127) | 18112 (12806 to 20700) |
| 566.2 MiB | none | 9461 (8426 to 23371) | 12557 (11295 to 27014) |
| 566.2 MiB | mapped | 8435 (8341 to 12680) | 11251 (10879 to 14917) |
| 566.2 MiB | copied | 9875 (8435 to 25836) | 12693 (11490 to 29822) |

- **The variants are not distinguishable on this host.** The bare VM alone ranges 9.2 to 15.1 s (54 MiB set) and 8.4 to 23.4 s (566 MiB set), against 4.4 s in the
  quiet 2026-10-30 run, and `mapped` has a lower minimum than `none` in the first set, which no real cost can do. The earlier "1.1 to 1.4 s per job" is within that noise and is
  not a result. Whatever the toolchain costs, at 54 MiB it is smaller than the host's own variation, and even 512 MiB of unread filler copied into the guest did not
  separate `copied` from `mapped` at 5 rounds (medians 9875 vs 8435, minimums 8435 vs 8341).
- **Golden image: not measurable here, and not available in Windows Sandbox.** The sandbox boots a pristine image every launch (nothing installed survives), so the
  alternatives are the mapped folder and the copy. For the `account` launcher an installed toolchain would need a directory the account may read, which is an
  elevated setup step and CireSnave's; nothing was changed. **Unmeasured:** `account` at all; a cold host file cache; a real large toolchain; any measurement on a quiet host
  (needs the other lanes idle, and `copied` and `mapped` may separate there).
- Recommendation from this evidence only: nothing here separates `mapped` from `copied` (the 54 MiB medians go one way, the 566 MiB medians the other), so keep `mapped` because it needs no copy step, and re-measure on a quiet host before deciding anything finer.

## Pending (needs the elevated setup, CireSnave)

- `schtasks /Run` by a non-admin through the task security descriptor vs ACL'd named pipe.

## 2026-10-31: pipe controls on the real runner account (ref: main 238b9b7, shim built from 0e10cbe hash 3D83E4CB; standard user cires)

After CireSnave's `-Apply` of `runner-account-setup.ps1` (account `ghr-spawn1`, task `AntSpawnRunner-spawn1`, pipe `antspawn-spawn1`):
cires listing `C:\gh-runner-spawn1` was **denied** (the launcher has no access to the account's root). The live task descriptor read through
`Get-TaskSdProblems`: 0 problems. `schtasks /Run` as cires: `\.\pipe\antspawn-spawn1` appeared within the 20 s poll (probe method not recorded; see the later entry); a first connection reported as delivering a dummy
base64 config (44 bytes, not a real JIT config; client direction not recorded); a second connection was refused; afterwards no shim process remained, the pipe was gone and the task was Ready with
LastTaskResult 0. **Not measured:** the shim's owner (`GetOwner` came back empty for it, once, as cires; why is not known), what the shim did with the
dummy config (no log), and whether the runner started (no new `Runner.*` process was seen in one sample after the shim had gone; the box's other runners were excluded by pid).
GitHub contact was not observed, but the only check was that no shim process remained to hold a connection. One run, one sample.

## 2026-10-31: spawn1/spawn2 pipe probes, and LastTaskResult 2 (ref: main ca72587; standard user cires; one box)

The spawn1 entry above does not record how the pipe was probed or which client direction was used; treat its 0 as the result of an unknown probe.
spawn2 (`ghr-spawn2`, pipe `antspawn-spawn2`): cires denied on `C:\gh-runner-spawn2` and `\canary`; task descriptor 0 problems (control with the SIDs swapped: 2).
Two probes, same dummy 16-byte base64 text, each run after a `schtasks /Run`, task Ready beforehand:
- **A** = `Test-Path \.\pipe\<name>` to wait for the pipe, then a two-way client that reads: connect timed out; LastTaskResult **2**. Seen 2 of 2 on spawn1 and 3 of 3 on spawn2.
- **B** = list `\.\pipe\` with `Directory.GetFiles` (does not open the pipe), then a write-only client sends the text: wrote 16 bytes; LastTaskResult **0**. Seen 1 of 1 on each.
Exit 2 in the shim is `refuse()` (empty, oversized or not-base64 config, `src/bin/spawn-jit-shim.rs`). Consistent with, but not proven by, `Test-Path` itself opening the one allowed connection and
closing it empty; the shim's stderr was not captured and the pipe's access mask was not read, so the cause is **unmeasured**. Either way the shim took exactly one connection and left nothing behind (no shim, no pipe, task Ready).
Not measured: the shim's reaction to a real config, whether the runner started, any GitHub contact.

## 2026-10-31: failed account dispatch, how it ends (ref: branch off main d446332; standard user cires; `ghr-spawn1`; one sample per case)

`cargo run --example dispatch_failure -- AntSpawnRunner-spawn1 antspawn-spawn1`, through the real `SandboxDispatch` + `AccountBackend` + `SchtasksTask` + `PipeTransport`, dummy config never delivered:

| Case | Outcome | `nothing_ran` | Took | Left behind (immediately and +5 s) |
|---|---|---|---|---|
| task name does not exist | `Err("`schtasks /Run /TN AntSpawnRunner-no-such-task` failed (exit code: 1): ERROR: The system cannot find the file specified...")` | true | 0.2 s | task absent; no pipe; 0 shim processes |
| real task started, transport told a pipe the shim does not create (3 s window) | `Err("could not open pipe antspawn-no-such-pipe: entity not found")` | true | 4.1 s | task Ready; pipe `antspawn-spawn1` not listed; 0 shim processes |

So both leave nothing running, which is what the retry rule needs. **Not measured:** that the shim was actually running during the second case (only that none remained, so `end()` stopped it or it had exited); a pipe that is busy or refuses the user; a failure AFTER delivery (the runner starting and dying), which the code treats as final and which no run here produced; what `wait` reports when the shim refuses a config (the earlier probe B ended with `LastTaskResult` 0, and `wait` only reads the task status, so it would report `Ok`).

## 2026-11-06: W0, does an explicit grant beat the inherited `C:\Projects` deny (ref: main `cdcd1c8`; `spawn.exe` built 2026-10-31 from main of that date; standard user cires; `antspawn-run`; one sample per case)

Throwaway tree `C:\Projects\antspawn-w0-scratch\{tree\src,tree\.git,other}` (inherits the account's `(OI)(CI)(N)` deny from `C:\Projects`; removed afterwards). Probe `cmd /c` run AS the account through `spawn run --launcher account`; each operation names an absolute host path. "Delete" is judged from the host's view after, because the account's own `if exist` is false for a file it cannot see.

| Operation | Baseline (no grant) | Explicit `(OI)(CI)(M)` on `tree` | plus explicit deny on `tree\.git`: icacls `(W,D,DC)` | plus explicit deny on `tree\.git`: exact rights (no Synchronize) |
|---|---|---|---|---|
| `src` create / read / append | denied / denied / denied | **ok / ok / ok** | ok / ok / ok | ok / ok / ok |
| `src` delete | not tested | **ok** (file gone on the host) | ok | ok |
| `.git` create / append / delete | denied | (not run separately) | denied / denied / denied | denied / denied / denied (file still present on the host) |
| `.git` read | denied | (not run separately) | **denied** | **ok** |
| sibling `other` read / write | denied / denied | denied / denied | denied / denied | denied / denied |

- **An explicit grant on the subtree beats the inherited deny** (ordering confirmed for this tree, one sample). The deny still bites a sibling, so a bind grant reaches only the granted tree.
- **An explicit deny on a subpath beats the grant**, so protected paths (`.git`, `.github`, `.claude`, `CLAUDE.md`, hooks) can be kept read-only inside a bound tree.
- **Use exact rights, not icacls `W`:** `W` includes SYNCHRONIZE, so `(W,D,DC)` also made `.git` unreadable (a `git status` inside the session would fail). The working deny was `WriteData, AppendData, WriteExtendedAttributes, WriteAttributes, Delete, DeleteSubdirectoriesAndFiles` set through `Set-Acl`; `icacls /deny` merges into an existing deny ACE, so re-running with narrower rights silently kept the wide one (one invalid run discarded for that reason).
- **Not measured:** rename or create-directory inside the denied path, `.git` replaced by a file or junction, files created by the account (their owner and inherited ACL as seen by the launcher user), grant cost on a large tree, and a grant surviving a crashed launcher (the journal in `docs/SESSION-PLAN.md` W4).

## 2026-11-06: session host over a named pipe (S3), as the current user

Ref: branch `session-s3` (stacked on `session-s2`), `tests/session_host.rs`, run on this box as the interactive user in a temporary layout (no restricted account). One sample each.

| Check | Result |
|---|---|
| Pipe DACL naming my SID | connects; `exec` echo/type shows state persisting across execs; `close` answered `closed`, host exits, `session.end` = `closed` |
| Pipe DACL naming LocalService (S-1-5-19) | my open of the pipe is `PermissionDenied` (control for the line above: same code path, other SID) |
| Second client while one is connected | `ERROR_PIPE_BUSY` (231) |
| Client drops without `close` | host exits within the bound, `session.end` = `disconnected` |
| Detached survivor (`start /b hb.cmd`, appends a line a second) | grows while the session is up (control), stops growing after the host's job ends |

- **Not measured:** the host AS the restricted account (needs a `spawn-runner` redeploy; `tests/account_session.rs` prints UNVERIFIED until then), a remote client (`PIPE_REJECT_REMOTE_CLIENTS` is set, never exercised), a killed owner during a long exec (the host reads the disconnect only between frames), exec latency, the 60 s accept window.
- The runner-only test took 60 s here: the deployed `spawn-runner.exe` predates `session`, the task ran `serve`, which ignored the spool entry, so `open_session` waited out its grace and the test reported UNVERIFIED.

## 2026-11-07: Hyper-V state on this box, read-only (main `3df0a14`; as `cires`, non-elevated token holding `Hyper-V Administrators`; one sample; nothing created or changed)

- Windows 11 Pro build 26300, 63.2 GB RAM, 32 logical CPUs. Services `vmms`, `vmcompute`, `hns` Running. `Get-VM` works non-elevated and lists **no VMs**.
- `Get-VMSwitch`: `Default Switch` and `WSL (Hyper-V firewall)`, both `Internal`. `Get-NetIPInterface` (IPv4): `Forwarding` Disabled on both vEthernet interfaces. `Get-NetNat`: empty.
- `Get-NetFirewallHyperVVMCreator`: one creator, WSL (`{40E0AC32-46A5-438A-A0B2-2B479E8F2E90}`); `Get-NetFirewallHyperVVMSetting`: default inbound Block, outbound Allow. So the per-VM Hyper-V firewall is shown here for WSL only.
- OpenSSH client present (`C:\Program Files\OpenSSH\ssh.exe`). Hyper-V Enhanced Session Mode enabled.
- **Not measured:** creating or starting a VM or switch (by anyone), a non-interactive account doing so, a pipe between two accounts, the forwarding default of a new switch, guest reachability from a restricted account, the per-VM firewall for a non-WSL VM. Used by `docs/SANDBOX-BROKER.md`.

## 2026-11-06: can `wsb.exe` start Windows Sandbox as a restricted account? (PM board 321 task; ref: main `9658e68`; `spawn.exe` built 2026-10-31; one sample per case)

Method: `spawn run --launcher account` runs `cmd /c probe.cmd` AS `antspawn-run` (non-interactive: started by the `AntSpawnRunner` scheduled task; `query session` answers "No session exists", `%SESSIONNAME%` empty).

| As | Command | Result |
|---|---|---|
| `antspawn-run` | `where wsb` | `C:\Users\antspawn-run\AppData\Local\Microsoft\WindowsApps\wsb.exe` (the package registration from 2026-11-02/03 is in effect) |
| `antspawn-run` | `wsb list` | `Status(StatusCode="Cancelled" ... System.OperationCanceledException: The operation was canceled.)`, exit -2146233088 |
| `antspawn-run` | `wsb start -c "<Configuration><vGPU>Disable</vGPU><Networking>Disable</Networking></Configuration>"` | the same `Cancelled`, exit -2146233088; no VM was created (a `WindowsSandbox*` process listing afterwards shows only the interactive session's `WindowsSandboxServer.exe`) |
| `cires` (interactive; control) | `wsb list` | succeeds (prints an empty list) |

- **So the answer to "can it start at all as the account" is: not today.** Registering the package makes `wsb.exe` resolve, but every call that reaches the Sandbox service is cancelled. Not tested: `WindowsSandbox.exe <file>.wsb` as the account (the 2026-10-29 entry already records that stub starting without package identity and its client crashing as the interactive user).
- **Candidate cause, untested: membership of `BUILTIN\Hyper-V Administrators`.** `net localgroup "Hyper-V Administrators"` lists exactly `cires` and `gh-runner`; `antspawn-run` is not in it (the other runner accounts were not read here). That is correlation on one machine, not a cause. The other candidate is the absence of an interactive session. These two are not told apart by anything measured so far.
- **Cheapest discriminating experiment (needs the PM's elevated step, not run):** `gh-runner` is already in the group and has no session either. Register the Sandbox package for `gh-runner` (the same step done for `antspawn-run`) and run the probe as it: if `wsb list` works there, group membership is the cause and no interactive session is needed; if it is also cancelled, the session (or something else) is. Adding `antspawn-run` to the group would also test it, but see the cost.
- **Cost of the group fix:** Hyper-V Administrators means complete control of Hyper-V on this machine. Granting it to the account that runs untrusted jobs widens that account's reach beyond "restricted"; it would need CireSnave's ruling and the `account` isolation rows re-probed.
- **Not measured:** why the service cancels (its log or ETW was not read), a start as `ghr-spawn1`/`ghr-spawn2` (the HANDOFF says all three behave alike), and anything about the group fix itself.

## 2026-11-07: row 9 re-run, the stale SAC control bites again (ref: session-s4 `5368c04`; run as cires, interactive; host Windows 10.0.26300 with KB5127936 installed 2026-10-30; one run)

`cargo test --test windows_sandbox` with `RUST_TEST_THREADS=1` (about 303 s): **5 passed, 0 failed**, including `unsigned_exes_start_repeatedly_in_three_consecutive_sandboxes_and_host_policy_is_untouched`, whose raw-`wsb` control asserts the exe starts once and is then blocked (`start1=0`, `start2=1073751882`). On 2026-10-29 the same test failed because the guest only audited. So the guest enforces again, after the host update of 10-30 (and whatever else changed). Not measured: the package version and guest build for this run, the guest's policy state (`VerifiedAndReputablePolicyState`) and event 3096 vs the enforcing policy, which update changed it, or whether it stays that way. One sample; the 2026-10-29 section above stands as history, and the claim "the guest blocks unsigned exes" stays withdrawn until a few more runs agree (row 9 stays open for repeats).

## 2026-11-07: SB0, a Windows Sandbox started from the broker's interactive session on a pipe client's request (ref: `scripts/sb0-broker.ps1` on branch broker-windows-guest; wsb 0.8.107.0; host Windows 11 build 26300; one box, cires's interactive session, no elevation anywhere)

Setup: `sb0-broker.ps1` runs as `cires` (PowerShell 7, hidden window) and serves one pipe `antspawn-sb0` whose protected DACL names `cires` (full) and `antspawn-run` (`0x12019f`). The client is a PowerShell script run AS `antspawn-run` through `spawn run --launcher account` (`spawn.exe` built from main `9658e68`'s tree, no runner redeploy needed). On the line `start` the broker runs `wsb start --raw` with no configuration (no mapped folders, no network settings), then polls `wsb exec --id <id> -c "cmd.exe /c echo ready" -r System` until it succeeds, replies with the timings, and runs `wsb stop` when the client disconnects.

| Fact | Result |
|---|---|
| **A pipe between two different accounts** (unmeasured item 1 for the Sandbox track) | Works. The server saw the client identity `TUF-LAPTOP\antspawn-run` after `RunAsClient`. |
| **Control: a DACL that does not name the client** | The same client, with the DACL naming `gh-runner` instead, got `Access to the path is denied` (1 sample). |
| **A Sandbox starts from the broker's session on a restricted account's request** | **Yes**, 4 of 4 runs, while a direct `wsb start` as `antspawn-run` is Cancelled (#73). The Sandbox belongs to the broker's session, not the client's. |
| **`wsb start` returns after (broker side)** | 16.9 s, 11.3 s, 11.3 s, 10.9 s |
| **Ready (`exec` works inside) after the request** | 20.1 s (the first request; why it was slower is not established, a cold start is one possibility), 12.1 s, 13.2 s, 12.6 s. Ready came 1 to 3 s after `wsb start` returned. This is the whole boot as measured here, not Sandbox's best case; the host was otherwise lightly loaded and not controlled. |
| **Lifetime follows the client** | In all 4 runs `wsb list` was empty and the broker logged `wsb stop` within about 4 s of the client exiting; after the last run `wsb list` was empty. |
| **One at a time** | **Not measured here.** The broker serves one pipe instance, so a second client waits on the pipe; whether a second `wsb start` during a first is refused was measured earlier (`CO_E_APPSINGLEUSE`). |

NOT measured: a job's files getting in and results out (the Sandbox here has nothing mapped; the existing launcher maps folders), running anything as the client inside the Sandbox, network, the broker surviving the user logging out or locking the screen, more than one request at a time, a bad request (this prototype has no validation, by design), CPU/RAM cost, and what happens if the broker's session is not interactive. The broker is a harness: it holds `cires`'s rights, so its (unbuilt) validation would be the whole boundary.

Also from the V0 script work: PowerShell 7 has no `NamedPipeServerStream` constructor taking a `PipeSecurity`; use `NamedPipeServerStreamAcl.Create` (the first attempt died silently and the client saw a plain connect timeout), and `RunAsClient` takes a `PipeStreamImpersonationWorker`, not an `Action`.

## 2026-11-08: `account_session` on the new `spawn-runner.exe` (ref: main `ad6cc3a`; run as `cires`, interactive; one run)

Deployed first (CireSnave's elevated paste, board 399; read back by the PM and by me): `C:\Program Files\antspawn\spawn-runner.exe` sha256 `3A5102B3...4E3`, 1,346,048 bytes = the CI artifact of main `3333a683`. Before: `14610444...F46` (748,032 bytes).

`cargo test --test account_session` (`RUST_TEST_THREADS=1`): **1 passed, 0 failed** in 3.83 s (30 s wall with the build). The test did not print `UNVERIFIED`, so both guards passed: the `AntSpawnRunner` task is registered and `open_session` succeeded.

What the one test asserts, all held: a session opened through Task Scheduler runs `whoami` as a user other than the launcher (`antspawn-run`, not `cires`); a file written by one `exec` is read by the next (state persists between execs); `close()` returns Ok; a second session starts without the file (nothing survives close).

What the old path did (from the code and the earlier HANDOFF, not re-timed here because the old exe is gone): the old `spawn-runner.exe` has no `session` verb, so the pipe never appeared, `open_session` waited out its wait and returned an error, and the test printed `UNVERIFIED: the deployed spawn-runner cannot host a session yet`. The run order was not repeated on the old exe today.

Not measured: the real second user as launcher (the owner check is test-verified only), latency of `open_session` and of an `exec` on the account (the whole test was 3.83 s, two sessions and five execs), many sessions at once, what the account can reach from inside a session, logout or lock behaviour. One run on one day.

## 2026-11-12: both workspace modes and `account_session` on the real account, with the `--root` runner (ref: main `4397631`, test file `tests/account_workspace.rs` of this branch; run as `cires`, interactive; one run each, `RUST_TEST_THREADS=1`)

Deployed first (CireSnave, board 416; read back by the PM and by me): `C:\Program Files\antspawn\spawn-runner.exe` sha256 `5C04BC47...EA1` = the CI build of main `4a11c30` (carries `--root`). Before: `3A5102B3...4E3`.

- `cargo test --test account_session`: **2 passed, 0 failed**, no `UNVERIFIED` line.
- `cargo test --test account_workspace -- --nocapture`: **2 passed, 0 failed**. Throwaway trees under `%TEMP%`, a real `git init` in the bind tree.
  - **copy-back, as `antspawn-run`:** the project went in; the account edited `a.txt` and added `n.txt`; before `apply` the real tree was unchanged (control); `stage_changes` listed exactly `a.txt` modified and `n.txt` added; a wrong `set_hash` wrote nothing; `apply_staged` with the right hash landed both; the next `stage_changes` was empty (the base moved).
  - **bind, as `antspawn-run`:** the grant (denies first, then Modify) opened a session in the real folder; the account's edit reached the real file in place; a sibling folder that was NOT granted could not be read (control); `close` left no grant journal entry.
  - **`git status` inside a bind session: FAILS.** Exit 128, `fatal: failed to stat '...\AppData\Local\Temp': Permission denied`, with a real repository (not an empty `.git`), and the same with `GIT_CEILING_DIRECTORIES` set to the project's parent. Printed, not asserted. Cause not measured (git stats the project's parent, which the account cannot read here). Whether it fails the same under `C:\Projects\<name>` is not measured either. So a model that runs `git status` in a bind session will see this error today.

Not measured: the copy-mode `changes`/`apply` as JSON lines through `spawn session` (only through the library on the real account); bind with the leased pool accounts; grant cost on a large tree; a crash leaving the grant; rename or mkdir inside a denied path; many sessions at once. One run on one day. No matrix row is changed by this: the rows for the two workspace modes still need a capability id and a probe with a known-bad control.

## 2026-11-13: matrix rows `workspace.copy-back` and `workspace.bind` for `account` (ref: main `3c9461b` plus this branch; run as `cires`, interactive; one `cargo run --example matrix`)

Probes `Probes::violates_workspace_copy_back` and `violates_workspace_bind`, through the real restricted account (`antspawn-run`, runner 5C04BC47). Result: **both `yes`** for `account`; `naive` is `no` for both (the known-bad control, also asserted in `tests/workspace_probes.rs`); `windows-sandbox` has no probe (`no`). The same run re-probed every other row and none changed value (only `probed_at`).

Not measured: bind with leased pool accounts; `git status` inside a bind session (fixed 2026-11-17, ROADMAP row 29). The JSON-line `changes`/`apply` through `spawn session` on the real account was measured on 2026-11-16 (next section), so it is no longer in this list.

## 2026-11-16: copy-mode `changes`/`apply` as JSON lines through `spawn session`, on the real account (ref: main `3c9461b`, debug build of `spawn`; run as `cires`, interactive; one run)

`spawn session --workspace copy --root <throwaway tree under %TEMP%>` with the default launcher `account`, driven line by line. It answered `opened` with `"workspace":"copy-back"`. All held:

- `exec` (`cmd /c`) edited `a.txt` and added `n.txt` in the session's copy; before `apply` the real `a.txt` still read `one` and `n.txt` did not exist (control).
- `changes` listed `n.txt` under `added` and `a.txt` under `modified`, `deleted`/`refused`/`later_step` empty, and a `set_hash`.
- `apply` with `set_hash` `deadbeef` returned `error`: "is not the staged set ... nothing was written" (known-bad control; real tree unchanged).
- `apply` with the right hash returned `applied` `["n.txt","a.txt"]`, no conflicts or refusals; the real tree then held the new content.
- A second `changes` was empty (the base moved), with the empty-set hash `e3b0c442...b855`.

A `close` line I sent with an `id` was refused (`unknown field id, there are no fields`): `close` takes no `id`. The session ended with the process.

Not measured: `deletes`/`protected` approvals through the CLI, a conflict (the real file changed after staging), a large tree, the pool accounts, bind through the CLI. One run on one day.

## 2026-11-17: `git status` in a bind session, ROADMAP row 29 (ref: main `0fe7ad2` plus this branch; real account `antspawn-run`, run as `cires`, interactive; `RUST_TEST_THREADS=1`)

Before: reproduced twice, exit 128 `failed to stat '...\AppData\Local\Temp'`, also for `git rev-parse` and `git config --list --show-origin` (but `git config --list` run from the account's own TEMP worked, and `git --version` worked), with `safe.directory=*`, and with TEMP/TMP pointed into the project. A parent with read-attributes for the account moved nothing (the error still named Temp, the parent's parent): git walks the ancestors because it cannot find `.git`.
- **Cause 1:** `dir /a .git` as the account listed nothing. `Get-Acl` on `.git` showed `Deny DeleteSubdirectoriesAndFiles, Write, Delete, Synchronize`: `icacls /deny ...(WD,AD,WEA,WA,D,DC)` stored SYNCHRONIZE. `icacls` prints `W` either way, so the old unit test (which looked for the word SYNCHRONIZE in icacls output) could not see it. Now `deny_writes` uses `Set-Acl`; the read-back shows `Deny DeleteSubdirectoriesAndFiles, Write, Delete` and the unit test reads rights through `Get-Acl`.
- **Cause 2:** with `.git` readable, git said `detected dubious ownership` (owner `cires`, user `antspawn-run`). `GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0=<root>` in the exec env fixed it. The bind session now adds it to every exec.
- **After:** `cargo test --test account_workspace`: 3 passed; the bind test asserts `git status --porcelain` exits 0 and lists `a.txt`. One run on one day.

Not measured: a bind under `C:\Projects\<name>` (the account has an explicit deny there, so this was done under `%TEMP%` and `C:\Users\Public`); git commands that write (`add`, `commit`: the deny blocks writes under `.git` by design); the cost of one `Set-Acl` per protected path on a tree with many.

## 2026-11-19: bind under `C:\Projects`, ROADMAP row 29 follow-up (ref: main `5f2a8d1` plus this branch; real account `antspawn-run`, run as `cires`, interactive; `RUST_TEST_THREADS=1`)

- **Test:** `cargo test --test account_workspace bind_under -- --nocapture` on a throwaway tree `C:\Projects\antspawn-bindprobe-<pid>` (a root `.git` plus 20 packages each with `.github` and `CLAUDE.md`: 41 protected paths), made and removed by the test. No real project was bound.
- **Cost:** open 32.2 s (first run) and 27.7 s (second): about 0.67-0.79 s per protected path, one powershell each. Close 3.8 s (one `icacls /remove /T` pair per path).
- **Grant beats the inherited deny:** yes. The account's edit of `a.txt` reached the real folder; the control (a write to a protected `pkg0\CLAUDE.md`) failed and the file was unchanged.
- **Defect found:** the first run's `close` failed on every path with `still names antspawn-run after removal`. `icacls` showed only `antspawn-run:(I)(OI)(CI)(N)` left, the deny inherited from `C:\Projects`; the explicit entries were gone. The read-back counted inherited entries. Fixed (`names_explicitly`); second run: close clean, journal empty. The failed run left the tree and journal, which were removed by hand.
- Not measured: a bind on a real project under `C:\Projects`; hundreds of protected paths; two runs on one day.
- **After batching the denies** (`Acl::deny_writes_many`: one powershell per 50 paths, not one per path; same ref plus the next commit): same test, same 41 paths, open **1.15 s** (was 27.7 s), close 3.4 s. `cargo test --test account_workspace`: 3 passed, and the protected-file write control still failed as required. One run on one day. Not measured: more than 50 protected paths (the chunk boundary) on the real account.

## 2026-11-21: egress proxy on loopback, ROADMAP row 38 (ref: `work-3`, `spawn-egress` debug build; run as `cires`, host network, no VM, no switch)

- **Run:** `spawn-egress --listen 127.0.0.1:38443 --group t --log <file>` (default list only), three requests from a script on the same host.
- **Results:** `CONNECT example.com:443` got `403` and the deny line `reason=not-listed`; `GET http://api.github.com/` got `403`, `reason=bad-method`; `CONNECT api.github.com:443` got `200 Connection Established` (the real api.github.com was reached) and a `close` line with `up=0 down=0` (the script sent nothing through the tunnel). `--listen 0.0.0.0:38443` was refused, exit 2.
- **Not measured:** a guest reaching the proxy over a pool switch (rows 39 and 40), the host-port scan, a tool such as `git` or `cargo` through it, byte counts on a real transfer, the log rotation under load, any run of the Actions runner. One run on one day.

## 2026-11-22: egress proxy SNI check on loopback, ROADMAP row 38 (ref: `work-4`, `spawn-egress --check-sni`; run as `cires`, host network, no VM)

- **Run:** `spawn-egress --listen 127.0.0.1:38444 --group t --check-sni`, a Python TLS client through `CONNECT api.github.com:443`.
- **Results:** SNI `api.github.com` (matches): the TLS handshake completed and the real api.github.com answered `HTTP/1.1 200 OK`; the close line showed up=160 down=6903 bytes. SNI `github.com` through the same tunnel (a mismatch): the proxy closed the tunnel before a byte went upstream, the client saw `SSLEOFError`, and the deny line read `reason=sni-mismatch`.
- **Not measured:** a client using Encrypted Client Hello (it sends no usable SNI, so it would be refused: why the check is a flag, off by default), a ClientHello split over several TCP segments beyond what `read_exact` reads, git/cargo/the runner through it. One run on one day.

## 2026-11-24: egress listener probe in `spawn adapter --check`, ROADMAP rows 38 and 43 (ref: `work-5`, debug build; run as `cires`, host loopback, no VM)

- **Run:** a one-group adapter config with `egress_listen = "127.0.0.1:18443"`; `spawn adapter --check` first with nothing listening, then with `spawn-egress --config <it> --log-dir <dir>` running.
- **Results:** nothing listening: `--check` reported the listener `is down (... actively refused it ...)` as a problem. Listener running: `--check` printed `egress listener 127.0.0.1:18443 answers 403 to a name on no list` and the deny log held one line `reason=not-listed host=probe.not-on-any-list.invalid`. Unit controls: a listener answering `200` to everything is `Wrong`, a dead address is `Down`.
- **Not measured:** a probe from a guest or over a pool switch (rows 39 and 40); several groups on several addresses at once (one group run); `--check-sni` together with `--config`. One run on one day.

## 2026-11-24 (later): two slot listeners of one group, ROADMAP rows 38 and 43 (ref: `work-5`, debug build; run as `cires`, host loopback `127.0.0.1` and `127.0.0.2`, no VM)

- **Run:** `egress_listen = ["127.0.0.1:18443", "127.0.0.2:18443"]` on one group; `spawn-egress --config` then `spawn adapter --check`, then the proxy stopped and `--check` again.
- **Results:** `--check` printed `slot 1` and `slot 2`, each `answers 403 to a name on no list`; the group's one deny log held two `reason=not-listed` lines (one per probe). After the proxy stopped, `--check` reported 2 listeners `is down`.
- **Not measured:** a guest, a pool switch, the host-port scan, more than two slots, different allow lists on one machine at once. One run on one day.

## 2026-11-26: egress listeners on the real pool addresses, ROADMAP rows 39, 43 and 44 host side (ref: `work-7` on d58538e, debug build; run as `cires`, host only, no VM; pool read back by the PM after board 503)

- **Run:** `egress_listen = ["10.77.1.1:3128", "10.77.2.1:3128", "10.77.3.1:3128", "10.77.4.1:3128"]` on the `antspawn-vm` group (`docs/proof/vm/adapter.toml` otherwise); `spawn-egress --config` bound all four (non-elevated bind to the pool switch addresses worked), then `spawn adapter --check`, then `curl -x http://10.77.N.1:3128 -I` for `https://api.github.com/` and `https://example.com/` on slots 1 and 2.
- **Results:** `--check` printed `slot 1` to `slot 4`, each `egress listener 10.77.N.1:3128 answers 403 to a name on no list`. Slots 1 and 2: `api.github.com` got `200 Connection Established`, `example.com` got `403 Forbidden`.
- **Not measured:** anything from a guest (other ports, UDP 53, another slot's address, the forwarding-on control: row 44 needs a VM on a pool switch, row 40); the 3128-only firewall rules were read back by the PM, not exercised by traffic; the deny log directory was not inspected. One run on one day.

## 2026-12-05: raw-guest SAC control does not block again (ref: `work-13` on 65be5d2)

- **Run:** full `cargo test`, then `cargo test --test windows_sandbox unsigned_exes_start -- --nocapture`, on the laptop.
- **Results:** full file 4 passed, 1 failed; the rerun failed the same test's raw-`wsb` control: `start1=0 start2=0 start3=0` (expected the second start blocked). The branch does not change the sandbox code. Same symptom as 2026-10-29. The launcher passes of that test did not run, and the claim "the guest blocks unsigned exes" stays withdrawn (row 9).
- **Not measured:** the guest's policy state, CodeIntegrity events, guest build, or why it differs from the last passing run.

## 2026-12-06: row 26 step 2, the SAC test asserts the guest state, not a block (ref: `work-14` on 36c4586; run as `cires`, interactive; host Windows 10.0.26300, wsb package 0.8.114.0, latest hotfixes KB5137006 and KB5132057 of 2026-11-21)

- **Red first:** the old test on unmodified 36c4586 failed its raw-`wsb` control, `start1=0 start2=0 start3=0` (one run).
- **Rewritten test, one run, green (142 s):** the control VM (no switch-off) read `VerifiedAndReputablePolicyState = 0x2` and started the unsigned exe 3/3; each of 3 launcher VMs went `0x2` to `0x0` (`tries=1`) and started it 3/3; the host snapshot was identical before and after.
- **Mutation, one run:** writing 0 inside the control VM before the read fails the test at the control assertion (`0x0`).
- **Not measured, not claimed:** that the switch-off is needed. The "guest blocks unsigned exes" claim stays withdrawn (row 9). Event 3096, the guest build and the other four tests of the file were not run.

## 2026-12-14: host GPU in Windows Sandbox, ROADMAP row 18 (host Windows 10.0.26300, wsb 0.8.114.0, RTX 4070 Laptop; run as `cires`)

- **Before #143 (ref: 0.0.152 and the fix branch):** a guest with `<vGPU>Enable</vGPU>` ran `nvidia-smi` and a 16 MiB CUDA round trip as SYSTEM; `<vGPU>Disable</vGPU>` showed no video controller and no driver store; `<VGpu>Disable</VGpu>`, the spelling antspawn wrote, behaved like Enable. The same probe on the host passes (control). The new test was red with the old spelling and green with the fix.
- **After the fix (ref: main `da1599da`, 0.0.153, debug build):** `cargo test --test windows_sandbox -- --test-threads=1`: 6 passed, 0 failed (153 s), including `only_a_job_that_declares_cuda_reaches_the_host_gpu`.
- **Matrix (same ref plus this branch):** `cargo run --example matrix` earned every `yes` row of `account` and `windows-sandbox` again. `gpu.cuda` stays `no`: no matrix probe certifies it.
- **Not measured:** Hyper-V GPU-P (needs elevation); `gpu = "vulkan"`; other hosts.

## 2026-12-14: `gpu.cuda` matrix probe, ROADMAP row 18 (branch `gpu-cuda-probe` on main `7d65f52`, debug build; same host as above; run as `cires`)

- `cargo test --test windows_sandbox -- --test-threads=1`: 6 passed, 0 failed (150 s).
- `cargo run --example matrix`: `gpu.cuda` on `windows-sandbox` earned `yes` (`probe=cuda-round-trip+no-need`: the no-need job ran no CUDA, the
  `gpu = "cuda"` job completed the round trip); every earlier `yes` row of `account` and `windows-sandbox` was earned again.
- `spawn run --launcher windows-sandbox`, `where nvcuda.dll`: with `require = ["gpu.cuda"]` exit 0, path found; with no need exit 1, not found.
  This shows the DLL is present or absent, not a CUDA run.
- **Not measured:** a mutated launcher (vGPU always on) against the new matrix probe itself (the same `cuda_works` control did go red against the
  pre-#143 spelling in `only_a_job_that_declares_cuda_reaches_the_host_gpu`); `nvidia-smi` by name did not resolve in a job; other hosts and GPUs.

## 2026-12-14: row 41 rebake, sealed base and the per-VM password over the VM bus (ref: branch `vm-seal-base` on 7d65f52; run as `cires`, not elevated; Windows Hello by CireSnave, board 655)

- **Bake:** child of `core-vendor-base.vhdx` (2 vCPU, 4 GB), `vm-pilot-install.ps1 -Step Bake -KeepVendor -Seal -Out core-sealed-base.vhdx`. Startup task `antspawn-guest-bootstrap` read back: SYSTEM, boot trigger. Answer files left under Panther and Sysprep: 0; 29 files scanned for the build password, 0 hold it. Sealed base sha256 `98306BF907F6DDCF1BA4285867FF8D25DDC805F7A9F7E68394B311BC9021DAE8`.
- **The first seal attempt was discarded:** it removed only `unattend.xml` and `Autounattend.xml`, and reported 1 answer file left. Setup also writes `C:\Windows\Panther\unattend-original.xml`. `-Seal` now removes every `*unattend*.xml` and fails if the build password is still in any file there.
- **Real VM, `examples/vm_pilot.rs` on switch `antspawn-sw1`:** create, start, provision a fresh per-VM password, ready 28.6 s after start (bootstrap task set it over Hyper-V data exchange), PowerShell Direct answers, fake JIT config delivered, runner started and ended, 0 guest files hold the fake config (planted control found), destroyed. Base verification (hashing) took 65 s.
- **Known-bad control:** on a fresh child of the sealed base with no password provisioned, the old build password was refused 3 of 3 times (`The credential is invalid`); the same password opened a session on the vendor base the same hour.
- **Not measured:** a real GitHub registration, the proxy path from a guest, the job reading the data-exchange item after it is removed, a boot where the host never provisions (the task's 10 minute exit).

## 2026-12-14: what a runner VM on a pool switch can reach, ROADMAP row 44 (first half; ref: main `7d65f52` plus branch `vm-guest-net`; run as `cires`, not elevated)

- **Run:** `cargo run --example vm_net_probe` on `core-sealed-base.vhdx` (one run): a child VM on `antspawn-sw1`, addressed by the new guest network step (`10.77.1.2/30`, 0 default routes, 0 DNS servers), probed from inside by `scripts/vm-net-probe.ps1`. The VM was destroyed afterwards.
- **Controls (same functions, the guest's own address):** an own TCP listener read OPEN and, stopped, closed; an own UDP listener answered; ping answered.
- **Closed:** TCP 443 to `1.1.1.1`, `140.82.112.6`, `8.8.8.8`; UDP 53 to `1.1.1.1`, `8.8.8.8`; a DNS lookup; on the host's slot address `10.77.1.1`, slot 2's `10.77.2.1` and the host's LAN address: TCP 22, 53, 80, 135, 139, 443, 445, 2179, 3128, 3129, 3389, 5357, 5985, 9962, 49664, UDP 53 and ping. The host listens on 135, 139, 2179 and 49664 among these, so those have something to reach.
- **Not measured:** anything through the proxy (none was running, and no rule yet allows the guest to it: `scripts/egress-firewall.ps1`, elevated, not run); the forwarding-on switch control (elevated); another slot's guest; IPv6; the runner process inheriting the proxy.

## 2026-12-15: row 9 re-run, the raw guest blocks the unsigned exe again (ref: branch `vm-seal-base` `f200fe2` on main `7d65f52`; run as `cires`; host Windows 10.0.26300.10253 with KB5143899 (2026-12-12), KB5137299 (12-09) and KB5135565 (12-08), wsb package 0.8.114.0)

- **Run:** `cargo test --test windows_sandbox guest_sac_is_switched_off -- --nocapture`, three times in a row; 3 of 3 passed.
- **Raw-`wsb` control (no switch-off), all three runs:** guest `VerifiedAndReputablePolicyState` = `0x1` (enforce) and the unsigned exe was refused on every start, the first included (`start1=start2=start3=1073751882`).
- **Through the launcher, all three runs:** each of 3 VMs went `0x2` to `0x0` and started the exe 3/3; the host snapshot check passed.
- **Differs from before:** 2026-11-07 let the first start through; 2026-12-05 and 12-06 blocked none. Not established: which update or image change did it.
- **Not measured:** CodeIntegrity events, the guest build, the other five tests of the file. One box, one boot, one afternoon, so the "guest blocks unsigned exes" claim stays withdrawn (row 9): it has flipped twice.

## 2026-12-15: `bind` mode, moving a protected path aside and a junction out of the tree (ref: main `7d65f52`, before and after the fix on this branch; real account `antspawn-run`, run as `cires`, interactive; throwaway trees under the temp folder)

- **Before the fix:** `ren pkg\deep deep-old` and `ren pkg pkg-old` both succeeded, the account then wrote its own `pkg\deep\CLAUDE.md`, and `new_protected_paths` named only the moved original (`pkg-old/deep-old/CLAUDE.md`). The deny on a protected path does not stop its parent folder being renamed.
- **Held before and after:** `move .git git-old` and `mkdir .git\sub` were denied (a protected folder at the bind root).
- **After the fix** (Delete denied on each folder between the root and a protected path, that folder only): both renames were denied, the file kept the owner's text, a hard link to it was refused, and `new_protected_paths` was empty. `cargo test --test account_workspace`: 5 passed (`git status` in a bind session included).
- **Junction:** the account made a junction in the bound tree to an outside folder carrying an explicit deny for it; after `close` that deny was still there (one run before the fix, one after).
- **Not measured:** a `.git` that is itself a junction or a file, the owner and access list of files the account creates, a launcher that crashes mid-bind (unit-tested with a fake only), more than 50 folders to pin.

## 2026-12-14: `bind` close, links and files the account made, ROADMAP row 28 (ref: main `cd4ebd4`, before and after the fix on this branch; real account `antspawn-run`, run as `cires`, interactive; throwaway trees under the temp folder)

- **Before, ownership:** after `close`, the account rewrote the access list of a file it had made and read it (and the launcher user could then not). Control: the same call on a file it did not make was refused. `icacls /grant` as the account was refused too, which shows nothing: it asks for more than an owner holds.
- **Before, links:** `icacls /remove:d /T` on a tree holding a junction removed an explicit deny from a file outside the tree. With a junction pointing back into the tree and 2000 files, `close` took 2361 s.
- **After:** the account's rewrite was refused; `close` over the same 2000 files and junction took 13-21 s; the outside deny stayed (unit test with the Guests group).
- **A list naming only the account** (`icacls /inheritance:r /grant <account>:F`): `close` failed naming the file and kept the journal entry; the launcher user could delete the file, and reclaim then succeeded.
- **`.git` as a file:** the account could not write, delete, rename or replace it. **`.git` as a junction:** the bind was refused before any access list changed.
- **Not measured:** a hard link made by the account to a file outside the tree; a process of the account still running while `close` walks; a tree larger than 2000 files.

## 2026-12-14: a runner VM through the egress proxy, ROADMAP row 44 (second half; ref: branch `vm-seal-base` on main `0c89ef5`'s predecessor `cd4ebd4`; installed `spawn-egress.exe` sha256 `593f426f...`, firewall rules of board 658; run as `cires`, not elevated)

- **Run:** `vm_net_probe` on `core-sealed-base.vhdx`, `spawn-egress --config docs/proof/vm/adapter.toml` listening on `10.77.1.1:3128`. The VM was destroyed afterwards.
- **Proxy:** CONNECT `api.github.com:443` answered `200`; CONNECT `example.com:443` answered `403`, and the proxy's log holds `deny ... host=example.com reason=not-listed peer=10.77.1.2`.
- **Host:** on `10.77.1.1` only TCP 3128 was open of the probed ports; nothing on slot 2's address or the LAN address. Direct TCP 443, UDP 53 and a DNS lookup failed, with the same positive controls as above.
- **Three earlier runs the same evening failed** with "the guest did not answer PowerShell Direct in time" (300 s), two while the host was busy with builds and one after. The cause is **not known**; the run that passed differed only in recording the last PowerShell Direct error.
- **Not measured:** bytes through the tunnel (the CONNECT was closed with 0 bytes each way); the runner process using the proxy; a real GitHub registration; the forwarding-on switch control (elevated); another slot's guest; IPv6.

## 2026-12-14: a hard link to another tree's protected file, ROADMAP row 28 (ref: main `0c89ef5`; real account `antspawn-run`, run as `cires`; throwaway trees under the temp folder)

- **Refused:** from a bound tree, `mklink /H` to the protected `CLAUDE.md` of a second tree holding a grant was "Access is denied", and the deny was still there after the first tree's `close`. Control: a link to a file the account had just made worked.
- **Also seen:** a second bound session cannot open while one runs: the account runner hosts one session at a time.
- **Not measured:** a process of the account still running while `close` walks.

## 2026-12-15: the forwarding-on switch control, ROADMAP row 44: two runs, both inconclusive (ref: main `88c41c4` plus branch `fwd-control`; probe run as `cires` unelevated, the switch change made by CireSnave in an elevated window each time)

- **Windows:** the owner set `Set-NetIPInterface -Forwarding Enabled` on `antspawn-sw1` only, for at most 10 minutes, reverting in a `finally`. Read back after each: all six vEthernet adapters `Disabled`, `Get-NetNat` 0 (16:15Z and 17:58Z).
- **Run 1 (16:05Z):** the guest on `antspawn-sw1` had a default route via `10.77.1.1`; target the host's own `10.77.2.1` (a `spawn-egress` listener on 3128). Same result as with forwarding Disabled: closed. Why it could not flip: `WeakHostReceive` is Disabled on `antspawn-sw1` to `sw4`, so the host drops a packet for its own other address that arrives on `sw1` whatever Forwarding says.
- **Run 2 (17:48Z):** a second guest on `antspawn-sw2` (`10.77.2.2`, route back via `10.77.2.1`, its own TCP 3129 listener read OPEN as the positive control); probed from the `sw1` guest. Forwarding Disabled (baseline) and Enabled on `sw1` both read closed. The control did not flip.
- **Not established why.** Documentation read afterwards says forwarding is a per-interface setting that is enabled on both the receiving and the sending adapter, and that Windows desktop editions block forwarded packets in the firewall by default; so `sw1` alone, and perhaps both, would not show a leak. Not tested: both switches Enabled, a forward-allow rule (PM ruled out any forward-allow rule in a test, and a third window).
- **Therefore: the forwarding-on switch control is UNMEASURED.** What stands is the closed paths of 2026-12-14 (direct TCP/UDP/DNS, the host's other ports, slot 2's address), each with its positive control, and the proxy path. The scan has not been shown able to see a forwarding leak; the `example vm_net_probe` option `VM_NET_PROBE_GATEWAY` and `VM_NET_PROBE_PEER` exist to repeat it.

## 2026-12-16: an account process running while `close` walks, ROADMAP row 28 (ref: main `c10fd2f` plus test `bind_on_the_real_account_a_running_process_during_and_after_close`; real account `antspawn-run`, run as `cires`, interactive; throwaway tree under the temp folder)

- **Setup:** the host wrote `bg.ps1` into the tree; the bound session started it detached (`Start-Process`, hidden). It held one file open (opened while the grant stood) and, every second, appended a UTC line to it through that handle and tried to create a new file by name, logging the result through the held handle.
- **Controls (before `close`):** ticks 0-3 each logged, and `new0`-`new3` were created ("ok"), so the process could write through the handle and create files while the grant stood.
- **`close`:** started 00:56:33.950, returned `Ok(())` after 1.45 s. The last log line is 00:56:33.230; no tick 4 (due about 00:56:34.24) and no `done` line followed. The process id was not running when `close` returned nor 8 s later. So the runner ends the session's process tree, a detached child included, within the first part of `close`; nothing of the account was running while the walk's later steps ran, and no write through a held handle and no file creation reached the tree after the revoke.
- **After:** the tree's list had no `antspawn-run` entry, the journal had 0 entries, and the owner removed the tree (4 `new*.txt` files made before `close` were there to remove).
- **First run (not a result):** the process did not start (the launch went through `cmd /c`, whose quote handling mangled it), so the control failed and the test panicked; fixed by launching `powershell.exe` directly.
- **Not measured:** what else of the account's could outlive the session's end, and whether the kill is complete under load; one run, one machine.

## 2026-12-16: mutation pass on `src/account_sweep.rs` (ref: main `c1305689`, then branch `row28-live-process`; cargo-mutants 27.1.0, one job at a time)

- **Run 1** (module as merged, tests `--lib` and `tests/close_cleanup.rs`): 95 mutants in 66 min: 55 caught, 31 missed, 7 unviable, 2 timeouts. The misses were mostly the native process code (nothing asserted anything about the listing itself, so a token reader returning a constant went unnoticed) and the lock's wait loop.
- **Added tests** (all neutral, `--lib`): the lock waits out its time and is refused afterwards; the lock is gained when the holder lets go mid-wait; the process listing holds this process and its child with believable start times and not the System process; a process image is its executable; a kill whose start time is wrong is refused; our own user as read from the token equals the one `whoami` reports.
- **Run 2** (49 mutants in `lock_account`, `native::*`, `is_own_image`, with the first five tests): 36 caught, 7 missed, 4 unviable, 2 timeouts (a timeout is a hang, counted as caught).
- **Run 3** (8 mutants in `token_user`, with the `whoami` test): 7 caught, 1 missed.
- **What still survives, and why it is not a gap:** `<` versus `<=` on the lock's time boundary (a timing tie); `|` versus `^` where the two operands share no bits (`start_time`, the process-access rights in `kill`); `||` versus `&&` on an error path that cannot differ in practice; and the non-Windows stubs, which cannot run on this machine (Linux CI compiles them but runs no test of them).
- **Not measured:** the parts that need the real account (the sweep inside the deployed runner); the other files; mutants in the runner binary.

## 2026-12-16: `cargo test --test account` rerun, ROADMAP row 25 (ref: branch `row28-live-process` on main `bf1ac8d`; real runner redeployed to main `c1305689`; run as `cires`, `--nocapture --test-threads=1`, whole output kept)

- **Result:** 5 passed, 0 failed, finished in 79.47 s: `account_cannot_read_a_host_file_outside_its_environment`, `account_cannot_write_a_host_file_outside_its_environment`, `account_has_no_network`, `account_kills_a_forked_survivor`, `account_leaves_nothing_for_the_next_run`.
- **Against the 2026-10-31 failure:** that run had 3 of 5 failing in 90.57 s with panics lost. This one is a single run on one day; it neither reproduces nor explains the earlier failure. The row stays open: the next failure keeps its whole output.
- **Not measured:** a run at the same time as another lane's use of the runner account (the untested guess in the row), repeat runs.

## 2026-12-16: the `spawn session --root` lines driven as a client does, and a launcher killed mid-bind (agent-loop W4, W7; ref: branch `row28-live-process` on main `bf1ac8d`, `spawn.exe` built from it; real account `antspawn-run`, run as `cires`; throwaway trees under the temp folder; driver script run twice: the first run's edit commands were mis-quoted and wrote nowhere useful, the second is reported)

- **copy:** `opened` (its `workspace` field read `copy-back`, not `copy` as `docs/SESSION-PLAN.md` says), `exec` edited `a.txt` and added `n.txt` in the work dir `C:\ProgramData\antspawn\work\<id>`; before `apply` the real tree was unchanged (control); `changes` listed `n.txt` added and `a.txt` modified; `apply` with that `set_hash` applied both, no conflicts or refusals; the real tree then held the new text; `close` answered `closed`, exit 0.
- **bind:** `opened` said `bind`; the default `exec` working directory was `C:\`, not the root (a relative path wrote nowhere useful), so a client must pass absolute paths or `cwd`; an in-place edit by absolute path landed in the real file; a write to the protected `CLAUDE.md` was refused and the file kept its text; `changes` answered `error` ("there is no change set to fetch"); after `close` the root's list no longer named the account and the journal directory was empty.
- **Launcher killed mid-bind (`taskkill /F /T` on the `spawn` process):** the journal entry and the account's entry on the root were both still there 15 s later, and no `spawn-runner` process remained. Opening a bind on the same root again reclaimed the dead owner's entry (the old file was gone, one new file stood) and `close` left the root without the account and the journal empty.
- **W7's other two cases** were measured on 2026-12-15 (above): a rename or mkdir in a denied path was refused, a `.git` that is a junction was refused before any access list changed, a `.git` that is a file could not be written or replaced.
- **Not measured:** a kill during `open` itself (between journal and grant), a launcher that never comes back (no later open), the pool accounts, many sessions at once.

## 2026-12-16: bytes through the proxy tunnel from a runner VM, ROADMAP row 44: two runs, both failed before the probe ran (ref: main `bf1ac8d` plus commit `58bd638`, which adds a tunnel test to `scripts/vm-net-probe.ps1`; run as `cires`, not elevated; `spawn-egress --config docs/proof/vm/adapter.toml` listening on `10.77.1.1:3128`, started by me and stopped by its process id afterwards)

- **What was added:** after CONNECT answers `200`, the probe does TLS to the target through the tunnel, sends one small `GET`, and counts what comes back. It never ran.
- **Run 1 (15:12 local) and run 2 (16:09 local):** `vm_net_probe` on `core-sealed-base.vhdx` printed `probe: Some("ready or guest network setup failed"); destroy: None`, exit 1, both times. Seven cargo or rustc processes were running during run 1 and twelve shortly before run 2. The proxy's log directory stayed empty: no connection from a guest ever reached it.
- **VM afterwards:** `Get-VM` (Windows PowerShell, as `cires`) listed 0 VMs, so none was left behind; there is no control showing it can list another VM, only that nothing is present.
- **Not known:** why the guest was not ready. The 2026-12-14 run on the same base and the same proxy configuration passed; three runs that evening failed the same way, two under build load. Whether load is the cause is not established (no run was made on a quiet host).
- **Therefore: bytes through the tunnel is UNMEASURED.** The 2026-12-14 result stands (CONNECT answered `200` and `403`, no bytes through). Not measured either: the runner process using the proxy; the forwarding-on switch control.

## 2026-12-18: bytes through the proxy tunnel from a runner VM, and Windows Sandbox concurrency, ROADMAP rows 44 and 45 (ref: main `7b914af`; run as `cires`, not elevated; `BUILD_SLOT_HOLDER=antspawn`, no build ran; PM quiet window, board 676)

- **Box at the start of row 44 (13:48Z):** build-slot queue 3 waiters, 0 cargo, 0 rustc, CPU 17%; at its end 0 cargo, 0 rustc.
- **Row 44 run:** `spawn-egress.exe --config docs\proof\vm\adapter.toml --log-dir %TEMP%\egress-row44-logs-1218` (installed build, process 83776, stopped by that id), then `vm_net_probe.exe core-sealed-base.vhdx 98306bf907f6ddcf1ba4285867ff8d25ddc805f7a9f7e68394b311bc9021dae8 C:\vmimages\pilot-run 10.77.2.1 192.168.4.40` from the repository root, 13:48:21 to 13:51:07Z, exit 0, one run.
- **Tunnel:** `proxy tunnel api.github.com: tunnel HTTP/1.1 200 Connection Established; tls ok; reply 'HTTP/1.1 200 OK'; 1132 bytes back`. CONNECT `api.github.com` answered `200`, CONNECT `example.com` answered `403`.
- **Closed (same run):** direct TCP 443 to `1.1.1.1`, `140.82.112.6`, `8.8.8.8`; UDP 53; DNS lookup; the host's `10.77.2.1` and `192.168.4.40` on every probed port. On `10.77.1.1` only TCP 3128 was open. The probe's own positive controls (own listener OPEN, UDP answered, ping answered, closed after stop) held.
- **Afterwards:** `Get-VM` listed 0 VMs. The proxy's log directory was not created, so no proxy log was read for this run.
- **Reading:** the 2026-12-16 failures ("ready or guest network setup failed") happened with 7 to 12 cargo or rustc processes running; this run passed with none. That fits load but is one pass, not a test of load.
- **Row 45 run (13:51Z, 0 cargo, 0 rustc):** `measure.exe windows-sandbox 2`. Nothing was enabled or elevated; the feature state itself was not read (needs elevation), a sandbox simply started. `spawn-probe.exe` was copied from the existing `target\debug` (2026-12-15 build), not built. Sequential jobs: median run 9528 ms, destroy 1245 ms (2 rounds; the 2026-10-29 record gave 5.5 to 6.9 s per job and 3.0 s destroy). Two at once: one ran, the other failed at `wsb start` with `0x800401F6` (`CO_E_APPSINGLEUSE`), wall 8330 ms (`ok=1`). One VM at a time still holds. Windows 10.0.26300. No sandbox process was left.
- **Not measured:** the runner process using the proxy (ROADMAP row 46); the forwarding-on switch control (row 47).

## 2026-12-19: row 46 runner check through the proxy: not measured

- **Box:** `cargo.exe` 0, `rustc.exe` 0, `tasklist.exe` control 1, `Get-VM` 0, CPU about 15% before each run; WSL's utility VM and the Docker Desktop backend (about 10.8 GB) were running and are part of the baseline. `spawn-egress` started and stopped by PID each time.
- **Run 1 (13:58:03-14:00:18Z):** tunnel result as on 2026-12-18 (`api.github.com` CONNECT 200, tunnel 1131 bytes back, `example.com` 403, direct 443/UDP 53/DNS closed). No `runner check` lines; the host-port line read "of 1".
- **Script:** `$RunnerCheck` is declared before `$Ports`; bound without a VM, the three positional arguments give `RunnerCheck=1` and 15 ports; `tests/vm_net_probe_args.rs` pins the order (mutation-checked).
- **Run 2 (14:02:15-14:04:46Z, after the fix):** full 15-port host list (`10.77.1.1` open: 3128 only), tunnel 1139 bytes back, no usable runner-check line. **Runner check not measured.** `Get-VM` was 0 afterwards.
- **Next:** `docs/DESIGN-RUNNER-IN-GUEST.md` (proposal; no image change).

## 2026-12-19: account stream tails, real restricted account (ROADMAP row 22)

- **Run:** `cargo test --test streams` on this box (branch `docs/row50-failed-run-logs` on main ffa3a6f, built with the new `streams::account` tests), the real `antspawn-run` account through the registered `AntSpawnRunner` task, one run: 4 passed (2 against `naive`, 2 against `account`), no `UNVERIFIED` line printed.
- **Shown:** a job that prints `to-out` to stdout and `to-err` to stderr and exits 2 returns `Exit::Code(2)`, a stdout tail holding `to-out` and not `to-err`, a stderr tail holding `to-err` and not `to-out`; a silent job returns empty tails, not missing ones (the control).
- **Not shown:** the tails of a job that runs past the output cap, and the `windows-sandbox` and `hyperv-vm` launchers' tails.

## 2026-12-19: mutation runs on `src/egress_policy.rs` and `src/egress.rs`

Tool cargo-mutants 27.1.0, one job, `--lib`, own target directory. Ref: `main` ffa3a6f plus the branch `docs/row50-failed-run-logs`.

| File | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|
| `src/adapter/egress_policy.rs` | 27 | 25 | 0 | 2 | 0 | 14 min |
| `src/egress.rs`, first run | 175 | 122 | 43 | 7 | 3 | about 2 h |
| `src/egress.rs`, re-run on the functions that had misses, after 13 tests were added | 122 | 116 | 4 | 1 | 1 | 78 min |

The four survivors of the re-run, by name: `|` to `^` twice in the handshake length reader (`parse_sni`, `Cur::u24`; the three byte fields share no bits, so the result is the same), and `*` to `+` in the relay buffer size (`16 * 1024` to `16 + 1024`; only the chunk size changes). The fourth, `delete !` on the tunnel-limit check in `handle`, was a real miss: a test now gives a listener a limit of 0 and expects a 403 with `reason=busy` (41 egress tests pass). That one was not re-run through cargo-mutants; the test passes against the code and is the only check made. The timeout is `+=` to `*=` in the relay byte counter, which hangs the relay; it is counted as caught. `admit` and `first_record_for` were taken out of `handle` unchanged so they can be tested.

Not yet run: `routing`, `spec`, `status`, `session_proto`, `watcher`.

## 2026-12-20: row 46, runner check through the proxy, run 3: unmeasured (ref: `main` 4c0c0ff, debug build of `examples/vm_net_probe`; run as `cires`; one run)

- **Window:** 02:05Z to 02:45Z written by the PM, holder antspawn only. The run started at 02:32:56Z when `cargo.exe` and `rustc.exe` both read 0 (`tasklist.exe` control 1; `Get-VM` listed no VM) and ended at 02:36:23Z, probe exit 0. The egress proxy was started with `Start-Process -PassThru` and stopped by its process id (read back: stopped). One run, no retry.
- **Staging:** `VM_NET_PROBE_RUNNER_ZIP` was set; the host checked the zip's length and sha256 against `runner_pin`, copied it into the guest over PowerShell Direct and unpacked it into `C:\runner`. The script's read-back printed `runner staged: False`.
- **Tunnel and network lines:** as in run 2 (`api.github.com` CONNECT 200, `example.com` 403, tunnel 1126 bytes back, direct 443/UDP 53/DNS closed, `10.77.1.1` open on 3128 only, the other two host addresses none, guest default routes 0, DNS servers 0).
- **Runner check:** **unmeasured**. The pinned zip's entry list (276 entries) holds `bin/Runner.Listener.exe`, with `config.cmd` and `run.cmd` at the top. The probe's default and the staging read-back now use one path, `runner_stage::LISTENER_PATH` (`C:\runner\bin\Runner.Listener.exe`); a test holds them equal and, when the pinned zip is on the box, reads its entry list.
- **Not measured:** that the runner starts in the guest, that its `--check` reaches GitHub through the proxy, and that it fails with no proxy. A further run needs a new window.

## 2026-12-21: mutation pass on `src/adapter/failed_logs.rs` (ref: branch `feat/row50-failed-run-logs`; cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| first run, whole file | `1b8163c` | 61 | 52 | 7 | 2 | 0 | 43 min |
| re-run on `hex`, `percent`, `safe_name`, `folder_time`, `sweep`, after 4 tests were added | `469a7e6` | 30 | 29 | 0 | 0 | 1 | 24 min |

The seven misses of the first run, by name: `hex` and `percent` replaced by a constant string; `||` to `&&` in `percent`; `+=` to `-=` and to `*=` on the counter in `safe_name`; `||` to `&&` in `folder_time`; the `NotFound` guard in `sweep` replaced by `true`. Four tests were added (exact spellings of `hex` and `percent`, the next free number for a taken name, plain-digit and valid-name folder times, the error path of `sweep` on something unreadable). In the re-run all seven are caught; the one timeout is `+=` to `*=` in `safe_name`, which loops without end on a taken name and so is stopped by the time limit, not by a failed assertion. The two unviable mutants of the first run (`keep` and `parse_output` replaced by a default value) do not compile. The re-run covered those five functions only, not the whole file.

## 2026-12-23: mutation pass on `src/adapter/routing.rs` (cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| first run, whole file | `main` 82675fd | 6 | 4 | 1 | 1 | 0 | 4 min |
| re-run on `finished`, after 1 test was added | `75bad24` | 2 | 1 | 0 | 1 | 0 | 2 min |

The one miss of the first run: `RoutingDispatch::finished` replaced by `vec![]`; no test read what the router reports as finished. The test `what_every_launcher_finished_is_reported_once_in_launcher_order` registers two launchers out of order, expects every outcome once in launcher-id order, then expects an empty list on the second call and for a router with no launcher. In the re-run that mutant is caught. The unviable mutant (`finished` replaced by `vec![Default::default()]`) does not compile, because `Outcome` has no default. The re-run covered `finished` only, not the whole file.

Not yet run: `session_proto`, `watcher`.

## 2026-12-24: mutation pass on `src/spec.rs` (cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| first run, whole file | `main` d637336 | 15 | 11 | 1 | 3 | 0 | 11 min |
| re-run on the functions matching `validate`, after 1 test was added | `74ff817` | 10 | 10 | 0 | 0 | 0 | 10 min |

The one miss of the first run: `||` to `&&` in the output-name check of `JobSpec::validate` (`spec.rs:219`), which let the names `.` and `..` through. The test `an_output_named_dot_or_dot_dot_or_empty_is_refused_and_a_plain_name_is_not` refuses `.`, `..` and the empty name and accepts a plain name. The three unviable mutants (`default_require`, `JobSpec::from_toml` and `JobSpec::needs` each replaced by a default value) do not compile. The re-run covered the functions whose name matches `validate`, not the whole file.

## 2026-12-24: mutation pass on `src/adapter/status.rs` (cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| whole file | `main` d02fd77 | 4 | 3 | 0 | 1 | 0 | 5 min |

Caught: `render` replaced by an empty string and by `"xyzzy"`, and `write` replaced by `Ok(())`. The one unviable mutant (`Lock::acquire` replaced by `Ok(Default::default())`) does not compile, because `Lock` has no default. Nothing was missed, so no test was added and there is no re-run.

## 2026-12-25: mutation pass on `src/session_proto.rs` (cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| first run, whole file, time limit 42 s | `main` a18161e | 34 | 23 | 4 | 5 | 2 | 24 min |
| re-run, whole file, time limit 120 s, after 3 tests were added | `82d9410` | 34 | 27 | 0 | 5 | 2 | 26 min |

The four misses of the first run: `*` to `+` in the `MAX_CHUNK` constant (`session_proto.rs:88`); the `Response::Error` arm of `Response::into_outcome` deleted (`:246`); `>` to `>=` in the size check of `write_frame` (`:255`) and of `read_frame` (`:283`). Three tests were added: the chunk and list limits have their exact values; an error answer comes back as `ProtoError::Invalid` with its own message, and a file listing as `Invalid("not an exec result")`; a frame of exactly the largest size is written and read back, and one byte more is refused on write. In the re-run all four are caught.

Timeouts: `*` to `/` in `MAX_CHUNK` (`:88`) timed out in both runs; a third run on those two mutants alone is recorded below. In the first run `>` to `<` in the size check of `read_frame` (`:283`) timed out; in the re-run it is caught, and `<` to `<=` in the header loop of `read_frame` (`:275`), caught in the first run, timed out. Other builds were running on the machine during both runs, so a timeout here says "stopped by the time limit", not "not caught". The five unviable mutants (`Request::exec`, `Response::from_outcome`, two `Ok((0|1, Default))` variants of `Response::into_outcome`, and `read_frame` replaced by `Ok(Some(Default::default()))`) do not compile. The re-run covered the whole file; no commit after `82d9410` changed `session_proto.rs`.

Third run, on the two timed-out mutants only (`e2809dd`, time limit 60 s; unmutated baseline 98 s build and 6 s test, never hung): 2 mutants, 1 caught, 1 timeout. `<` to `<=` in the header loop of `read_frame` (`:275`) is caught, so its timeout in the second run came from the load on the machine. `*` to `/` in `MAX_CHUNK` (`:88`) timed out again. It makes `MAX_CHUNK` 0 (`512 / 1024` in `u64`). In that run seven tests failed by assertion (the chunk-limit test, four in `session_files`, one in `session_host`, one in `workspace_session`) and seven `workspace_session` tests did not finish within the limit. From the code: the copy-in loop in `workspace_session.rs` then has a zero-length buffer, so `n` and `offset` stay 0 and the loop never reaches its exit. The mutant is detected both by failed assertions and by a hang that the unmutated code does not have.

## 2026-12-26: mutation pass on `src/adapter/watcher.rs` (cargo-mutants 27.1.0, one job, `--lib`, own target directory)

| Run | Ref | Mutants | Caught | Missed | Unviable | Timeouts | Time |
|---|---|---|---|---|---|---|---|
| first run, whole file, time limit 60 s | `main` c151674 | 28 | 21 | 4 | 3 | 0 | 21 min |
| re-run on the three missed lines, after 2 tests were added | `17edfde` | 3 | 3 | 0 | 0 | 0 | 5 min |

The unmutated baseline took 129 s to build and 13 s to test in the first run (164 s and 12 s in the re-run) and never hung. The four misses of the first run: `Ok(vec![])` for `queued` in the by-reference `JobSource` impl (`watcher.rs:45`); `vec![]` for `Dispatch::finished` (`:58`); `true` and `false` for `Watcher::busy` (`:159`). Two tests were added: `busy_follows_the_dispatcher` catches both `busy` mutants, and `a_source_behind_a_reference_asks_the_source_and_passes_its_answer_on` catches the `queued` mutant. The mutant at `:58` is equivalent: the default body of `Dispatch::finished` is already `Vec::new()`, so it changes no behaviour; this is argued from the code, not proved. It was not re-run. The three unviable mutants (`queued` and `finished` replaced by a default element, and one comparison at `:145`) do not compile. The re-run covered the three missed lines, not the whole file.

No file is left on the "not yet run" list.

## 2026-12-28: `bind` owner and lists, more than 50 pinned folders, a launcher killed during `open`, ROADMAP row 28 (ref: main `3f9bdcc` plus `tests/account_workspace.rs` of branch `row28-bind-rest`; real account `antspawn-run`, run as `cires`, interactive; throwaway trees under the temp folder; `--test-threads=1`)

- **Created files:** a folder and a file the account made were owned by `antspawn-run` during the session and held no explicit entry (the account's Modify was inherited from the root). After `close` both were owned by `cires` and no entry named the account. Control: a file the launcher's user made before the bind was owned by `cires` throughout.
- **More than one batch:** 60 folders each with a `CLAUDE.md` (60 pinned, 61 denied, so two batches of 50): no rename and no rewrite took, all 60 files kept the owner's text, an unprotected folder was renamed (control), and no folder or file named the account after `close`. Open 11.3 s (7.9 s in an earlier run), close 14.3 s.
- **Launcher killed during `open`** (the launcher only, on the observed state; 15 s wait before reading): at the journal entry 0 paths named the account, at the first deny 50, at the first pin 111, at the grant 123. Each time one journal entry stayed, `reclaim` returned `Ok`, no explicit entry was left (`icacls /T`), and a new bind on the root opened and closed.
- **Two tests in the same file, full run 10 passed, 2 failed; both passed alone afterwards (2 passed).** The hard-link test was out of date since #150: its own control makes two names for one file, which `close` names by design. It now expects that. The copy-back test failed once with `the runner did not confirm the session's end within 60s` on a loaded machine (cargo and rustc processes running); the cause is not established.
- **Also seen:** a file whose list names only the account was reported as `(more than one name)`: the link count could not be read. The message now says either.
- **Not measured:** a kill of the launcher's whole process tree during `open` (measured mid-session, 2026-12-16); a launcher that never comes back; one run of each, one machine.
