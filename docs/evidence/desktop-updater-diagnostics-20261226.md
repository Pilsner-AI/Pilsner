# Desktop updater and diagnostics surfaces

The existing Desktop implementation passed its focused unit qualification:
148 tests across semantic version comparison, patch-release checks, update
rollout admission and bucketing, persisted automatic-check pacing and update
cooldown, updater service transitions, tail-file behavior, and sandbox reason
reporting. The tests cover malformed state fail-open behavior, future clocks,
profile state writes, canary ramps, manual bypass, missing logs, and explicit
`--no-sandbox` reasons.

The Linux launcher POSIX suite was also run, but one pre-existing expectation
failed in the root-owned SUID-helper case: the launcher correctly prepends
`--no-sandbox` while the test expects the original arguments unchanged. That
case is retained as a residual and was not changed by this qualification.

Evidence: `desktop-updater-diagnostics-focused.log` and
`desktop-updater-diagnostics.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/parity-ui-165/`.
