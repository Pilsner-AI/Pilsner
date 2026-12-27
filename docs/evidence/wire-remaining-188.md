# Remaining wire contracts

This evidence uses Rust's `pilsner_client::Client` against a live loopback
daemon and a disposable Codex app-server fixture. The fixture records the
model passed to the native turn. An idle change persists and produces an
informational action reply; a repeat does not emit a notice. A second change
is refused during a running turn and produces a warning. The live and saved
model both stay unchanged after the refusal. The warning does not imply that
the rejected setting was queued for later.

Both pinned session codecs roundtrip those actual Rust requests and replies:
Paseo 0.20.1 (`ccec0727196aa4790a681349656ac01bdd51100e`) and 0.21.3
(`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`). The tests use no account or
external provider.

| Inventory ID | Observation |
| --- | --- |
| `WIRE-B559871C865F` | Live model change, correlated `info` response, native turn uses the new model, and both pins preserve the notice. |
| `WIRE-AF4339250E12` | Running turn, correlated `warning` refusal, saved model unchanged, and both pins preserve the notice. |
| `WIRE-20F38D9DA502`, `WIRE-B2EBBAF15CB5` | The standalone `send_agent_message` and `agent_list` declarations parse, but neither pin accepts them in its session union. The correlated send and fetch APIs are separate. |
| `WIRE-16C416DA3744`, `WIRE-65825A0935A4`, `WIRE-D29AA9D3B0B3` | `artifact`, `assistant_chunk` and `agent_status` occur in both outbound codecs. The audit found no corresponding runtime producer in Rust or the two pinned upstream server source trees. No producer or live frame was fabricated. |
| `WIRE-AFC5ADA01E5F`, `WIRE-DBCF9E0585B7`, `WIRE-3AEAF968323F` | `agent`, `workspace` and `screen` parse inside `plugin.notification.payload.open` in both pins. Neither pin accepts them as top-level messages; the actual upstream producer is the plugin notification sender. |

The membership checks are a schema audit and do not advance a runtime
row. The pinned source search checked exact message discriminator literals
and named message types under `packages/server/src`; policy references
to the names are not emissions.

Run these with `PILSNER_OFFLINE=1` from the worktree under the absolute
workstation launcher, slot `wire180`. For the Rust test use
`CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.

```bash
base=/srv/meshify/.meshify-work/build/pilsner
deps=/srv/meshify/.meshify-work/projects/pilsner/apps/workspace
PILSNER_PROVIDER_NOTICE_CAPTURE="$base/evidence/wire-188-provider-action-frames.json" \
  cargo test --locked -p pilsner-daemon --test provider_action_notices
node tests/wire_remaining_codec.mjs "$deps" "$base/upstream/paseo-0.20.1" \
  "$base/upstream/paseo" "$base/evidence/wire-188-provider-action-frames.json"
```

Logs: `wire-188-provider-action-rust.log`,
`wire-188-provider-action-codecs.log`, and `wire-188-membership.log`.

## Integrated compatibility checks

`tests/agent_resume_codec.mjs` additionally takes a real resumed agent snapshot
from the Rust daemon through both pins. Each frozen codec parsed the four
artifact variants, a multiline assistant chunk and the agent status. Both
Pilsner client decoders (strict and lean) read each fixture and the original
codec recovered the complete message after JSON serialization. The two
detached declarations roundtripped via their standalone schemas, including
the resumed snapshot in the agent list. Both frozen and current session
validators rejected them as envelopes. This is codec compatibility only.

Run `python3 -B tests/agent_resume_journey.py BINARY --sdk apps/workspace OLD CURRENT`
with the compiled SDK and frozen checkouts. Both revisions passed in
`wire-compatibility-198.log`. The integrated Rust notice and active-mode
authority suites and both pinned notice decoders passed in `actions-198.log`.
