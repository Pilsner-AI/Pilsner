# Native Claude tools in self-hosted Hub jobs

The real Claude Code 2.1.312 CLI ran in the offline launcher with a fresh
profile and the loopback Messages fixture. The Rust Hub received two signed
GitHub issue events, and the connector restored the archived workspace for
the second. The same local agent used separate execution IDs. Both arrivals
called `reply` and `finish_execution` through the job's HTTP MCP endpoint.
Each reply reached the local GitHub receiver exactly once.

Claude reported a successful `mcp_set_servers` response even when a
server returned a connection failure. Pilsner checks for an exact set of
added names, no removals and no per-server errors before the first prompt.
The credential travels on stdin, outside argv and the provider environment.
Tool approval is a host decision for each callback. It requires an active
local grant, exact native dynamic-server provenance, matching server and
tool names, and no separate user interaction or manual rule. Pilsner does
not write an allow rule into the vendor profile.

The first live run exposed internal server names in raw native event
payloads. The fixed session omits startup inventories and the private
trigger tool exchanges. After both arrivals, the connector receipts, agent
inspection and timeline contained neither the session URL, the internal
server name nor the temporary bearer value taken from the private host
database. Both existing ACP output modes passed the same credential check.

Run `python3 -B tests/hub_claude_journey.py PILSNER CLAUDE` in the offline
launcher with disposable vendor and host binaries. The check uses no hosted
model credentials, external webhooks or real issue comments.

Evidence: `hub-claude-secrets-243.log`, `hub-acp-secrets-243.log`,
`claude-build-243.log` and `check-242.log`. The workstation hash for
the tested host was `39d347d4d7af2acc4a2e3974f8118cbe002016ccb1e9e51d788ce1c05b78a0d2`.
