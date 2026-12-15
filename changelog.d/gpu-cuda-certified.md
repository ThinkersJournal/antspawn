kind: windows-sandbox is certified for `gpu.cuda`
---
The matrix now probes `gpu.cuda` in Windows Sandbox: a job that declares it must complete a CUDA memory round trip in the guest, and the same
job without the need must not. Both held, so the row is `yes`. A job with `require = ["gpu.cuda"]` and no `gpu = "cuda"` now gets the vGPU too:
before, it would have selected this launcher and run without the GPU. Measured on one Windows host with one NVIDIA GPU (`docs/MEASUREMENTS.md`).
