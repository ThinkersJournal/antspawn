kind: test fix
---
The Windows Sandbox Smart App Control test was red: its raw-guest control expected an unsigned exe to be blocked, and
current guest images (evaluation state) do not block it. Renamed to `guest_sac_is_switched_off_in_three_consecutive_sandboxes_and_host_policy_is_untouched`;
it now asserts the control guest reads state 1 or 2 and every launcher guest goes to 0, and claims nothing about blocking
(ROADMAP row 26). Run on the laptop: green; writing 0 in the control makes it fail.
