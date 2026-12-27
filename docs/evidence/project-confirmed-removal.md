# Recoverable project removal

The browser previews the selected project's workspaces, agents, active turns,
and bound terminals. The host matches those identities before stopping any
confirmed work. It archives the confirmed membership and hides the project in
one transaction. Restoring an archived workspace brings back its project and
the agents archived with it. Checkout files are kept.

The complete `destructive-confirmations.spec.ts` passed against the production
web export and Rust daemon: two Chromium cases, zero skips or retries
(`WEB-FEC8AF45E91B`). Acknowledged removal clears the initiating browser's
project and workspace rows. The browser case verifies dismissal, acceptance,
archived agent state, and retained bytes.

`tests/project_retirement_journey.py` verified refusal of forged membership,
turn, and terminal IDs, and refusal of a stale plan after a new terminal
started. Confirmed removal closed only the selected terminals, refused a
new terminal in the archived workspace, kept the unrelated turn and
terminal running, and preserved files. The fixture also verified restoration
and exact replay after restoration.

The existing project CLI and event journeys and both legacy removal integration
tests passed. Strict Clippy passed for all daemon and storage targets. The
production Chromium report (`project-retire-browser-ack.json`) and the
`project-retire-final-wire.log` are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
