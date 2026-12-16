# Pilsner provider catalog

Construct a catalog once with `Catalog::new(CatalogConfig)` and share it
between callers. `snapshot(&context, request_id)` resolves installed
commands and returns cached results without executing anything.
`refresh(&context, request_id).await` runs the configured probes and
returns the same Paseo v0.21.3 provider snapshot payload.
`ProviderSnapshot::message()` adds the response type; the caller adds
the outer session envelope if needed.

`DiscoveryContext::new(absolute_cwd, search_path)` starts with an empty
child environment. Supply only the environment a discovery child requires.
The library uses a single refresh deadline (at most 30 seconds), caps
concurrency at four children, and bounds output bytes, frames, and
pagination. It discards provider stderr. A failed refresh retains the
last successful catalog for that profile, directory, path and environment
within the process, together with a short error and the old success time.
Operator configuration controls which profiles and workspace paths can be
probed. Probes are subprocesses, not a security sandbox.

- Codex uses the app-server `initialize` and paginated `model/list`
  messages, including model labels, defaults and reasoning choices.
- Pi and Oh My Pi use their `get_available_models` RPC and no-session
  flags.
- Muse Code uses its native MSP protocol. Add `"muse": {"probe": true}`
  to the host's `providers` object to opt in to model discovery. An explicit
  `"adapter": "muse"` works for named profiles. The command defaults to
  `muse`; arguments precede `serve --sandbox-network proxy-only`. No
  workspace trust or sandbox disable flag is added. Discovery checks the
  pinned schema fingerprint and asks for models without starting a session.
  Text and image turns support `onRequest` (default), `promptUnmatched` and
  `denyUnmatched`. Use `pilsner permit ls` to review an action, then
  `pilsner permit allow AGENT REQUEST` or `pilsner permit deny AGENT REQUEST`.
  Each decision applies to one stage only; the provider must acknowledge
  the command and confirm the resolution or next stage. Full access,
  child approvals, steering and interactive questions are unavailable.
- OpenCode reads model-specific thinking variants from `models --verbose`.
  Plain `models` remains available when verbose inventory fails or times out.
  Only models with selectable variants offer a Default choice, which leaves
  variant selection to OpenCode.
- ACP uses `initialize` and a temporary `session/new` with no prompt
  or MCP servers. It maps advertised models and modes including grouped
  select options. ACP discovery is explicitly enabled per profile, since
  third-party implementations may persist or bill for creating a session.
- Claude models are configured; this crate does not invoke the Agent SDK
  or run Claude's model control exchange. Terminal helpers, provider-specific
  ACP extensions, and native mode changes without configured CLI flags are
  outside the catalog contract.

`Catalog::launch(provider_id, cwd, prompt, &LaunchOptions)` builds a
`pilsner_providers::LaunchRequest` with the configured adapter, executable,
arguments, environment, canonical configured model aliases, and mode
arguments. Consuming code should keep the public provider profile ID
separate from the returned adapter enum. Launch behavior and approval
enforcement remain the responsibility of the launch adapter; a discovered
name is not authority to change agent permissions.

OpenCode validates a nondefault thinking choice against the selected
`provider/model` using a fresh, bounded inventory before sending the prompt.
The inventory uses the profile's base and probe arguments; the run uses
its base and mode arguments. An explicit or profile-default model is
required to verify a variant, including on resume. Default and cleared
choices send no variant flag and do not require the inventory check.

Goose and Hermes use `goose acp` and `hermes acp` when configured by
adapter name. With probing enabled, Goose lists configured providers as
`provider/model`. Only the first slash selects the provider; the rest
belongs to the model ID. A rejected provider choice stops the turn before
submission. Hermes prefers the peer's edit policy and maps older saved
modes only when the original mode is absent and its replacement exists.

For a Hoplite profile, set `"adapter": "hoplite"` in the daemon's
`providers` object. Its default command is `hoplite acp`. Even when
`probe` is enabled, model and command discovery require an active
workspace. A registered project on its own is insufficient. Catalog
callers should set `workspace_scoped` only after checking membership.
Provisioning progress appears on one timeline item for each run.

For Antigravity, `"adapter": "antigravity"` defaults to `agy acp`.
A probe selects each advertised model in a temporary session to read its
own thinking settings. A failed readback cannot replace a good catalog.
Built-in slash commands and skills are listed separately. If a turn ends
with an executor diagnostic, Pilsner marks it failed without recording the
diagnostic in the timeline. See the [usage guide](../usage/README.md) for
manual subscription refresh.

An owner can specify `"acpBooleanOptions": {"fast": true}` on an ACP
profile if the peer advertises that exact boolean setting. This is an
example ID, not a built-in option. At most 16 settings are allowed.
Before prompting, the runtime verifies each setting is present once and
checks the returned values after changes. It also rechecks the final set
after model and mode selection. Neither provider snapshots nor per-agent
updates expose an override for these host settings.

For example:

```json
{
  "profiles": {
    "managed-acp": {
      "adapter": "acp",
      "command": "/opt/pilsner-agents/example",
      "args": ["acp"],
      "probe": true,
      "defaultModel": "quick",
      "models": [{"id": "model-1", "label": "Local model", "aliases": ["quick"]}],
      "modes": [{"id": "plan", "label": "Plan", "args": ["--mode", "plan"]}]
    }
  }
}
```

`acp_templates()` loads command data adapted from the Apache-2.0 Paseo
v0.21.3 `packages/app/src/data/acp-provider-catalog.ts` and its built-in
Copilot ACP provider, pinned in [upstream.md](../../docs/upstream.md).
A template may name a package runner such as `npx` or `uvx`; templates
are recommendations only and the library never installs or launches them
without an explicit profile and caller action.

The tests use isolated Python subprocess fixtures for the Codex app-server,
ACP, Pi and OpenCode formats, successful and timed-out discovery and
oversized-output refusal. They do not use existing agents or credentials.
