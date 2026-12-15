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
  flags. OpenCode uses its `models` inventory command.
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

The tests use isolated Python subprocess fixtures for the real Codex
app-server, ACP and Pi request formats, successful and timed-out discovery
and oversized-output refusal. They do not use existing agents or
credentials.
