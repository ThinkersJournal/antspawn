kind: host GPU notice for versions before 0.0.153
---
- Before 0.0.153, Windows Sandbox jobs, runners and both templates had the host GPU despite "Disable"; rebuild, and replace copied templates.
- The matrix reason for `gpu.cuda` on `windows-sandbox` now says why the row is `no`: a guest CUDA check exists in `tests/windows_sandbox.rs`, but no matrix probe certifies it.
