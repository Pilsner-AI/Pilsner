# Pilsner usage sources

Use `pilsner usage` or `pilsner usage ls` to list account reports.
`--agent AGENT_ID` selects the accounts for one agent, not token
consumption. `pilsner usage inspect REPORT_ID --refresh` refreshes that
exact report. The report ID is opaque and cannot be combined with
`--agent`. Use `--quiet` to list IDs or `--json` for structured output.
The older `pilsner provider usage` command retains its original response.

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

Host accounts can add `"models": ["vendor/model", "vendor/second-model"]`
to link the report only to launch profiles for those exact model IDs.
An account's `provider` selects the exact Pilsner provider ID and defaults to
its source ID. Set it explicitly when the usage source and launch provider
differ. Model matching is case sensitive and uses the configured model ID
after resolving local aliases and the provider's configured default. If the
provider is disabled or unknown, or the model is unknown without probing,
only accounts that omit `models` can match.
Model selectors must contain 1 to 32 distinct IDs and cannot be combined with
`agentId`. Use distinct account keys for separate quotas, even if their model
lists do not overlap. Host usage lists still show configured host accounts.

Each account specifies exactly one input:

- `native` reads only the explicitly named `PILSNER_USAGE_*` environment
  variable from the host process. Put a credential in that environment
  variable, never in the JSON file. For a Codex subscription, use
  `"source":"codex"` and `"native":{"tokenEnv":"PILSNER_USAGE_CODEX_DEV"}`
  without a meter. Set that variable to the subscription bearer token on
  the host. This reads quota windows and balances from the fixed ChatGPT
  endpoint. Pilsner does not select an account, discover a login or renew
  this token. Set `"manual":true` to fetch only on explicit refresh.
  OpenRouter supports `key` (default) and
  `credits` for the usage and account credit APIs respectively. MiniMax
  supports `global` (default) and `china` for its coding plan API. OpenCode
  Go accepts a Go workspace key and does not take a meter. It uses the
  Console's fractional usage when available, falling back to the Go
  usage report after an unusable response or a three-second deadline.
  OpenRouter account credits and key spend use distinct response shapes.
  MiniMax counts measure consumption; explicit remaining percentages take
  precedence. Grok reads
  the credit report with the configured host token; omit `meter`. Kimi
  accepts a Kimi Code bearer token and reads coding quota windows from
  `api.kimi.com` by default, or `api.kimi.ai` with `"meter": "global"`.
  Set the token in the named variable for the corresponding deployment.
  Unlike Paseo, Pilsner does not discover Kimi environment variables or
  CLI login files. The Kimi CLI or account owner continues to manage the
  credential; Pilsner never renews it. Cursor accepts a bearer token
  through an explicitly named variable such as `PILSNER_USAGE_CURSOR_DEV`.
  Use `"source":"cursor"` without a meter. Its dashboard API reports
  plan and model-group percentages or, for spend-only plans, a USD balance.
  Pilsner does not read the Cursor profile or refresh the token.
  Copilot uses a separate named variable such as `PILSNER_USAGE_COPILOT_DEV`
  with `"source":"copilot"` and no meter. It reads the GitHub premium
  request quota; an unlimited plan has no percentage window. It never
  falls back to GitHub CLI credentials or general GitHub variables.
  Z.ai accepts a coding plan API key
  and does not take a meter. Its subscription endpoint
  reports the plan, status, and validity information; it does not return
  usage percentages, balances, or reset windows. The client uses fixed
  HTTPS endpoints with a timeout and a response size limit.
- `fixture` takes a credential-free JSON response or export. Supported
  sources are `codex`, `claude`, `copilot`, `omp`, `amp`, `cursor`,
  `grok`, `kimi`, `minimax`, `zai`, `openrouter-host`, and
  `opencode-go`, `muse`, and `antigravity`. Codex and Claude fixtures
  represent subscription quota windows. Claude merges legacy and model or surface weekly quotas per
  measurement. Extra usage adds a USD balance when reported, and provides a
  monthly summary window only when the payload has no rolling quota windows.
  Copilot fixtures include premium request quotas. OMP and Amp take
  individual report snapshots with a `limits` array, or an envelope with one
  applicable report. Period windows take precedence over balance-only
  summaries, with tier labels where supplied. Amp also understands a `credits` balance with numeric
  `used`, `remaining`, or `limit`. Kimi fixtures derive labels from explicit
  durations, including nested detail fields; 300 minutes becomes a 5-hour
  limit. Missing or unknown periods keep a generic name. Muse accepts an
  MSP `usage/read` response with `usage`, including its tier, observation
  time, current window, and weekly quota. Antigravity accepts the JSON
  export of `/usage`, including group windows and disabled quotas.
  The fixture input never makes a request.
- `cli` runs an explicitly configured Antigravity executable on Unix:

  ```json
  {
    "source": "antigravity",
    "key": "subscription",
    "manual": true,
    "cli": { "executable": "/absolute/path/to/agy" }
  }
  ```

  Omit `agentId`. The host user must own the private host home (mode
  `0700`) and usage configuration (mode `0600`, with no hard links).
  The `data` directory must be a regular directory owned by that user
  and writable only by the owner. Use a trusted executable owned by
  that user or root and writable only by its owner.
  `pilsner usage inspect antigravity:subscription --refresh` runs the fixed
  command `agy -p /usage --output-format json`. Lists, broad refreshes,
  and profile checks only show the cached result or an unfetched report.
  Pilsner runs the executable with the private host home as its working
  directory and `HOME`, with no inherited environment or interactive input.
  Provision the CLI's sign-in separately for that home. The command has an
  18-second timeout and a 1 MiB stdout limit.

Automatic accounts refresh when listed after five minutes (fifteen for Claude).
Set `manual` to fetch only on Refresh. Failed fetches expose a diagnostic and
keep the previous successful report when one exists. An eligible explicit
refresh bypasses the cache. Results are held in memory.

The crate implements the modern v0.21.3 report updates and terminal response
and the legacy provider list. Provider contracts were compared against the
Paseo v0.21.3 source; this implementation is first-party Rust. Synthetic
fixtures validate parsing and wire behavior without a live vendor account.
