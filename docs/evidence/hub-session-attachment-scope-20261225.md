# Hub session and attachment verification, updated 2026-12-26 UTC

Both previously excluded routes are required and have direct HTTP fixtures.
The opt-in session route requires a session bearer, the active grant and the
matching execution ID. A recovered lease rotates the bearer. Only a matching
completion retry can retrieve the previous receipt. See
`crates/hub/tests/project_install.rs` and `crates/hub-connector/tests/execution_mcp.rs`.

Signed attachment URLs are bound to the execution and verified source receipt.
The download route checks the lease and grants before and after retrieval,
rejects redirects and downloads above 8 MiB, and limits link life to 15 minutes.
The fixture uses synthetic Discord command options and Slack mention events,
plus loopback HTTP responses. See `crates/hub/src/http/attachments/tests.rs`.

The offline Hub suite, strict Clippy and 33 isolated PostgreSQL cases passed,
including schema 21 upgrades, both MCP modes and attachments. Evidence:
`build/pilsner/evidence/hub-attachments-153-postgres.log`. Live third-party
delivery is distinct from these HTTP and storage tests.
