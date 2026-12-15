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

For PostgreSQL, use a dedicated database and role with permission to create the
initial Hub tables. Set `PILSNER_HUB_POSTGRES_URL` through the service's secret
configuration, then run `cargo run -p pilsner-hub` without `--database` or
`PILSNER_HUB_DATABASE`. The connection string can be a PostgreSQL URL or use
PostgreSQL keyword syntax, for example:

```text
host=db.example.org dbname=pilsner_hub user=pilsner_hub sslmode=require
```

For a remote TCP database use `sslmode=require` and a server certificate
trusted by the host. TCP numeric loopback and Unix sockets can use local
authentication. Hub initializes the schema on first start; use PostgreSQL's
backup tools for this database. SQLite and PostgreSQL are separate storage
options; switching does not copy data.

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

For a calendar schedule, replace `every_seconds` with an RFC 5545 recurrence,
an IANA time zone, and a local start:

```yaml
  schedule.tick:
    rrule: "FREQ=WEEKLY;BYDAY=MO,WE,FR"
    timezone: America/New_York
    start: "20270104T090000"
```

Calendar schedules support daily through yearly rules with one clock time per
day, including `COUNT` or UTC `UNTIL`. The clock time follows daylight saving
time: nonexistent local times are skipped, and duplicated local times run once
at the first occurrence. Expansion is bounded to 60,000 candidate dates.

For native GitHub intake, set `PILSNER_HUB_GITHUB_ORG` and
`PILSNER_HUB_GITHUB_SECRET` and configure the sender at
`POST /integrations/github/events`. Optional `PILSNER_HUB_GITHUB_CONNECTION`
specifies the rule connection slug (default `github`). The signed body and
delivery are checked before mapping issues, PRs, comments, labels, and pushes.
Hub also accepts signed native requests from these providers:

| Provider | Endpoint | Environment settings | Events |
| --- | --- | --- | --- |
| Slack | `/integrations/slack/events` | `PILSNER_HUB_SLACK_ORG`, `PILSNER_HUB_SLACK_SIGNING_SECRET` | URL verification and `app_mention` |
| Linear | `/integrations/linear/events` | `PILSNER_HUB_LINEAR_ORG`, `PILSNER_HUB_LINEAR_SIGNING_SECRET` | New comments, issue assignment, and team/project/state changes |
| Discord | `/integrations/discord/interactions` | `PILSNER_HUB_DISCORD_ORG`, `PILSNER_HUB_DISCORD_PUBLIC_KEY` | Ping and the `/pilsner` application command with a string `prompt`, mapped to `discord.mention` |

Configure `PILSNER_HUB_<PROVIDER>_CONNECTION` to use a custom rule connection
slug. These providers require a signed timestamp within five minutes. The
authenticated normalized `POST /v1/organizations/{org}/events` endpoint also
accepts `{delivery_key,event}`. Native ingress does not set up OAuth, register
provider apps, subscribe to Discord Gateway mentions, or send run results.

Enroll a daemon with `POST /v1/organizations/{org}/workers`,
`{name,workspaces:[…]}`. The returned worker ID and token are unique to that
organization and the explicit workspace grant. The daemon polls
`POST /v1/workers/{id}/claim` with its bearer token, receiving `{job:null}` or
a job containing `run_id`, `lease_token`, `workspace`, `agent`, `prompt`,
`deadline_ms`, `attempt`, and an optional continuation `agent_id`. Renew a lease or complete the job using
`POST /v1/workers/{id}/runs/{run_id}` and
`{lease_token,status:"running"|"succeeded"|"failed"|"interrupted",output?,agent_id?,session_available?}`.

A job may be recovered by its original daemon after a lease expires, with an
incremented attempt and a different lease token. The daemon must use the stable
run ID to recover the local process and avoid repeating prompts whose delivery
status is uncertain. A worker never gets another daemon's previously claimed
work. The hard deadline bounds the offline queue and active runs.

Launch the standalone connector alongside an existing local daemon:

```sh
export PILSNER_HUB_WORKER_TOKEN='worker token from enrollment'
cargo run -p pilsner-hub-connector -- --hub http://127.0.0.1:7880 \
  --worker WORKER_ID --pilsner-home /path/to/pilsner-home --state /path/to/connector-state \
  --allow-workspace WORKSPACE_ID --allow-provider codex
```

Pass additional `--allow-workspace` and `--allow-provider` flags to grant other local
targets. Hub enrollment and the local allowlists must both grant the job's
target, and the workspace must be active in the daemon. Keep the connector state
directory private and dedicated to this worker. The journal and daemon use the
Hub run ID to recover a lost dispatch response; the connector reports status
without uploading transcripts. Hub deadlines terminate its own run record; they
do not force-stop a daemon agent.

Set `run.continuation: same_revision` to reuse the session from the preceding
successful run on the same trigger revision when that daemon reported a provider
session. Runs in this mode wait for their predecessor, and the next turn goes to
the worker that owns the agent. A revision change or unsuccessful predecessor
starts a new session. Reserve these agents for Hub jobs to avoid contention with
manual prompts.

Current differences from Paseo Hub include worker polling, no
legacy bundle/DB import, organization browser login/invitation flows, billing,
or scoped MCP tools.
