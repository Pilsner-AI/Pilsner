# Browser status checks at be9e2168

The Rust host now includes native background jobs in the workspace waiting
count. It uses the same visibility rules as agent status; a job stops
counting as soon as its agent is archived. The mock provider can hold a
quiet running call or report a timed background shell without starting a
process. The existing browser checks and animation budgets are unchanged.

Chromium used the production export on the isolated web200 slot with one
worker and no retries. The running indicators file passed all six cases,
including the optional frame comparison. This qualifies WEB-7447B79EBEB3.

The workspace waiting file passed five of six: the agent tab, the sidebar
transition from waiting to unread, status grouping, the count toggle, and
the child pill. The cross-workspace delegation fixture failed at its legacy
HTTP MCP endpoint before the waiting assertions. Authorization was not
changed. WEB-2CEA30E036AE remains open.

The locked Rust workspace build, storage visibility test, daemon native
roster test, and strict Clippy for storage, providers, and daemon passed.
Raw results are in `/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`status-final-browser.json`, `status-final-browser.log`, and
`waiting-final-rust.log`.

The archive baseline is unchanged. The individual restore failure shows
the active sibling's chat after the direct archived-agent navigation.
The restore button was never reached.
