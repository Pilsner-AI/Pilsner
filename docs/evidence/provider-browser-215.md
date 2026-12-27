# Provider settings and speed controls

In a production Chromium export against an isolated Rust host, removing a
configured provider cleared its settings entry. A second client that was
viewing a removed provider saw the unavailable state. The plugin-registration
case is outside the product scope. A failed update was shown on both the
provider detail and list; refreshing removed the stale error.

At 1280 and 390 px the synthetic 0.159.0 Codex app-server offered Normal,
Flex, Fast and Ultrafast. Selecting each updated the active indicator. The
desktop model switch removed Ultrafast while retaining Flex. The Rust
catalog case also exercised 0.155.9, an unknown version, 0.156.0 and 1.0.0.
Older providers get only the reported tiers. An explicit Flex name survives
without duplication. Hub's connector still rejects an ungranted Flex choice.

Other passes: register Junie from the ACP catalog, read normalized 32k/128k
usage from a native app-server response, and stage, cancel and commit a change
of provider across reload. These observations do not establish the entire
ACP or switching suites or any vendor account qualification.

Reports: `providers-integrated-215.log` (eight passes, one plugin skip and
one missing mock usage failure), `flex-215.log`, and `context-216.log`
(the mock now paints the quarter ring). Reports are in the Meshify build
evidence directory.

All 16 context window meter cases have now passed across the integrated
Chromium runs. The first pass covered 10 of 14 cases, including streaming,
sheet refresh and tab changes. In `context-scope-217.log`, the four remaining
checks passed with scope keys: cached reports are present in the first
frame, both themes preserve the expired-login message during refresh and
discard the old account on session reload, and keyboard dismissal preserves
the running turn. `context-empty-217.log` covered the final two cases at
1440 and 390 px using a disposable account scoped to one mock agent.
The actual Rust usage service reported a 31% session before any prompt and
kept it visible beside the first 25% context reading. No plugin was loaded.
The daemon passed 137 library and six mock integration tests plus strict
Clippy. App type checking passed after typing the browser SDK fixture.
