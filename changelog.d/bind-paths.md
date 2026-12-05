kind: Security: project paths stay data in deny_script_run
---
- Security: `deny_script_run` built a PowerShell string literal from the project path; a path containing U+2018, U+2019, U+201A or U+201B ended the literal and ran the rest as the project owner; fixed.
