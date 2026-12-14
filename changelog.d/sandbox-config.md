kind: windows-sandbox configuration fix
---
`windows-sandbox` and the two sandbox broker templates write the `vGPU` element with the spelling Windows Sandbox documents. A new runner-only test
(`only_a_job_that_declares_cuda_reaches_the_host_gpu`) reads the guest, not the config text.
