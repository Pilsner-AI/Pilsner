# Ordinary Hub trigger native controls

The scoped journey runs the actual Hub, connector, daemon, and CLI on loopback
with synthetic native provider processes and fresh state. Run it in the
offline development slot:

```bash
cargo build --locked -p pilsner-cli -p pilsner-hub -p pilsner-hub-connector -j 6
python3 -B tests/hub_trigger_native_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```

The approval fixtures check that the Hub rejects options without an exact
local connector grant. With the grant, each fixture observes the native
policy on the first turn and again when reusing the same agent:

| Adapter | Native observation |
| --- | --- |
| Codex | Approval and sandbox policy on thread creation or resume and on turn start, with web search disabled. |
| Claude | Exact denied tool list and sandbox settings in its process arguments. |
| OpenCode | An exact permission override with default deny and the permitted read tools. |
| Pi and OMP | A native `steer` follows the original prompt; no second provider turn starts. Both jobs use the original turn, agent, and deadline. |
| Pi rejection | A definite rejection interrupts only the child job, and no message starts a later provider turn. |

No migration is required. An ambiguous native steer stays held and is never
redelivered by the connector. Unsupported adapter capabilities, broader
native settings, and general-purpose provider configuration are outside
this qualification. These fixtures do not exercise real hosted providers.
