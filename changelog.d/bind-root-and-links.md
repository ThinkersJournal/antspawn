kind: Fixed
---
`bind` now also protects the bind root itself from being renamed or moved away during a session, and the close-time cleanup no longer touches a file that has more than one name: it leaves such a file as it is and names it in the error, so the close reports it instead of reporting a clean removal. Verified with unit tests (root pinned first; a second name found, plain files not).
