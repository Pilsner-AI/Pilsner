# Residual wire contracts

The reference clients and codecs were built from clean protocol, client and relay
sources at Paseo 0.20.1 (`ccec0727196aa4790a681349656ac01bdd51100e`) and
0.21.3 (`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`). The tests used fresh
homes and loopback sockets under `PILSNER_OFFLINE=1`. The project icon,
worktree, Tailscale and tunnel tests used the existing Linux candidate at
`a6083bc3`; the provider and timeline tests built the Rust changes in slot
`wire180` with Rust 1.100.1 and Node 26.15.0.

| Contract | Direct observation |
| --- | --- |
| Icon `upload` and `automatic` | Each pinned client codec sends actual commands to the daemon. A binary PNG becomes the selected custom icon across disconnect and restart. Reset restores discovery; malformed and unknown project requests cannot replace the existing icon. The legacy pin does not include the newer single-workspace fetch RPC. |
| `daemon.tailscale.set.request` and `.response` | A read-only fixture command publishes a synthetic tailnet address. Both pinned decoders accept the correlated enable and disable exchanges; the response changes the listener record from waiting to off. This does not qualify a real tailnet. |
| `tunnel_hello`, `tunnel_ready`, `tunnel_error` | Both pins decode successful redemption and rejection of replayed, expired, or revoked tickets. The admitted channel multiplexes two actual local HTTP streams; the owner closing the control socket tears down the channel. |
| `worktree_setup` | Both pins decode the same real managed checkout's blocked, running, and failed setup snapshots. Restart during the script does not retry the accepted command. |
| `compaction` | A synthetic Codex app-server sends native compaction notifications through the production adapter. Both pins decode the loading and completed timeline items live and in history. Two completion forms do not double-settle an item; a stale turn cannot resolve a current item; a loading item settles before its parent turn finishes. Native IDs stay off the client wire. This covers root-turn Codex projection, not native compaction commands or every provider. |
| `plain_text` | Both pins decode a generic ACP tool result as a plain text detail in the live stream and durable history. The synthetic private raw attachment is absent from captured frames. |
| `recording_state` | Both pins send true and false hints after login. In line with the pinned server's intentional no-op, the daemon leaves the connection open and sends no response to either hint. A ping/pong barrier verifies the connection can continue. |
| Provider `toggle` and `select` | Both pins decode available plan and speed controls from a daemon connected to a synthetic Codex catalog. The legacy feature response carries the requested plan/speed values; the modern control response carries the plan toggle and the speed choices. |
| MCP `stdio`, `http`, `sse` | Both pins send these definitions in agent creation; the ACP fixture confirms their translated command, arguments, environment, URLs and headers during native session startup. It does not dial an MCP server. |
| `text`, `github_pr`, `github_issue`, `forge_change_request`, `forge_issue`, `review` | Each pinned codec sends all six attachments in a prompt; the fixture asserts concrete rendered text, GitHub and forge labels, review location, diff context, and prefix placement of a chat history attachment. No forge service is contacted. |
| Timeline `error` item | A correlated native ACP prompt failure produces a failed turn. Both pins fetch the durable error row and verify it preserves the same diagnostic. This test does not qualify provider action-result notices. |

ACP reads the two initialization capability flags before redacting any fields
that may leave its adapter. A configured header with the literal value `http`
or `sse` previously removed the matching protocol key and falsely rejected the
transport. The residual test deliberately uses those header values and has
the synthetic provider assert the exact native stdio, HTTP and SSE definitions.

Rows with declaration-only discriminators were left open. At the modern pin,
`SendAgentMessageSchema` and `AgentListMessageSchema` are not in their session
unions; the active send discriminator is `send_agent_message_request`.
`artifact`, `agent_status` and `assistant_chunk` are in the outbound
schema, but this audit found no pinned Rust fixture or upstream server producer
for them. Plugin notification open targets (`agent`, `workspace`, `screen`),
action-result notices, voice/activity logs and
nested `permission_resolved` require separate evidence. Companion messages
such as `agent_permission_resolved` do not prove that nested stream event.

Run the following inside the worktree through the absolute
`/srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run` launcher,
with slot `wire180` and `PILSNER_OFFLINE=1`. For the Rust build and test,
use `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
The output logs are named `wire-180-*.log` under the SSD evidence directory.
The targeted Rust MCP suite passed all three tests, and the Rust build and all
recorded pinned journeys completed successfully.

```bash
base=/srv/meshify/.meshify-work/build/pilsner
deps=/srv/meshify/.meshify-work/projects/pilsner/apps/workspace
old="$base/upstream/paseo-0.20.1"
current="$base/upstream/paseo"
release="$base/cargo/releasea608/release/pilsner"
work=$(mktemp -d)
cargo fmt --all --check
cargo build --locked -j 6 -p pilsner-cli -p pilsner-terminal-worker
cargo test --locked -j 6 -p pilsner-providers --test mcp_servers
python3 -B tests/wire_residual_journey.py "$CARGO_TARGET_DIR/debug/pilsner" "$deps" "$old" "$current"
python3 -B tests/structured_timeline_journey.py "$CARGO_TARGET_DIR/debug/pilsner" "$work/timeline.json"
node tests/structured_timeline_codec.mjs "$deps" "$old" "$current" "$work/timeline.json"
node apps/workspace/scripts/contract-project-icons.mjs "$release" "$deps" "$old" "$current"
python3 -B tests/workspace_setup_cli_journey.py "$release" "$work/setup.json"
node tests/workspace_setup_residual_codec.mjs "$deps" "$old" "$current" "$work/setup.json"
python3 -B tests/tailscale_cli_journey.py "$release" "$work/tailnet.json"
# Needed only if apps/workspace does not already have its own node_modules.
ln -s "$deps/node_modules" apps/workspace/node_modules
trap 'unlink apps/workspace/node_modules' EXIT
node apps/workspace/scripts/smoke-browser-tunnel.mjs "$release" "$deps" "$old" "$current" "$work/tailnet.json"
```
