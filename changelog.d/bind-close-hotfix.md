kind: **Security fix** (`bind` mode): `close` no longer follows junctions, and takes back what the account made
---
- **`close` (and crash reclaim) followed junctions made in the bound tree.** It removed the account's entries with `icacls /T`, which walks through a junction: a job could strip the account's allow and deny entries below the link's target, outside the project, and a junction to its own tree made `close` practically never end. Removal is now one walk that follows no link. Affected: `bind` mode up to and including 0.1.0.
- **The account kept a way into files it had made.** As their owner it could rewrite their access list after `close`. The same walk now takes ownership back and puts each on the inherited list.
- **A file whose list the account cut down to itself cannot be taken back without elevation.** `close` then fails, names it, and keeps the journal entry; delete the file and the next reclaim finishes.
- In the library, the `Acl` trait gains `scrub`, and `remove` acts on the named path only.
