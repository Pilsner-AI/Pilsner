# Current Changes pane qualification

The current Rust host and web client were exercised from commit `d64009ba` in
an isolated Chromium run using the debug qualification binary. The run used a
short private home under `/srv/meshify-work/build/pilsner`, the configured
checkout-transfer Git fixture, and the Playwright browser installed under the
same SSD build volume.

Command:

```text
TMPDIR=/srv/meshify-work/build/pilsner/tmp \
PLAYWRIGHT_BROWSERS_PATH=/srv/meshify-work/build/pilsner/tools/playwright-browsers \
E2E_PASEO_HOME=/srv/meshify-work/build/pilsner/e2e-changes-full-10 \
PILSNER_E2E_BINARY=/srv/meshify-work/build/pilsner/target/debug/pilsner \
PILSNER_OFFLINE=1 \
playwright test e2e/browser/changes-pane.spec.ts --project browser --workers=1
```

Result: **67 passed, 2 skipped, 0 failed** in 4 minutes 42 seconds.

The two skips are the Rust-specific parent and sibling file cases in the
subfolder fixture; the Rust grant intentionally refuses files outside the
registered subtree. The focused push journey also passed independently,
including remote branch creation and upstream recording. Full output is kept
at `/srv/meshify-work/build/pilsner/evidence/web-current-changes/changes-pane-full-10.log`.
