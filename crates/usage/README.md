# Pilsner usage sources

The host reads `data/usage-sources.json` in its selected Pilsner home. With no
file there are no configured reports. No provider login files, keychains, CLI
commands, plugin packages, or session environment variables are discovered.

```json
{
  "version": 1,
  "accounts": [
    {
      "source": "openrouter-host",
      "key": "development-spend",
      "label": "Development",
      "manual": true,
      "native": {
        "meter": "key",
        "tokenEnv": "PILSNER_USAGE_OPENROUTER_DEV"
      }
    },
    {
      "source": "codex",
      "key": "fixture-one",
      "agentId": "agt_example",
      "provider": "codex",
      "fixture": {
        "rate_limit": {
          "primary_window": {
            "used_percent": 23,
            "limit_window_seconds": 18000
          }
        }
      }
    }
  ]
}
```

Use a stable account key without personal information. Each entry belongs either
to the host list (omit `agentId`) or to one exact agent ID. An optional
`provider` on an agent entry further restricts the match. Report IDs are
`source:key`; entries with the same report ID in separate scopes are cached
separately. `label` and `planLabel` are optional display overrides.

Each account specifies exactly one input:

- `native` reads only the explicitly named `PILSNER_USAGE_*` environment
  variable from the host process. Put a credential in that environment
  variable, never in the JSON file. OpenRouter supports `key` (default) and
  `credits` for the usage and account credit APIs respectively. MiniMax
  supports `global` (default) and `china` for its coding plan API. OpenCode
  Go accepts a Go workspace key and does not take a meter. The client uses
  fixed HTTPS endpoints with a timeout and a response size limit.
- `fixture` takes a credential-free JSON response or export. Supported
  sources are `codex`, `claude`, `copilot`, `omp`, `amp`, `cursor`,
  `grok`, `kimi`, `minimax`, `zai`, `openrouter-host`, and
  `opencode-go`. Codex and Claude fixtures represent subscription quota
  windows; Copilot fixtures include premium request quotas. OMP and Amp take
  individual report snapshots with a `limits` array, or an envelope with one
  applicable report. Amp also understands a `credits` balance with numeric
  `used`, `remaining`, or `limit`. The fixture input never makes a request.

Automatic accounts refresh when listed after five minutes (fifteen for Claude).
Set `manual` to fetch only on Refresh. Failed fetches expose a diagnostic and
keep the previous successful report when one exists. An explicit Refresh
bypasses the cache. Results are held in memory.

The crate implements the modern v0.21.3 report updates and terminal response
and the legacy provider list. Provider contracts were compared against the
Paseo v0.21.3 source; this implementation is first-party Rust. Synthetic
fixtures validate parsing and wire behavior without a live vendor account.
