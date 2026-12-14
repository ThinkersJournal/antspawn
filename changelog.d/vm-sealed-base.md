kind: VM base sealed: no kept guest password
---
`vm-pilot-install.ps1 -Step Bake` has a `-Seal` switch (ROADMAP row 41): it installs `guest-bootstrap.ps1` as a SYSTEM startup task, removes every unattended-setup answer file (failing if the build password is still in one), and gives Administrator a random password nobody keeps. `vm-core-build.ps1` removes every `unattend*.xml` too. Rebaked as `core-sealed-base.vhdx`; `vm_pilot` provisioned a per-VM password over the VM bus on a real VM and the old build password was refused (`docs/MEASUREMENTS.md`, 2026-12-14).
