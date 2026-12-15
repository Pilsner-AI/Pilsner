# Pilsner Hub

Run the self-hosted service with a dedicated SQLite database and secret:

```sh
export PILSNER_HUB_BOOTSTRAP_TOKEN='replace-with-an-operator-generated-random-secret'
cargo run -p pilsner-hub -- --database /path/to/hub.sqlite
```

Open http://127.0.0.1:7880. The console creates an organization and validates,
saves, and lists triggers, rotates webhook keys, and shows run activity.
The loopback bind is the default. Use HTTPS at a trusted reverse proxy for
remote workers and webhooks. Store this database in an access-restricted directory:
it holds submitted event content, prompts, and run outputs. Use SQLite-aware
backups for the live WAL database. There is no managed service or default
external integration.

All control API calls use `Authorization: Bearer …`. The bootstrap credential
creates organizations via `POST /v1/organizations` (`{id,title}`) and issues
scoped credentials via `POST /v1/organizations/{org}/keys` (`{scopes: [...]}`).
A key can hold `configure`, `dispatch`, `workers`, and `activity` independently.
One-time key responses are not cached. The stored API, worker and webhook keys
are verifiers, not bearer credentials.

Save a single run trigger with `PUT /v1/organizations/{org}/triggers/{name}`
and YAML in the body. Send `If-Match: 0` for an expected new trigger, or the
prior revision for a concurrency guard. `POST .../validate` checks YAML without
writing. Example:

```yaml
name: review
on:
  manual.run: {}
  webhook.received: {}
  schedule.tick:
    every_seconds: 86400
run:
  target:
    workspace: repo-main
  agent:
    provider: codex
  prompt: Review this workspace and report the result.
  max_runtime: 20m
```

Use `POST .../dispatch` with `{delivery_key,prompt,actor?,inputs?}` for a manual
run. Use `POST .../webhook` to obtain the trigger's path and bearer secret.
Webhook POSTs accept a 32 KiB UTF-8 body and an optional `Idempotency-Key`;
its authentication is separate from the organization controls. A successful
admission returns an original receipt and run IDs on redispatch of the same key.
Editing the trigger does not affect existing runs. Active scheduled work,
including work waiting for a daemon, blocks further ticks; missed time produces
at most one catch-up.

For native GitHub intake, set `PILSNER_HUB_GITHUB_ORG` and
`PILSNER_HUB_GITHUB_SECRET` and configure the sender at
`POST /integrations/github/events`. Optional `PILSNER_HUB_GITHUB_CONNECTION`
specifies the rule connection slug (default `github`). The signed body and
delivery are checked before mapping issues, PRs, comments, labels, and pushes.
Slack, Discord, and Linear can enter through the authenticated normalized
`POST /v1/organizations/{org}/events` endpoint with `{delivery_key,event}`.
This does not provide their native bot/OAuth or reply tools.

Enroll a daemon with `POST /v1/organizations/{org}/workers`,
`{name,workspaces:[…]}`. The returned worker ID and token are unique to that
organization and the explicit workspace grant. The daemon polls
`POST /v1/workers/{id}/claim` with its bearer token, receiving `{job:null}` or
a job containing `run_id`, `lease_token`, `workspace`, `agent`, `prompt`,
`deadline_ms`, and `attempt`. Renew a lease or complete the job using
`POST /v1/workers/{id}/runs/{run_id}` and
`{lease_token,status:"running"|"succeeded"|"failed"|"interrupted",output?}`.

A job may be recovered by its original daemon after a lease expires, with an
incremented attempt and a different lease token. The daemon must use the stable
run ID to recover the local process and avoid repeating prompts whose delivery
status is uncertain. A worker never gets another daemon's previously claimed
work. The hard deadline bounds the offline queue and active runs.

Current differences from Paseo Hub: interval schedules, worker polling, no
legacy bundle/DB import, and no provider session continuation, organization
browser login/invitation flows, billing, or scoped MCP tools. The baseline
is a standalone service; corresponding daemon worker integration is separate.
