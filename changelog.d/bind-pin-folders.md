kind: **BREAKING**: `bind` pins the folders that hold protected paths
---
Security fix. In `bind` mode the account could rename a folder holding a protected path (`pkg/CLAUDE.md`,
`sub/.github`) and put its own copy at the old name, and `new_protected_paths` did not name that copy. Each folder
between the bind root and a protected path now carries a deny of Delete (that folder only), so it cannot be renamed,
moved or deleted by the account; files inside it can still be edited, added and removed. Breaking: `bind::Acl` has a
new required method `deny_delete_many`, and `bind::Entry` a new field `pinned` (an entry without it still loads).
`copy` mode, the default, was not affected. Verified on the real account (MEASUREMENTS 2026-12-15).
