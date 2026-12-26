# Terminal drain and lifecycle qualification

The failure in `community-162-0f3e6caf` reported `terminal_cleanup_unconfirmed` after a normal shutdown path. The terminal worker sent `DrainCommitted` before its supervisor removed the private worker record, socket, and generation marker. The daemon then had to observe that removal in a second phase.

The worker now gates the acknowledgement on supervisor cleanup after all owned children are reaped. The daemon retains receipt identity checks and truthful `terminal_cleanup_unconfirmed` handling if commit or cleanup is actually lost. No retry or timeout extension was added.

Verification: the terminal crate passed four drain tests, including the acknowledgement gate test; `daemon_restart_journey.py` passed 12 consecutive times; and `terminal_drain_recovery_journey.py` passed both unavailable-registration and lost-ACK recovery cases. All tests used synthetic PTY shells in the SSD worktree.

Evidence logs are under `terminal-drain-162` on the SSD.
