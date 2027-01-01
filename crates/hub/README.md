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

To back up a running SQLite Hub, use the online snapshot command and a
private destination directory. Copying only the live database file can
miss committed WAL data.

```sh
pilsner-hub --database /srv/hub/hub.sqlite --backup-to /srv/private/hub-backup.sqlite
pilsner-hub --database /srv/private/hub-restored.sqlite --restore-from /srv/private/hub-backup.sqlite
```

These commands exit without starting Hub or changing the source schema.
Each creates a new standalone file, checks its integrity and foreign keys,
and refuses existing destinations or SQLite sidecars. Start an isolated Hub
against the restored path to apply the current schema migration.

For PostgreSQL use a custom-format dump and restore it into a fresh database.
For example, use private PostgreSQL service entries for the source and
disposable restore target so credentials stay out of the command line:

```sh
(umask 077; pg_dump --dbname=service=hub_source --format=custom --file=/srv/private/hub.dump)
pg_restore --dbname=service=hub_restore --exit-on-error --single-transaction \
  --no-owner --no-privileges /srv/private/hub.dump
```

Keep the bootstrap secret and operator configuration separately. For a
restore drill, leave external integrations and workers disconnected. A
snapshot can contain queued jobs or unsent replies that advanced after
the backup. Reconcile those before reconnecting workers and provider
credentials, and keep only one deployment active for each integration.

All control API calls use `Authorization: Bearer …`. The bootstrap credential
creates organizations via `POST /v1/organizations` (`{id,title}`) and issues
scoped credentials via `POST /v1/organizations/{org}/keys` (`{scopes: [...]}`).
A key can hold `configure`, `dispatch`, `workers`, and `activity` independently.
For public compatibility routes, grant only what each client needs:

| Scope | Public operations |
| --- | --- |
| `projects:read` | List projects in this organization |
| `cli:authorize` | Approve or deny a CLI login for this organization |
| `configuration:validate` | Inspect resources, export triggers and validate configuration |
| `configuration:install` | Install configuration and rotate a webhook secret |
| `runs:dispatch` | Submit and replay manual runs |
| `daemons:enroll` | Issue a one-use token for a new worker |

The existing `configure` key covers validation and installation, and
`dispatch` covers manual runs. These aliases work in one direction: a
public-only scope does not grant access to the native administration API.
One-time key responses are not cached. The stored API, worker and webhook keys
are verifiers, not bearer credentials.

## Rust CLI

For a local Hub, run `pilsner hub login http://127.0.0.1:7880` on Unix.
Open the printed link, compare the code, and enter the organization ID and
an organization approval key. An operator issues that key with
`cli:authorize` and the specific permissions it may delegate. Select only
the permissions this terminal needs. Approvals expire in ten minutes and
can be collected once. A CLI login cannot authorize another login.
The bootstrap token is not an approval key.

For access through a reverse proxy, set `PILSNER_HUB_PUBLIC_ORIGIN` or
`--public-origin` on Hub to the exact external HTTPS origin. Otherwise
the approval link uses the bound loopback address, and starting a login
is unavailable on non-loopback listeners. Clients reject redirects and
approval links to other origins. The pending limit is five per connecting
IP; requests through a reverse proxy share that peer's allowance.

Saved logins are specific to the selected Pilsner home and Hub origin.
`pilsner hub logout` clears the active local login without activating an
older one, disconnecting a worker or revoking a remote key. Revoking the
approval key on Hub also revokes its delegated logins. When a login is
interrupted after approval, start a new one; the first key is not reissued.

Use `pilsner hub logout --disconnect-daemon` to revoke a worker on the
same Hub before clearing the active login. A worker belonging to another
origin is left alone. If revocation fails, both records are kept for retry.
With `--disconnect-daemon --force` the command removes the matching worker
locally without contacting Hub. Revoke that worker separately on the server.

For unattended use and platforms without private login storage, set
`PILSNER_HUB_URL` and `PILSNER_HUB_API_KEY`. Explicit keys take priority
over saved logins. A different `--hub` cannot reuse an environment key
bound to another URL. Most Hub commands run without a local daemon.

Use `pilsner hub --help` or the subcommand help to check the resolution
order. Pilsner has no default Hub URL. With `--json`, read failures as
an `error` object on standard error; its code distinguishes a missing
origin or key, network failure, invalid response and rejected request.
Optional progress appears only in human-readable mode. An interactive
browser approval instruction still goes to standard error when required.

### Guided trigger setup

Start the local daemon, then run `pilsner hub init` from the checkout root
in a terminal. On a fresh home, enter your self-hosted Hub URL and approve
the printed sign-in link. You can also use a saved login or an explicit
Hub URL and key. Setup needs `configuration:validate`; registration and
new execution grants also need `daemons:enroll`.

Registration creates a worker with no workspace access. To continue,
choose an active workspace in this exact directory or confirm creation
of a local workspace. Approve execution separately for that workspace.
All confirmations default to no. Completed steps survive cancellation.
Run the same command again to resume, or use `pilsner hub status` to
inspect the saved worker. A worker with existing grants uses its current
allowlist. Change it explicitly with `pilsner hub permissions`.

Select a configured connection, a ready provider/model and one authorized
user. If the cached catalog advertises modes or model-specific thinking
options, select one or keep the provider default. Explicit settings are
included in the trigger and require separate permission on the connector.
Setup never sends an agent prompt or starts a connector.

If Hub has no recent report for the selected workspace and settings,
setup keeps the choices and offers to retry. In another terminal, run
the [worker command](#worker-enrollment) with the saved workspace grants
and the provider, mode and thinking permissions you intend to allow.
Add `--catalog-only` to publish choices once without claiming queued work.
Return to the wizard and retry validation. Reports expire after one minute.
For normal operation, run the connector continuously without that flag.

For GitHub, the checkout's local origin must match a repository in the
integration catalog. Only a comment by the selected username containing
`@pilsner` matches. Slack uses a member ID and Discord a user ID. The wizard
validates the generated YAML and writes one `.paseo/triggers/*-help.yml`
file, asking before replacing a different local file. Deployment is optional
and defaults to no. It requires `configuration:install` and refuses to replace
a conflicting trigger already on Hub. Use `pilsner hub deploy` after reviewing
an intentional update. The connector must separately allow the chosen provider.

~~~sh
pilsner hub projects
pilsner hub export ./review-triggers
pilsner hub deploy --dry-run
pilsner hub deploy
pilsner hub deploy --project payments --dry-run
pilsner --json hub deploy --project payments
pilsner hub run deploy --project payments --delivery-key check-42
pilsner hub run review -i stage=test --prompt-file review.txt --delivery-key review-42
~~~

Run deploy from the checkout root. Without `--project`, deploy discovers
direct `.yml` files in `.paseo/triggers` and validates the entire batch
before installing each file. This needs both configuration scopes. Each
installation is independent; an error identifies the first unconfirmed
file and how many installs succeeded. With `--project`, deploy reads
the project bundle described below. A dry run only needs validation.

In an interactive terminal, run `pilsner hub run` without a name to choose
an enabled manual trigger. The menu requires `configuration:validate`.
When Hub can list the trigger, the CLI asks for missing required values.
It skips fields with defaults and accepts values supplied through `-i`
or at the beginning of the prompt. Choose by number, or type `q` to
cancel before dispatch. For scripts, a dispatch-only key, or project
workflows, pass the name and all required inputs explicitly. Quiet,
structured and piped commands never prompt. Pilsner Hub checks the revision
you selected before starting the run. If a teammate edited the trigger
while you were answering, review the changes and run the command again.
Older Hub servers without revision metadata cannot perform this check.

For a manual run, use `--expected-version-id` to pin the UUID returned
by deploy. The default actor is `pilsner-cli`; set `--actor` for a named
caller. A retry must use the original delivery key, actor and input.
If the connection drops, the receipt does not match, or Hub reports an
outage, the CLI prints the original delivery key. Retry the same request
with that key. The CLI never repeats the submission automatically. If Hub
rejects invalid inputs, use a new key after correcting them: Hub remembers
the rejection under the original key. Structured errors go to stderr.
Named inputs precede the prompt and cannot contain spaces.
The Hub parses leading declared names and keeps the full text in the prompt.
The first unrecognized name ends parsing. When the CLI can inspect the
trigger, it rejects undeclared input flags before sending. A dispatch-only
credential may prevent this check; the CLI then reports that after acceptance.

`pilsner hub export [directory]` writes YAML exactly as authored, including
disabled standalone triggers. The default directory is `.paseo/triggers`.
It checks all file conflicts before writing and preserves identical files.
Use `--force` only for intentional replacement. Files are staged privately
and published individually. There is no batch rollback after an I/O failure.
Do not edit an export concurrently. Current limits: 512 triggers, 256 KiB
per file and 8 MiB total. An interrupted export can be resumed by rerunning it.

## Triggers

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

For clients using the Paseo Hub 0.12.0 validation contract, send
`POST /api/v1/triggers/validate` with `Content-Type: application/json` and
`{"yaml":"<self-contained trigger YAML>"}`. Use an active Pilsner organization
key with the `configure` scope. Hub derives the organization from the key.
The response is `{"name":"review","valid":true}` on success; errors use
`application/problem+json`. Both include `X-Request-Id`. Validation does not
save a trigger or enqueue a run. The JSON body is limited to 256 KiB and the
YAML string to 128 KiB.

This route validates the Pilsner trigger format shown here, including workspace
targets, agent providers, and supported events and schedules. An explicit
GitHub, Slack, Linear or Discord connection must match a native integration
configured for that provider and organization. An unknown or out-of-scope
connection returns the same 422 error at `on.<event>.connection`. Omitting the
connection still permits normalized event intake. Validation does not contact
providers or resolve external resource catalogs, daemons or prompt partials.
Use `POST /api/v1/triggers/install` with the same authentication and JSON
body to install the trigger. A successful install returns 201 with
`triggerId`, `revisionId`, `name`, `version` and `active`. The revision ID is
stable across restarts. A retry with identical active YAML returns the same
revision without duplicating the audit record. Set `If-Match: "0"` for a
new trigger, or supply the current numeric version to guard an edit. An
unconditional replay of historical YAML returns 409. For a deliberate
rollback, send the current version with the old document.

`GET /api/v1/triggers` exports the caller's active revisions with
`id`, `name`, `enabled`, `format`, and authored `yaml`. It requires the
same organization key and includes disabled triggers. Trigger IDs survive
edits and database restarts; existing triggers receive IDs on the schema
upgrade. Back up the database before upgrading; an older Hub cannot open
the upgraded schema. The export does not include Hub credentials, webhook
secrets, run payloads, or revision history. YAML is returned as authored,
so it can include any text the author put there. Pilsner exports only
`single_run` definitions in its native trigger format.

Results are ordered by trigger name, with 25 per page by default. Set
`limit` from 1 to 50 and follow the response's relative `Link` with
`rel="next"` to continue after the last returned name. Pages reflect the
active revisions at each request; they do not hold a database snapshot.

Use `POST .../dispatch` with `{delivery_key,prompt,actor?,inputs?}` for a manual
run. Use `POST .../webhook` to obtain the trigger's path and bearer secret.
Alternatively, POST `{"triggerId":"<UUID>"}` to
`/api/v1/triggers/webhook-secret` with installation authority. The response
contains `path` and `secret`. Each rotation immediately replaces the old
secret, including for retries. A trigger without an active webhook rule
returns 404.

For the manual run compatibility API, a trusted caller with a
`dispatch` key can send `POST /api/v1/manual-runs` with JSON fields
`projectSlug`, `trigger`, `actor`, `deliveryKey`, `input` and optionally
`expectedVersionId` (the installation's revision UUID). The caller supplies
the actor; the key grants dispatch authority. Use one stable delivery key
per request. The same delivery returns the original receipt, run ID and
current status even after an edit. Changed input with that key conflicts.
The compatibility response reports queued or leased work as running.
For new deliveries a standalone organization trigger wins when names
coincide. Otherwise Hub looks up the installed workflow by `projectSlug`
and `trigger`. Pass the installation's `versionId` as `expectedVersionId`
to prevent running a different revision.

Project bundle validation is a separate dry run at
`POST /api/v1/configurations/validate`. Start Hub with
`--project-grants /absolute/path/to/grants.json` or `PILSNER_HUB_PROJECT_GRANTS`.
The startup-only JSON registry is controlled by the operator:

~~~json
{"version":1,"projects":[{"organization":"acme","projectSlug":"payments","environments":{"runner":{"daemon":"build-server","workspaceId":"ws_0123456789abcdef0123456789abcdef","cwd":"/workspace/payments","providers":["codex"]}}}]}
~~~

Use `GET /api/v1/projects` to list registered projects in the key's
organization, ordered by display name and ID. A grant may add `name`;
otherwise the slug is shown. The UUID derives from the organization and
slug and survives a display name or workspace change. The list contains
no grants, workspace paths or credentials. Removing a grant removes the
project from this directory at the next Hub startup.

Use an organization `configure` credential and a JSON body with
`projectSlug` and `files`, each with `path` and `content`. When
`projectSlug` is omitted, the name in `.paseo/hub.yml` selects an existing
grant. Supply `.paseo/hub.yml` and 1 to 32 direct
`.paseo/workflows/<slug>.yml` files. Each file declares a unique workflow
name, `on: manual.run` and 1 to 16 steps with distinct IDs. Use the declared name for
`hub run`; it may differ from the filename. Files are limited to 128 KiB
each and the entire JSON request to 256 KiB. Environment aliases, daemon,
cwd and each step's provider must match the organization and project grants.

Use a string for a simple prompt. To reuse instructions, save them in
`.paseo/workflows/partials/review/guide.md` and reference them in the step:

~~~yaml
prompt:
  - text: Review the diff.
  - include: partials/review/guide.md
  - text: List the changes you would make.
~~~

`hub deploy` reads only referenced files, without following links. Paths
start with `partials/` and use letters A-Z or a-z, digits, dots, underscores,
hyphens and forward slashes. Avoid hidden names, trailing dots and Windows
device names. Hub joins the blocks with one newline, preserving whitespace
already in each block. An included file is text, not another list of blocks.
The deployed version retains that text until you deploy a change. Use up
to 100 different partial files per project and 1,024 blocks per prompt.
The resolved prompt and final rendered message must each fit in 64 KiB.
The combined limit is 512 KiB per workflow, before and after substitution.

Steps run in declaration order, each with a new agent. For example:

~~~yaml
name: verify
on: manual.run
max_runtime: 20m
steps:
  - id: test
    environment: local
    agent: dev
    max_runtime: 10m
    prompt: Run the tests and save the results in test-results.txt.
  - id: review
    environment: local
    agent: reviewer
    prompt: Inspect test-results.txt and summarize any failures.
~~~

Both steps use the same checkout in this example. Separate environments do
not share files automatically. The second step can start only if the first
succeeds. Hub checks every selected destination before accepting a run and
checks authorization again before advancing. A step timeout fails the
workflow; reaching the overall runtime marks it timed out. Open run details
to see which step is active and which were skipped. Retrying the same
delivery returns the original run, even after a new deployment.

Declare input rules next to `steps` and use them in the prompt or an
included file. For example:

~~~yaml
name: review
on: manual.run
inputs:
  area: {type: string, required: true, choices: [search, maps]}
  limit: {type: number, default: 3}
steps:
  - id: inspect
    environment: local
    agent: reviewer
    prompt: 'Review ${{ paseo.inputs.area }}. Report up to ${{ paseo.inputs.limit }} findings.'
~~~

Run `pilsner hub run review --project atlas --input area=maps` with
the matching project and grants. In an interactive terminal, use
`pilsner hub run --project atlas` to choose from eligible project workflows
and standalone triggers, then fill in missing required answers. Press
`q` at the menu to cancel. The CLI pins the selection to the version it
showed you. On older servers or with a dispatch-only key, name the workflow
and supply the inputs directly. Hub validates the values before creating
a run. A required field cannot also specify a default.

A step can also choose an environment or a complete named agent using
string inputs with explicit lists of choices. For example, if
`dev` and `reviewer` are defined in the project and both are allowed on
`local`, deploy this workflow and use
`pilsner hub run check --project atlas --input agent=reviewer`:

~~~yaml
name: check
on: manual.run
inputs:
  agent: {type: string, default: dev, choices: [dev, reviewer]}
steps:
  - id: inspect
    environment: local
    agent: '${{ paseo.inputs.agent }}'
    prompt: 'Review the test results and list any cases worth repeating.'
~~~

You can compose names with literal text and more than one reference, for
example `runner-${{ paseo.inputs.stage }}-${{ paseo.inputs.region }}`.
Each directly referenced input must be required or have a default, and must provide
at most 16 distinct string choices. Literal text and choices may contain
lowercase ASCII letters, digits, underscores and hyphens. Each expansion
must be a valid, declared name of at most 64 bytes. A selector is limited
to eight references and 1,024 bytes; a step is limited to 256 combinations
across all distinct routing inputs. Repeated references use the same value,
including across the environment and agent fields.

Each selected environment must have a granted workspace ID. Hub validates
every reachable environment and provider pair before installing the
revision. If the operator revokes access, discovery hides the affected
workflow and a run cannot use a revoked route. A retry keeps the original
selection. A step can also select a route from an earlier result: use
`agent: 'review-${{ steps.classify.outputs.area }}'` to choose between
the declared agents `review-search` and `review-maps` in the example below.
Every field in that path must be required. The final field must be a
boolean or a string bounded by `enum` or `const`. All candidate workers
must have polled recently and have the needed workspace grants when the
run starts. Losing a candidate before selection interrupts the run.
Missing results fail the step unless its condition skips it first.

To pass data between steps, declare an object schema on the producer and
use a declared property in a later prompt:

~~~yaml
name: triage
on: manual.run
steps:
  - id: classify
    environment: local
    agent: reviewer
    prompt: Classify the failing tests. Return a JSON object with the affected area.
    output:
      schema:
        type: object
        properties:
          area: {type: string, enum: [search, maps]}
        required: [area]
        additionalProperties: false
  - id: inspect
    environment: local
    agent: dev
    prompt: 'Investigate failing tests in ${{ steps.classify.outputs.area }}.'
~~~

Use a current connector. It sends the completed initial reply to Hub only
for steps that declare an output. Return a JSON object without Markdown or
prose. Schemas are limited to 16 KiB and replies to 64 KiB. Supported types
are object, array, string, integer, number and boolean; specify properties
for every object and items for every array. For Codex, require each property
and set additionalProperties to false on all objects.

A step can reuse local types from a root `definitions` or `$defs` map.
For example, use `route: {$ref: '#/$defs/Area'}` in `properties`, with
`$defs: {Area: {type: string, enum: [search, maps]}}` on the same schema.
Quote YAML references. Use `~0` for a tilde and `~1` for a slash in a key.
References can be chained, including in array items. Only string title
and description annotations may accompany a reference. Hub checks even
unused declarations, rejects cycles, and expands the contract before
checking routing permissions. Both original and expanded schemas must
fit in 16 KiB. External references, patterns, formats and schema
combinators are unavailable.

Hub treats inserted text as data. Nested fields such as
`${{ steps.classify.outputs.owner.team }}` must be declared before use.
A malformed result, missing field or oversized rendered prompt stops the
workflow. Activity shows the step status, never the returned object. Result
data is private to the Hub database and to the jobs that use it.

To run a step only for search failures, add this field to `inspect`:

~~~yaml
    if: "steps.classify.outputs.area == 'search'"
~~~

Quote the condition as a string. Use `!`, `==`, `!=`, `&&`, `||`, `??`
and parentheses with scalar values, named inputs, the prompt, the context
or earlier output fields. For example, `paseo.inputs.review && steps.classify.outputs.area == 'maps'`
checks the area only when the declared review input is truthy. A skipped
step has no outputs: reading one stops the run. If all steps are skipped,
the run succeeds without starting an agent. Hub still checks the configured
workers and their grants at admission.

Define a reusable value at the workflow root to prefer an optional input
over a classification result:

~~~yaml
inputs:
  requested_area: {type: string}
values:
  selected: 'paseo.inputs.requested_area ?? steps.classify.outputs.area'
  needs_search: "values.selected == 'search'"
~~~

In the example above, set `if: 'paseo.inputs.requested_area == null'` on
`classify`. The later step can use `if: 'values.needs_search'` and
`prompt: 'Investigate ${{ values.selected }}.'`. Chained names resolve
against the original request and accepted step results. Inserted text
is never reinterpreted as an expression. Hub rejects cycles and forward
references, including indirect ones. Every declared value must resolve
at completion, including on an all-skipped run.

To route work by the selected area, restrict the optional input above to
`{type: string, choices: [search, maps]}` and declare the corresponding
environments and agents in the project. In the later step use:

~~~yaml
    environment: 'team-${{ values.selected }}'
    agent: 'review-${{ values.selected }}'
~~~

Hub checks `team-search` with `review-search`, and `team-maps` with
`review-maps`. It never treats those names as interchangeable. A selector
may also use the expression directly. Every branch must use finite choices
or booleans, even when an input normally supplies the answer. Prompt text
and context cannot choose a worker. A missing result fails the step if
the fallback reads it. If all choices come from inputs, only the selected
worker must be online when the run starts.

Named agents may set `model`, `mode` and `thinkingOptionId` alongside
`provider`. Each queued job keeps the settings of its installed revision.
For example, this agent requires a connector that allows Codex, the
`review` mode and the `high` thinking option:

~~~yaml
agents:
  reviewer:
    provider: codex
    model: vendor/review
    mode: review
    thinkingOptionId: high
~~~

Use identifiers configured on the execution host. The validation endpoint
checks their format and the provider grant, not the live model catalog.
Other workflow shapes are rejected. The dry run creates no project, revision,
workflow, or run. It is unavailable without a registry.

Send the same bundle to `POST /api/v1/configurations/install` to activate
it. Installation also requires a granted `workspaceId` from the daemon.
An optional step-level `idle_timeout` cannot exceed the step's runtime.
HTTP 201 returns `projectSlug`,
`versionId`, `version` and `active`. The version covers every workflow in
the bundle. Installation publishes all workflows in one transaction.
An invalid file leaves the previous version active. Resubmitting the same
files in any order with the same bindings keeps the active revision.
An edit creates a new revision;
replaying historical files returns 409. Keep the grants file with the
deployment configuration and restart Hub to apply operator changes.

Enroll a worker named `build-server` for the granted workspace in this
example. Start a current connector with that workspace and provider allowed.
It must have polled within the past 60 seconds before a new project run.
Hub pins the job to this worker and rechecks the grant at pickup, lease
renewal and completion. A changed grant interrupts the Hub run and
invalidates its lease. This does not stop a turn already accepted by the
local daemon. Check its status before starting replacement work. The
connector checks the local workspace directory against the pinned absolute
path on each claim and immediately before submission. A mismatched or
missing grant cannot silently redirect a queued job to another directory.
Project workflows do not appear in the standalone trigger export and
cannot be invoked through its generic event or dispatch routes.

Webhook POSTs accept a 32 KiB UTF-8 body and an optional `Idempotency-Key`;
its authentication is separate from the organization controls. A successful
admission returns an original receipt and run IDs on redispatch of the same key.
Editing the trigger does not affect existing runs. Active scheduled work,
including work waiting for a daemon, blocks further ticks; missed time produces
at most one catch-up.

For a calendar schedule, replace `every_seconds` with a recurrence:

```yaml
  schedule.tick:
    recurrence:
      rule: "FREQ=WEEKLY;BYDAY=MO,WE,FR"
      timezone: America/New_York
      start: "2027-01-04T09:00:00"
```

Calendar schedules follow local time across daylight saving transitions.
See [Hub scheduling](../../docs/hub-scheduling.md) for rule examples, supported
fields, timing behavior and upgrade compatibility.

## Integration directory

The read-only `GET /api/v1/configuration-resources` directory includes the
UUID and slug of each unrevoked worker in the organization. It does not
return worker workspaces or credentials. Enrollment does not imply that
a worker is online. The directory rejects results over 10,000 workers
instead of silently truncating them.

To publish integration labels, set `--integration-catalog /path/to/catalog.json`
or `PILSNER_HUB_INTEGRATION_CATALOG`. Use a regular file up to 256 KiB.
Each entry must match a configured native integration's organization,
provider and connection slug. The catalog supplies display metadata only;
it cannot establish a connection or grant authority. For example:

~~~json
{"version":1,"connections":[
  {"organization":"acme","provider":"github","slug":"github","accountLogin":"acme","accountType":"Organization","repositories":["acme/payments"]}
]}
~~~

For Slack supply `teamId` and `teamName`, for Discord `guildId` and
`guildName`, and for Linear `organizationName`. Use the common
`organization`, `provider` and `slug` fields on every entry. Do not add
secrets. Restart Hub to apply changes. Setup clients can request
`GET /api/v1/setup-resources` for GitHub repository labels and the native
team or guild IDs. Both routes require configuration validation authority.
Without a catalog the provider lists are empty.

## Native intake

For native GitHub intake, set `PILSNER_HUB_GITHUB_ORG` and
`PILSNER_HUB_GITHUB_SECRET` and configure the sender at
`POST /integrations/github/events`. In the repository's **Settings > Webhooks**,
choose **Add webhook**, enter the HTTPS endpoint and the matching secret,
and select only the events your triggers use. Both **application/json** and
**application/x-www-form-urlencoded** are supported. Check **Recent Deliveries**
for an accepted ping. A ping creates no run; send a matching event and
check **Activity > Runs** to verify your trigger.

Optional `PILSNER_HUB_GITHUB_CONNECTION`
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

### Private command inboxes

The Hub console can accept **direct** commands from Telegram, WhatsApp
Business Cloud and a self-hosted Signal bridge. Each connection belongs
to one organization. Use a separate secret per endpoint and account.
These are inbound commands only; they do not enable replies, agent chat
tools, attachment downloads or group commands.

Set `PILSNER_HUB_<PROVIDER>_ORG` to the organization slug and optionally
`PILSNER_HUB_<PROVIDER>_CONNECTION` to a connection slug. The default slug
is the lowercase provider name. Set the following additional variables
under the same prefix, then restart Hub:

| Provider | Additional settings | Receiver |
| --- | --- | --- |
| `TELEGRAM` | `BOT_ID` (numeric), `SECRET_TOKEN` (24-256 letters, digits, hyphens or underscores) | Register `POST /integrations/telegram/events` for message updates. Use the same `secret_token` in Telegram's webhook configuration. This is not the bot API token. |
| `WHATSAPP` | `PHONE_NUMBER_ID` (Meta's numeric ID, not the display number), `APP_SECRET`, independent `VERIFY_TOKEN` | Set the callback to `/integrations/whatsapp/events`, verify with GET and subscribe to messages. Hub verifies the POST signature over the original bytes. Redact the GET query in proxy logs. |
| `SIGNAL` | `ACCOUNT_ID` (lowercase account UUID), `SIGNING_SECRET` | The local bridge posts a signed command to `/integrations/signal/events`. This is not a Signal-operated webhook. |

Secrets are 24-1024 bytes unless the table states a lower ceiling. Use
HTTPS and configure them on the server, never in the trigger. For Signal,
pipe the newline-delimited JSON-RPC receive notifications from your
existing signal-cli process into `pilsner-hub --signal-bridge`. Configure
that process with the same `PILSNER_HUB_SIGNAL_ACCOUNT_ID` and
`PILSNER_HUB_SIGNAL_SIGNING_SECRET`, plus
`PILSNER_HUB_SIGNAL_BRIDGE_ACCOUNT` (the exact local signal-cli account,
international number with leading plus or a lowercase UUID) and
`PILSNER_HUB_SIGNAL_BRIDGE_URL` (full endpoint URL). It requires no Hub
administrator credential. Plain HTTP is limited to loopback. The bridge
does not follow redirects or use HTTP proxies. It forwards the mapped
account, sender UUID, timestamp and command, not the raw notification.
Signal encryption terminates at your signal-cli process. The bridge and
Hub handle the command in plaintext.

In **Triggers**, choose **New trigger**, name it, open **Form** and
select a service under **Direct messages**. Check the connection, enter
one to 128 exact sender IDs, and choose the workspace, agent and runtime.
Use numeric Telegram user IDs, WhatsApp numbers with country code and
digits only, or lowercase hyphenated Signal account UUIDs. Wildcards
are refused. Use **New agent**, or continue only for the same sender on
the same connection and receiving account. Include `${{ pilsner.prompt }}`
in the agent prompt to pass the command as untrusted data. Omit it for a
fixed task. Validate and save. Send `/pilsner check the tests` in a direct
conversation. Each matching agent rule can start a run.

For a saved measurement choose **New Research trigger**, fill the target
from Pilsner Schedules and select the service under **Hub signal**. Review
the sender list, connection, worker and saved schedule before publishing.
Use the exact command shown, for example `/pilsner research bench 1` for
revision 1 of `bench`. The reserved word `research` never dispatches an
ordinary agent. Extra arguments and stale revisions cannot select another
target. The worker receives the saved schedule, not message text. The
target host must independently authorize pickup.

Messages must be fresh within five minutes; commands are limited to
16 KiB. Each connection accepts up to 60 new command receipts per minute.
A WhatsApp batch may contain up to 32 messages and commits atomically.
Duplicate delivery retains the original outcome, including a refusal.
See [Activity and recovery](../../docs/hub-events.md) for the data retained.

Linear `issue_entered_scope` runs when a new issue matches the trigger or an
update changes it from outside to inside that trigger's scope. For Linear
events, use provider IDs in `project`, `states`, `assignees`, `labels`, and
`exclude_labels`. `issue_assigned` requires a change to a nonempty assignee.
Hub retains the signed scope facts so an unmatched event can be replayed
against updated filters, without granting permission to reply to Linear.

Signed Discord `/pilsner` attachment options and Slack mention files can
produce private download links in the worker's job claim. Set
`PILSNER_HUB_SLACK_ATTACHMENT_TOKEN` to a bot token that can read files for
the configured Slack connection; Discord CDN downloads need no bot token.
Hub uses its configured public origin for the links. Keep them private.
Links cover only the job and files from its signed event, and work only
while its worker lease and grants are valid. They expire within 15 minutes
of event intake or at the job deadline, whichever comes first. Hub accepts
up to four files per event and at most 8 MiB per file.

On Unix, add `--stage-attachments` to the worker connector to make these
files available to the job. Use an owner-only `--state` directory. The
connector downloads up to four files (8 MiB each, 16 MiB total) within
eight seconds, then gives the agent only the generated local paths. The
files are removed when the connector finishes or stops the job; after an
unclean exit, they are removed when the connector restarts. Files come from
outside the workspace and should be treated as untrusted input.

## Swarm Research transfers

An operator with dispatch authority can reserve a manual Research trigger
for [one Swarm step](../../docs/swarms.md#use-a-hub-research-transfer).
The confirmation uses the saved revision and exact worker, workspace and
schedule. A reservation expires after ten minutes or at the trigger
deadline, whichever is sooner. A worker can hold at most 16 pending offers.

The transfer contains routing IDs, the Hub origin, trigger revision and
expiry. It contains no worker token or lease. Only the registered worker
can claim the offer, once. The host independently checks the schedule and
owner's permissions. The Hub operator can cancel an unused offer. Worker
revocation, a changed grant or replacing the trigger invalidates the offer.
A failed or uncertain claim cannot be reissued by ordinary worker polling.
Check the Research result on the owning host before starting another run.

A paired source may direct a reserved measurement when the destination
owner explicitly enables paired transfers on that one-use schedule. The
destination checks the paired device's current workspace grant and redeems
the reservation itself. Keep and Discard remain on the destination.

## Worker enrollment

On Unix, use a private Pilsner home. Sign in with `pilsner hub login`
and approve the **Enroll Hub workers** permission, or provide an organization
key with `daemons:enroll` through `PILSNER_HUB_API_KEY`. Register the local
home independently of the CLI login:

~~~sh
pilsner hub connect https://hub.example --name build-server \
  --permission hub.execute --allow-workspace ws_example
pilsner hub status
pilsner-hub-connector --saved --pilsner-home /path/to/pilsner-home \
  --state /path/to/connector-state --allow-workspace ws_example --allow-provider codex
~~~

Add `--finish-execution-mcp` to the connector command to complete eligible
project steps through Hub's job-specific MCP endpoint. The connector
negotiates the tool, checks the exact output schema and submits the
completed initial turn's result. The provider gets no Hub credential.
Jobs without this capability still use worker reports. This option does
not install a Hub server in the provider.

Use `--finish-session-mcp` instead to complete eligible project steps
through `/agent-sessions/{sessionId}/mcp`. Hub adds the execution ID to the
step prompt and requires that ID when calling the session's
`finish_execution` tool. The connector holds the bearer and checks the
advertised schema before calling the tool. Each project step has its own
session ID, which stays the same across lease recovery. A replacement claim
invalidates the previous bearer. After completion, only an identical finish
retry can recover the receipt before the job deadline.

Keep the state directory across retries. If the acknowledgement is lost,
follow [Hub recovery](../../docs/recovery.md#unconfirmed-hub-changes).

Use the same home in both commands. Omit both execution options to register
for presence only, then omit both allowlists when starting the connector.
In saved mode, leave `PILSNER_HUB_URL`, `PILSNER_HUB_WORKER_ID` and
`PILSNER_HUB_WORKER_TOKEN` unset. For execution, the workspace set must
match the registration and at least one local provider must be allowed.
Registration does not start the daemon or connector. Status verifies
identity and workspace grants; the last poll time is not a live connection.
The CLI manages a local home only. It rejects remote `--host` selection.

`pilsner hub disconnect` asks the Hub to revoke this worker before removing
the local registration. Retry after an outage. `--force` only clears the local
state. Stop the connector before planned maintenance; if a registration
changes during a run, the connector stops, but an already accepted agent
turn may finish. If status reports `unknown`, inspect the recorded name in
the Hub directory before clearing the local reservation. A revoked name
remains reserved; choose a new name when registering again.

To change execution permission while retaining the worker ID:

~~~sh
pilsner hub permissions list
pilsner hub permissions grant hub.execute --allow-workspace ws_example
pilsner hub permissions revoke hub.execute
~~~

Grant replaces the complete workspace set. Pass one `--allow-workspace` per
workspace and use a `daemons:enroll` login or key from the worker's own
organization. Revoke returns the worker to presence only and requires no
organization key. A change stops the saved connector. Restart it with the
new local allowlists. Removed workspaces lose their outstanding leases.
If the CLI loses the response, repeat the same command to check the stored
revision before retrying. Until then the saved connector cannot poll.

An organization key or explicitly approved CLI login with `daemons:enroll`
can call `POST /api/v1/daemons/enrollment-tokens` without a request body.
The 201 response contains `token` and `expiresAt` (UTC, ten minutes after
issuance). Register the worker with that token as a Bearer credential on
`POST /v1/workers/enroll`, sending JSON such as
`{"name":"build-server","workspaces":["ws_example"]}`. The registration
returns 201 and a separate `{id,token}` pair for the connector. Keep the
pair private. Never pass the issuing key to a connector.

Omit `workspaces` to register for presence only. Otherwise supply up to
100 distinct workspace IDs. Grant enrollment only to operators trusted to
register execution hosts for the organization's workspaces. The connector
must separately allow the workspaces and providers. An enrollment token is
consumed only by a successful registration, so a name conflict can be
corrected. If the registration response is lost, check the worker directory
and revoke the uncollected registration before issuing a replacement.
Revoking the issuer disables unused tokens. Revoke registered workers
separately with `DELETE /v1/organizations/{org}/workers/{id}`.

The existing native administration route with the `workers` scope remains
`POST /v1/organizations/{org}/workers`,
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

Use `run.idle_timeout: 5m` on a single trigger or `idle_timeout: 5m` on a
project step to bound startup and idle periods. The first claim starts
the timer. An active agent can be silent without timing out. While the
agent is idle, only new activity on the current turn refreshes the timer.
Lease renewals, repeating an observation and restarting the connector do
not reset it. The maximum runtime always applies. This requires a current
connector: older workers skip jobs with idle limits. If no compatible
worker is available, the queued job can reach its maximum runtime.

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

For a rule containing `mode: review` and `thinkingOptionId: high` on
Codex, for example, start the connector with `--allow-provider codex`,
`--allow-mode codex=review` and `--allow-thinking codex=high`. Each
setting requires its own exact local grant. Repeat flags for additional
values. Defaults require no extra flags. Generic provider option maps
remain unsupported. A refused job is interrupted without creating an agent.

Use `--launch-contract /path/to/launch.json` to advertise exact choices for
project validation and installation. The JSON object maps workspace IDs to
arrays of allowed configurations:

```json
{"ws_example":[{"provider":"codex","model":"gpt-5.4","mode":"review","thinkingOptionId":"high"}]}
```

These choices must also satisfy the connector's local allowlists. An omitted
model, mode, or thinking option matches an omitted setting. The connector
checks the workspace directory before advertising it and enforces the same
choices before launch. Hub rejects any reachable project choice outside a
fresh contract. To require fresh evidence for every environment, send
`X-Pilsner-Validate-Launch-Contract: 1` with configuration validation or
installation. Without that header, workers that haven't advertised can still
use the existing project grant checks. Reports expire after 60 seconds and
are cleared when Hub restarts. This checks the worker's local policy without
querying an external provider catalog.

Set `run.continuation: same_revision` to reuse the session from the preceding
successful run on the same trigger revision when that daemon reported a provider
session. Runs in this mode wait for their predecessor, and the next turn goes to
the worker that owns the agent. A revision change or unsuccessful predecessor
starts a new session. Reserve these agents for Hub jobs to avoid contention with
manual prompts.

Signed Slack mentions keep the session within the same workspace, channel,
and root thread. Signed Discord commands keep it within the same guild and
verified thread; a channel filter can match the signed parent channel.
New threads use separate sessions. The Slack setting
`PILSNER_HUB_SLACK_BOT_USER_ID` requires an explicit mention of that bot and
removes the mention before checking the prompt filter.

Current differences from Paseo Hub include worker polling, no
legacy bundle/DB import, organization browser login/invitation flows, billing,
or provider-installed Hub MCP servers.

## Completion replies

To send a terminal run status back to the original issue or thread, set
`run.reply: true` in the trigger and pass `--reply-config /path/to/replies.json`
(or set `PILSNER_HUB_REPLY_CONFIG`). Replies contain a terminal status and a run
reference. Prompts, model output, provider errors and interaction tokens are not
sent. Each entry matches the organization, connection slug and provider from
authenticated native ingress. Generic event submissions and manual runs never
create destinations.

```json
[
  {"org":"team","connection":"github","service":"github","endpoint":"https://github-api.example.test","token_env":"HUB_GITHUB_REPLY_TOKEN"},
  {"org":"team","connection":"slack","service":"slack","endpoint":"https://slack-api.example.test/api/chat.postMessage","token_env":"HUB_SLACK_REPLY_TOKEN"},
  {"org":"team","connection":"linear","service":"linear","endpoint":"https://linear-api.example.test/graphql","token_env":"HUB_LINEAR_REPLY_TOKEN"},
  {"org":"team","connection":"discord","service":"discord","endpoint":"https://discord-api.example.test/api/v10","token_env":"HUB_DISCORD_REPLY_TOKEN"}
]
```

Use an operator-approved API endpoint and a dedicated short-scoped credential
for each connection; never put the token in the JSON. GitHub and Discord
entries are API base URLs; Slack and Linear entries are full method URLs.
The sender requires HTTPS except for numeric loopback fixtures, and does not
follow redirects or use environment proxies.

- GitHub posts to the signed issue or pull request number. Pushes have no
  reply destination.
- Slack posts into the existing thread, or into a new thread rooted at the
  initiating mention. It does not post a channel-level reply.
- Linear posts to the issue, and uses the parent comment for comment events.
- Discord only posts into an existing thread explicitly identified by the
  signed interaction. Replies are visible to that thread. Root slash
  commands retain the immediate private acknowledgement; their interaction
  tokens are not stored and those commands have no outbound reply.

The run and its outbox entry are written atomically. Activity exposes
`reply_state` and `reply_attempts`; no target or token is returned there.
The Hub console shows both in the Completion reply column. Expand a status
to see the attempt count and whether Hub can retry. The console requests
`GET /v1/organizations/{org}/activity?summary=true`, which omits worker
output and uses the same `activity` scope.

Activity keeps separate pages for runs and unmatched events. Filter both by
source or time range, runs by exact project slug, workflow or standalone
trigger name, assigned worker and status,
and unmatched events by reason. Select any number of sources or run statuses.
For run statuses, Any failure selects Failed, Timed out and Rejected.
Under **Review filter**, **Needs attention** finds failed, interrupted,
timed-out and rejected work, plus failed or unconfirmed completion replies.
The filter also finds reply problems on successful runs. Select **Review**
for the current run and delivery states. An activity-only key can review
these states; reconciling an unconfirmed reply also requires dispatch access.
Search matches literal text in the visible summary fields and run or receipt
references. Filter changes return the affected list to page one.
Project rows include `project_slug` and use the workflow name from the
revision that actually ran. Use `view=runs&project=payments&trigger=deploy`
to exclude a standalone trigger with the same name.

The URL fragment shares the activity view, source, time range, status, review filter,
reason and sort. It does not include the organization, access key,
worker, project or trigger name, search, page cursor or open record. Opening a
shared link still requires authorized organization access. Back and
Forward restore the shared choices and clear local-only filters.
Pages are ordered newest first, with the immutable row ID breaking ties.

The console uses `GET /v1/organizations/{org}/activity?view=runs` or
`view=unmatched`. These views always omit worker output and return a bounded
page (default 25, maximum 100) plus a nullable `next_cursor`. Pass that
cursor unmodified with the same filters to continue. The original two-list
response, offset and `summary` option still apply when `view` is omitted.
The paged API accepts comma-separated `provider` values and, for runs,
comma-separated `status` values. A row must match one value from each supplied
list and satisfy the other filters. Omit a list to allow all its values.
With `view=runs`, set `needs_attention=true` to apply the review filter before
pagination. It can be combined with the other run filters.
The paged API accepts `q` up to 120 bytes. Runs accept `worker` (an exact
enrolled name) or `daemon` (the corresponding worker UUID). Search never
looks at worker output, prompts, credentials, delivery destinations, or raw events.
Both views accept date sort (`received_at`) with `dir=desc` or `dir=asc`;
runs additionally accept `sort=status` and `sort=duration`. Continue with the
same order. Status is live, so a run that changes status can move between pages.
Duration measures elapsed time since Hub created the run, including time it
spent queued. Completed runs stop at their terminal transition. Duration
pages use the first page's read time for active runs; unavailable durations
sort last in either direction. Run pages and run details expose `duration_ms`.
To inspect a run, choose Review. The panel shows operational metadata and
lets you step through the current page. Back and Forward revisit records in
the current tab while the same filters and credentials are in use. Reloading
or sharing the address never opens a run. The scoped endpoint is
`GET /v1/organizations/{org}/activity/runs/{run}`; it omits prompts, raw events,
worker output and credentials.
A definitive connection failure or rate limit retries with bounded exponential
backoff (six attempts total). For a rate-limited reply, Hub accepts
`Retry-After` as seconds or a GMT HTTP date such as
`Tue, 14 Nov 2023 22:13:35 GMT`. The wait is at least the normal backoff
and at most five minutes. The retry deadline survives a restart.
A timeout, server error, malformed acknowledgement, or interrupted
delivery becomes `uncertain` rather than sending again. Look up the run
reference in the original thread when reconciling an uncertain entry. Hub sends
a stable Idempotency-Key, but does not assume that vendors honor it. There is
no automated reconciliation. In the run details, an operator with activity
and dispatch permissions can record a reply as delivered or queue another
attempt after checking the original thread. The action is recorded in the
audit log. Deliberate retries count toward the existing delivery attempt
limit. Disabled connections leave ready entries in the outbox.

The SQLite fixtures exercise authenticated routing and send only to local
mock receivers. They do not qualify live vendor compatibility or credentials.
The PostgreSQL outbox test requires an isolated local test database:
`cargo test --locked -p pilsner-hub postgres_reply_claim -- --ignored`.

### Workflow notifications

For a fixed Research or Swarm schedule, set **Dispatch notification
connection** when reviewing a new trigger in the console, or set
`run.notify: workflow-receiver` in its YAML. This selects an existing
operator-configured connection slug in the same organization. The trigger
cannot supply an endpoint or credential. Leave the connection blank for
no outbound notification. Manual request review shows the saved connection
before dispatch. Reserving or canceling an unused Research transfer does
not create a notification. The actual host pickup does.

Add an entry like this to the Hub reply configuration:

```json
{"org":"team","connection":"workflow-receiver","service":"notification","endpoint":"https://receiver.example.test/workflow-status","token_env":"HUB_WORKFLOW_NOTIFY_TOKEN"}
```

The receiver must verify the bearer token and deduplicate by
`Idempotency-Key` (the Hub run UUID). Hub posts this JSON once per terminal
dispatch state, using the same key on a retry:

```json
{"event":"workflow.dispatch.terminal","version":1,"run_id":"f2847eb7-a31a-4dee-8f8a-1f659e7d599b","status":"succeeded"}
```

The dispatch status is `succeeded`, `failed`, `interrupted`, or `timed_out`.
Here `succeeded` means the host accepted dispatch. It contains no
workspace, report details, sender, or worker identity. A successful HTTP
response acknowledges delivery; existing outbox retry and manual
reconciliation rules apply. Review delivery under **Completion reply**.
Pending notifications are refused when the published trigger revision is
no longer current or the worker grant is revoked. Revocation cannot retract
a request the receiver has already received.

For 24 hours after accepting a fixed schedule, Hub also accepts a separate
terminal result from the enrolled worker that accepted that exact local run.
The worker re-reads durable local status after restart. The result is
`completed`, `discarded` (Research only), `failed`, or `canceled`; the
first result is immutable. An optional callback sends this second event as
`workflow.run.terminal` with its own stable `Idempotency-Key`. The body
uses the same four fields and omits the worker's local run ID. Activity
shows dispatch and workflow outcome separately. Approval, evaluator detail,
and budget reasons are not sent. A lost acknowledgement leaves the outcome
notification unconfirmed. Find it under **Needs attention**, open its run,
and check the receiver for the **Outcome delivery ID**. An operator with
activity and dispatch access can mark that outcome delivered or queue a
retry, with the same delivery ID. A receiver that does not deduplicate may
process it twice. Hub checks the current attempt, delivery window, and
worker and trigger scope before queuing another send; it never automatically
resends an uncertain delivery. The audit log records the run, delivery ID,
attempt, and operator decision. This does not reconcile the dispatch reply.

To opt in to additional notices, select categories in the fixed schedule
trigger review or set `run.notify_events` to the desired values:
`review_needed`, `budget_exhausted`, and `evaluator_blocked`. The same
`run.notify` connection is required. Hub accepts notices within the same
24-hour window and only for the enrolled worker's exact admitted local run.
Each selected category is recorded once per Hub run and appears with its
delivery state in Activity. Hub skips a queued review notice if it has
already received that run's terminal result.

```json
{"event":"workflow.run.notice","version":1,"run_id":"f2847eb7-a31a-4dee-8f8a-1f659e7d599b","status":"review_needed"}
```

Each notice has its own stable `Idempotency-Key`. The status identifies
the category without exposing the local run ID, evidence, or failure reason.
Hub does not automatically resend a notice when delivery is uncertain.
Open **Activity**, filter to **Needs attention**, and review the run. Check
the receiver for that category's delivery ID and attempt. With activity
and dispatch access, choose **Mark notice delivered** or **Retry notice**
and confirm the exact receipt. A retry preserves the ID; a receiver without
deduplication could process it twice. These decisions affect only that
notice, not the dispatch, workflow outcome or other notices on this run.
Expired or revoked deliveries and obsolete review requests cannot be retried.

The SQLite and isolated PostgreSQL fixtures use the same loopback receiver
journey. Run the database case with a disposable `PILSNER_TEST_POSTGRES_URL`:
`cargo test --locked -p pilsner-hub postgres_fixed_dispatch_notifications -- --ignored`.

## Schedule presets

Open **Schedule presets** above the trigger YAML editor and choose a frequency.
Every minute and every hour run on the next local clock boundary. Choose an
IANA time zone; daily and longer presets also need a local time.
Preview shows up to three future occurrences with local UTC offsets and UTC
times. The same calendar rules used to dispatch a run apply to the preview:
skipped local times do not run, and repeated local times run once.

**Add schedule to draft** is available for a block-style `on:` mapping
without an existing schedule. It inserts `schedule.tick` without rewriting
the rest of the draft. Review the resulting YAML and save normally. When
insertion is unavailable, the panel still shows YAML for manual use. To
change a saved schedule, edit its trigger YAML.

Choose **Custom** to anchor one RRULE to a local date and time. For example,
to run every other Monday at 09:30 in New York for six occurrences, preview:

```json
{
  "preset": "custom",
  "timezone": "America/New_York",
  "start": "2027-01-04T09:30:00",
  "rule": "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO;COUNT=6"
}
```

The start determines which weeks run, even when previewed later. A finite
rule can have fewer than three occurrences left, including none. Omit
the standard preset's separate time, weekday and calendar fields.

The preview endpoint is `POST /v1/organizations/{org}/schedule-presets/preview`
with `configure` access. For `minutely` or `hourly`, supply only `preset`,
`timezone` and the optional draft. For `daily`, `weekdays`, `weekly`,
`monthly` or `yearly`, supply `time` (`HH:MM`), an IANA `timezone`, and `weekday` (for example `monday`)
or a `weekdays` array (for example, `["monday", "friday"]`) for a weekly preset.
Optional `additional_times` lists up to 23 more distinct local times. The
preview keeps the exact HH:MM pairs on each selected day. Optional `draft`
YAML enables a safe insertion preview.
Monthly and yearly presets take one local time and a `calendar` choice:
`{"kind":"day","day":31}` or `{"kind":"last_day"}`. Monthly presets also
accept `{"kind":"weekday","ordinal":-1,"weekday":"friday"}`, where `1`
through `5` select an occurrence and `-1` selects the last. For a yearly
preset, also provide `month` from 1 through 12. Nonexistent dates are skipped:
the 31st does not run in shorter months, and February 29 runs only in leap
years. Dates that can never occur, such as February 30, are rejected.
The endpoint never saves a trigger.

Select an existing trigger and click **Review saved schedule** to see the
active revision without applying the draft. The first entry is the actual
stored tick. An overdue tick is marked, then Hub skips missed slots while
preserving interval alignment. Up to three times are shown. A disabled
trigger, an exhausted calendar and a trigger without a schedule each have
a separate status. The same read-only view is available with `configure`
access via `GET /v1/organizations/{org}/triggers/{name}/schedule`.

## Hub database initialization

New SQLite and PostgreSQL databases initialize directly at schema 32 in
one transaction. Existing versioned databases use the frozen historical
startup steps; unsupported versions and unversioned databases containing
user relations are refused. Schema 32 remains compatible with the previous
schema 32 binary. The PostgreSQL baseline leaves database options, roles,
ownership, and the caller's schema search path to the deployment.

Keep both version 32 baselines and historical steps fixed when adding a
new migration. Add the next step for both fresh and existing databases.
The SQLite test compares the full object catalog. To independently compare
PostgreSQL columns, defaults, constraints, indexes, and sequences, run
`scripts/ci/hub_postgres.py --schema-only` in the guarded offline launcher
with the private fixture engine. It uses two disposable databases from the
cached PostgreSQL image.
