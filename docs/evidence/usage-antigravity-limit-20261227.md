# Antigravity usage output bound

The runner exposed a race in `pilsner-usage`: an oversized Antigravity output
could be reported as a generic command failure when a child inherited the
stdout pipe. `crates/usage/src/antigravity_cli.rs` now reads bounded chunks and
returns the explicit 1 MiB refusal as soon as the bound is crossed, before
waiting for child exit.

Verification on 2026-12-27:

- Full `pilsner-usage` library suite: 21 passed.
- The oversized-output regression repeated 20 times in isolated SSD slots:
  all passed.

The process-group cleanup remains responsible for terminating the producer and
any descendants after the early refusal.
