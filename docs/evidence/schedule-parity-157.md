# Secondary host schedule verification

The two failures in `browser-157-settings/report.json` came from the browser fixture. It registered a secondary Rust host without credentials. The desktop bridge only supplies a credential for the primary host, so the secondary could appear by name without providing its projects or schedules. The secondary fixture now uses its own password and authenticates through the browser's normal connection.

`final-browser.log` records eight passing Chromium cases across project targeting, editing and relative timestamps. The expanded cases switch hosts, clear the previous project and model, save the selected model and directory only on the secondary host, and verify an edit after reload. The run used the `web-156-967c6d26` export and independent Rust binaries; no production schedule code changed.

`app-unit.log` records 60 passing schedule tests. On an isolated schema 31 host, `schema31-smoke.log` records real CLI heartbeat create, update and delete; scoped stdio MCP create and delete; and scheduler CLI dispatch of the unchanged prompt. The full `mcp-heartbeats-journey.log` also passes, including the new assertion that the timeline shows the labeled heartbeat marker and the synthetic Codex provider echoes the exact prompt under the same turn ID. Only local synthetic providers and temporary homes were used.

Logs, traces, and the smoke driver are on the Meshify SSD under `build/pilsner/evidence/schedule-parity-157`.
