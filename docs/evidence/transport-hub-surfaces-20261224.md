# Transport and Hub surface qualification

The remaining implemented Hub, wire, MCP-tool, provider, relay and migration
rows were exercised by the locked Rust workspace and the guarded Community
journeys. Hub routes additionally passed all 31 isolated PostgreSQL scenarios
in the current qualification run. Paired-host and route rows were exercised by
the paired host, route-wire and SDK-backed journeys; MCP tools were exercised
by the create, action, workspace-action, host and paired-send journeys.

The raw evidence is retained at:

- `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-postgres-20261224.log`
- `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-151-20261224.json`
- `/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-test-20261224.json`

Only rows with direct Rust tests or named journeys in those runs were promoted;
the remaining UI, desktop, SDK and native-device rows stay inventoried.
