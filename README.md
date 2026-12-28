# Pilsner

<p align="center">
  <img src="docs/images/pilsner-logo-horizontal-duo.svg" width="320" alt="Pilsner" />
</p>

<p align="center"><strong>A Rust-first workspace for coding agents.</strong><br />
Run agents on your machines, give every task a real Git workspace, and keep the
whole team in one recoverable timeline.</p>

<p align="center">
  <a href="https://pilsner.app">Website</a> ·
  <a href="https://pilsner.app/docs">Docs</a> ·
  <a href="https://pilsner.app/download">Downloads</a> ·
  <a href="https://github.com/Pilsner-AI/Pilsner-Open-Open/releases">Releases</a>
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/engine-Rust--first-b7410e?logo=rust&logoColor=white" alt="Rust-first engine" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/FSL--1.1--ALv2-c9922e" alt="FSL 1.1 ALv2 license" /></a>
  <a href="https://pilsner.app/self-hosting"><img src="https://img.shields.io/badge/deployment-self--hosted-2f6f62" alt="Self-hosted deployment" /></a>
</p>

![Pilsner workspace: agents, changes and terminal in one view](docs/images/product-home.png)

Pilsner is a self-hosted development environment for running, coordinating and
supervising coding agents across desktop, browser, mobile and CLI clients. The
daemon, persistence, provider supervision, PTY worker, Hub, scheduler, relay,
migration tools and shared client engine are Rust. The client layer uses React
Native, Expo and Electron where platform presentation is the right tool.

> **Current public release:** `0.2.0-beta.3`. Download it from the public
> [release page](https://github.com/Pilsner-AI/Pilsner-Open-Open/releases/tag/v0.2.0-beta.3).
> Enterprise capabilities unlock in the same product with a valid license.

## Why Pilsner

- **Your machines, your subscriptions.** Providers run where you install them;
  Pilsner does not proxy model traffic or require vendor hosting.
- **Workspaces with receipts.** Each prompt, worktree, terminal and recovery
  operation has durable state and a replay-safe identity.
- **Parallel by default.** Keep agents in separate Git worktrees, compare their
  changes, and archive or restore completed work without losing context.
- **Remote without surrendering execution.** Use direct, SSH, VPN or a
  self-hosted relay connection while the host remains authoritative.
- **Automation you operate.** Hub triggers, schedules and integrations run on
  infrastructure you control.

## Navigate the project

| If you want to... | Start here |
| --- | --- |
| Run a local host | [`pilsner onboard`](#start-locally) |
| Import another agent harness | [Importing sessions](docs/imports.md) |
| Build the browser client | [Browser setup](#browser) |
| Deploy Hub or the relay | [Hub](crates/hub/README.md) · [Relay](crates/relay/README.md) |
| Understand the wire and recovery model | [Architecture](docs/architecture.md) · [Recovery](docs/recovery.md) |
| Review licensing | [LICENSE](LICENSE) · [NOTICE](NOTICE) |

## See It

The web client keeps the agent timeline, Git changes and terminal close enough
to review a task without switching tools:

![Pilsner desktop workspace](docs/images/codex-plan-review.png)

On a narrow screen the same workspace becomes a focused control surface:

![Pilsner mobile workspace](docs/images/product-home-mobile.png)

## Import Existing Work

Pilsner keeps source installations untouched and stages imports before
publication. Supported migration paths include:

| Source | Command | Imported state |
| --- | --- | --- |
| Paseo | `pilsner import paseo --source ~/.paseo` | Projects, workspaces, histories, queue metadata and reviewed schedules |
| T3 Code | `pilsner agent import THREAD_ID --provider t3code --source ~/.t3code` | Thread transcript and project context as a recovered Pilsner conversation |
| Codex | `pilsner agent sessions --provider codex` | Native saved threads after checking the registered checkout |
| OpenCode | `pilsner agent sessions --provider opencode --cwd PATH` | Native sessions from the selected checkout |
| Claude Code, Pi, Oh My Pi, ACP, Copilot and Muse | `pilsner agent import SESSION --provider PROVIDER --source /path/to/export.jsonl` | Complete portable JSON/JSONL text exchanges, with source bytes left untouched |

For a harness that does not have a native reader, export one conversation as a
JSON or JSONL file with `role` and `content` fields and pass its session ID.
Pilsner accepts `user`/`human` and `assistant`/`model` roles, rejects incomplete
turns, and bounds each import to 512 exchanges and 2 MiB of text. This gives
every supported harness a loss-aware path into the same durable timeline while
keeping provider credentials, tools and runtime processes out of the import.

Use `--dry-run` or the session picker before importing. Provider credentials,
secrets, running processes, plugin code and unverified runtime handles are never
copied automatically. See the [import guide](docs/imports.md),
[migration](crates/migration/README.md) and
[recovery](docs/recovery.md).

## Built With Rust

Rust owns the execution boundary: process supervision, SQLite persistence,
protocol validation, incremental projections, file and Git operations, terminal
workers, Hub services and native bindings. The UI is a client of that boundary,
so a browser or phone reconnects to the same durable host state instead of
reimplementing orchestration logic.

## Bring every harness with you

Pilsner has a first-class reader for Paseo snapshots, native Codex and OpenCode
history, and portable transcript imports for T3 Code, Claude Code, Pi, Oh My
Pi, ACP, Copilot and Muse. Other agent tools can use the same portable format:
one JSON or JSONL record per message with a `role` (`user`/`human` or
`assistant`/`model`) and `content` field. Pilsner validates the complete file
before creating anything, leaves the source untouched, and records the import
as a recoverable conversation. See [Importing sessions](docs/imports.md) for
provider-specific examples and limits.

## Start locally

Install the pinned Rust toolchain, Git, a C compiler and OpenSSL development files.
Build from the repository root:

    cargo build --locked --workspace
    export PATH="$PWD/target/debug:$PATH"
    pilsner onboard
    pilsner workspace create /absolute/path/to/a/project
    pilsner provider list
    pilsner run --provider codex --workspace WORKSPACE_ID "Summarize this repository"
    pilsner ls
    pilsner logs AGENT_ID
    pilsner daemon diagnostics
    pilsner daemon stop

Use installed, authenticated providers. Set PILSNER_HOME or pass --home for
separate installations. The default is ~/.pilsner; the default bind address is
127.0.0.1:7878. Create dedicated homes with permissions 0700. A host can use
127.0.0.1:0 to choose an available port. The local CLI reads its actual endpoint.
Use --json for script output and --key to preserve operation identity on retry.

`pilsner run` streams by default. Use `--format json` for a compact result
with agentId, status, provider, cwd and title; `--json` keeps the raw record.
For example:

    pilsner --key review-42 run --workspace WORKSPACE_ID --name "Review 42" --label team=maps --wait-timeout 5m --format json "Review the ranking change"

A wait timeout leaves the agent running. Resume watching with
`pilsner wait AGENT_ID`. Use `--no-wait` to return immediately.
The compatibility spellings `--background`, `-d` and `--detach` also leave
the agent visible. Use `--hidden` for a hidden agent.

From a registered Git checkout, start an agent on its own branch:

    pilsner --key rank-test run --new-workspace worktree --new-branch fix/rank --base refs/heads/main "Add a ranking regression test"

Use `--worktree-mode checkout-branch --branch NAME` for an existing
branch or `--worktree-mode checkout-pr --pr-number 42 --forge github`
to check out a change request. `--new-workspace local` keeps the same
files and creates a separate workspace record. These options require
an unbound local launch. A retry must use the same key and inputs.

Ask for validated JSON with an inline schema or the path to a local file:

    pilsner --format json run --workspace WORKSPACE_ID --output-schema report.schema.json "List the changed modules"

Use a Draft 7 object schema no larger than 64 KiB with local references.
The CLI prints the validated value. It can request up to two corrections
on the same agent. A timeout or permission request stops the wait without
starting a correction. Structured output requires a foreground run.

For a local launch, use repeated `--env KEY=VALUE` flags for project
settings, for example `--env ATLAS_REGION=west --env ATLAS_PREVIEW=1`.
Overrides are saved for that agent and provider only. They take precedence
over the provider profile on later turns. Host identity and executable
search settings are reserved. Use provider-managed sign-in for credentials.

Use `pilsner daemon status --format json` to check the selected home without
starting the host. `localDaemon` differentiates a stopped instance, a locked
instance that is not ready, and a published endpoint. `connectedDaemon`
reports whether that endpoint answered the authenticated identity check.
Bare `--json daemon status` retains the existing live status response.

The local owner can run `pilsner --json daemon diagnostics` to check host
memory on Linux, queue depth, prompts on hold, unresolved rewinds and running
terminals or services. The report omits prompts, paths, commands and session
identifiers. Inspecting a host does not launch a terminal worker.

Use `pilsner ls` to list active agents and `pilsner ls --all` to include
archived and background agents. Filter with `--cwd PATH`, `--label KEY=VALUE`
or `--thinking ID`. An agent-launched command stays in its workspace.
For raw records, use `pilsner agent list`.
Use `pilsner agent inspect ID_OR_PREFIX` for a readable summary, or
`pilsner agent inspect ID_OR_PREFIX --format json` for the formatted fields.
The original `--json` form still returns the raw agent record for scripts.

With Pilsner Desktop installed, `pilsner agent open ID_OR_PREFIX` finds the
agent on the selected host. Use `--server SERVER_ID` with an exact agent ID
to skip lookup. The CLI launches the desktop or forwards the request to
the running profile. The status reports launch, not successful navigation.

Run `pilsner workspace open` in a registered checkout, or pass its exact
workspace ID or local path. `pilsner project open` selects a project's root
checkout. Multiple matches require an explicit workspace ID. Remote hosts
require IDs. These commands do not register directories or grant trust.

Use `pilsner stop ID_OR_PREFIX` or select active agents with `stop --cwd PATH`
or `stop --all`. An inherited workspace still limits a bulk stop. Use
`pilsner agent archive ID_OR_PREFIX` to archive an idle agent. Add `--force`
to interrupt an active turn first; queued prompts stay on hold after restore.

To permanently remove one inactive local conversation, use
`pilsner --key cleanup-42 agent delete ID_OR_PREFIX`. This removes the
agent and its local timeline, including archived history. It leaves the
workspace, checkout files and provider's own history intact. The host
refuses active, uncertain or queued work, parent agents with children,
and agents retained by schedules. Reuse the original key and selector
if a reply is lost. Use archive instead to keep a recoverable conversation.

For a local bulk cleanup, preview with `pilsner agent delete --cwd PATH`
(including child directories) or `pilsner agent delete --all`. Review the
IDs, titles and states before running `pilsner agent delete --confirm TOKEN`
in the same home. A preview includes up to 100 visible agents, including
archived and background agents in active workspaces. Narrow larger selections.
The token names an exact saved selection. Confirmation checks each agent
separately. If any fail, the command reports partial results and exits
unsuccessfully. Retry the same token after resolving the failures. Agents
created after the preview are never added.

Use `pilsner agent reload ID_OR_PREFIX_OR_TITLE` to interrupt a turn and
reload a saved conversation. This holds queued prompts, preserves the
session and reports the visible timeline size. Reloading an archived agent
leaves its workspace archived. A subsequent prompt resumes the provider.
For eligible Codex threads, reload also looks for complete new text turns
in the provider's saved history. See [history checks](docs/protocol.md).

To attach an existing idle Codex thread, register the checkout as a
workspace, then run this from the checkout as the local owner:

```sh
pilsner agent sessions --query review --limit 10
pilsner --key import-review-01 agent import THREAD_ID --provider codex --label task=review
```

The first command searches recent titles and thread IDs. Use
`pilsner agent sessions --all` for registered checkouts, or add
`--workspace-id ID` to both commands if multiple workspaces share the
directory. Replace `THREAD_ID` with the selected ID. The provider must report
the same working directory. Pilsner imports only complete text exchanges
with up to six public summaries per turn; unsupported histories are refused
without creating an agent. Retry with the same key and options after a lost
reply. Import does not send a prompt. The shorter `pilsner import THREAD_ID
--provider codex` also works. Use `pilsner import paseo` for a Paseo snapshot.

To open a thread in its own workspace at the same registered project
root, use `--new-workspace` instead of `--workspace-id`. The **New workspace**
screen offers the same placement through **Import session**. This shares
the existing files and does not create a Git worktree. When workspaces
share a checkout, open **Import session** from the workspace that should
receive the history. The host-wide list omits ambiguous directories.

To resume a saved OpenCode conversation, run these commands from the
exact registered checkout as its local owner:

```sh
pilsner agent sessions --provider opencode
pilsner --key import-open-01 agent import SESSION_ID --provider opencode
```

OpenCode import accepts complete text exchanges. It refuses unfinished,
reverted, mixed-session and unsupported histories before creating an
agent. Use `--workspace-id ID` if the checkout has multiple workspaces.
Reuse the same key and arguments after an interrupted import. Listing
and attaching an existing session do not submit a prompt.

Use `pilsner project delete PROJECT_ID` to forget an empty registration.
The host refuses projects that still have active or archived workspaces.
It leaves files and Git history in place.

Use `pilsner agent update ID --name "Review" --label team=qa` to rename an
agent and merge labels. Set `--thinking ID` in a separate update.
`pilsner logs ID --tail 20 --follow` shows recent history and follows new
turns. Filter with `--since TIMESTAMP` (RFC 3339) or `--filter user-message`.
Use `--format json` for projected history, or plain `--json` without filters
for the original raw records. A rewind ends follow mode; restart it to
read the updated history.

Use `pilsner workspace ls` to list visible workspaces. Add `--background`
to include hidden workspaces, or `-q` for IDs only. Use `workspace list`
for the original raw records or `workspace list --archived` for archived ones.

Create a workspace with `pilsner workspace create --isolation local --path PATH`
or `pilsner workspace create --isolation worktree --new-branch feature/review`.
Add `--title NAME` to set its display title. Agent-created workspaces
inherit background visibility; override it with `--background` or
`--no-background`. Explicit isolation returns workspace summaries, while
the original positional-path command keeps its existing script output.

Use `pilsner project ls` to find project IDs. Group a directory under an
existing project with `pilsner workspace create PATH --project PROJECT_ID`.
Use `pilsner project rename PROJECT_ID "Release"` to change a project label
across its workspaces, or `pilsner project rename PROJECT_ID --reset` to
restore the original display name. Neither operation moves files.

To suggest recent unregistered projects on Unix, put
`{"version":1,"codexThreadsDb":"/absolute/path/to/checkpointed-copy.sqlite"}`
in `data/project-suggestion-sources.json` under the host home. Use an offline
copy of the Codex thread index, not a live database. The host reads directory,
source and timestamp metadata from up to 500 recent indexed rows. It does
not open transcripts. Only a local owner can request these suggestions.

From the root of a registered Git repository, run:

    pilsner worktree create --mode branch-off --new-branch feature/review --base main
    pilsner worktree create --mode checkout-branch --branch existing-branch
    pilsner worktree create --mode checkout-pr --pr-number 42
    pilsner worktree ls
    pilsner worktree archive feature/review

Use `--cwd PATH` to select another registered repository and `--key ID` to
retry an operation. Bare base names prefer the cached origin branch; use
`refs/heads/main` to select local commits. These commands use a local or SSH
session, skip setup scripts and list only active Pilsner checkouts. Archive
keeps the branch and working files, including uncommitted changes. Forced
deletion is unavailable. An agent can list and archive only its own checkout.

Clone and register a GitHub repository on a supported host with
`pilsner clone OWNER/REPO --protocol https --dir /absolute/parent`.
For SSH use `--protocol ssh` or a complete GitHub remote such as
`git@github.com:OWNER/REPO.git`. The host uses its own Git installation.
Choose an unused checkout name; the new project appears in the sidebar
without starting a workspace or an agent. Use the same `--key` and arguments
to recover a lost reply. See docs/protocol.md for limits and recovery.

Rename a workspace with `pilsner workspace rename WORKSPACE_ID "Release"`
or restore its original name with `pilsner workspace rename WORKSPACE_ID --reset`.
Use `workspace pin`, `workspace unpin` and `workspace inspect` with that ID.
Titles, pins and labels belong to the workspace even when two workspaces
share a directory.

Run `pilsner provider ls` to see provider availability and modes. Use
`pilsner provider models codex --thinking` for model IDs and reasoning options.
`pilsner provider diagnostic codex` checks the executable and cached catalog
without launching the provider. It excludes paths, raw errors and environment values.

Use `pilsner provider list --workspace WORKSPACE_ID` to inspect cached provider
models, modes and availability. Run `pilsner provider refresh --workspace WORKSPACE_ID codex`
to probe just Codex with that working directory. A failed probe keeps the previous
models and reports its error. Use `pilsner run --model MODEL --mode MODE ...`
to choose a configured mode. Run `pilsner agent mode --list AGENT_ID` to
inspect available modes or `pilsner agent mode AGENT_ID MODE` to change
an idle agent. The mode survives a daemon restart.

With an enabled Codex catalog probe, use `--plan-mode true` to request
planning mode and `--service-tier TIER` to select an advertised speed.
Faster tiers may consume more of your provider allowance. Change an idle
agent with `pilsner agent configure AGENT_ID --plan-mode false`, or remove
both overrides with `pilsner agent configure AGENT_ID --clear-options`.
See [provider commands and controls](docs/provider-commands.md).

Send a local handoff with `pilsner send RECIPIENT_ID "Review this change" --from-agent SOURCE_ID`.
The host sets `PILSNER_AGENT_ID`, `PILSNER_AGENT_SERVER_ID` and `PILSNER_HOME`
on provider processes, so a CLI started by an agent inherits its attribution.
Send accepts an exact ID or unique prefix. During an active turn a human
send interrupts by default. An agent send tries to steer; a provider that
cannot steer queues it. Use `--behavior queue` to wait behind the current
turn, or `--no-wait` to return immediately with a delivery receipt.
By default, the CLI waits up to ten minutes for the result. A timeout leaves
the turn running.

Both `run` and `send` take a positional prompt, `--prompt TEXT` or
`--prompt-file PATH`. Use `--prompt-file -` to read UTF-8 from stdin.
Repeat `--image PATH` to attach up to eight local images. An image can
also be sent without text. For example:

    pilsner send AGENT_ID --prompt-file review.txt --image screenshot.png --no-wait
    pilsner wait AGENT_ID --timeout 2m30s --format json

Use `--format json` (or `-o json`) for the compact `agentId`, `status` and
`message` result, or `--quiet` for the ID alone. An unscoped wait can also
look up an exact title. Inside an agent's launch scope use IDs or prefixes.
Existing scripts can still use bare `--json send` for the immediate raw
receipt and queue-by-default human behavior. Bare `--json wait` returns
the full snapshot including `lastMessage` and any `pendingPermissions`.

Use `pilsner attach AGENT_ID` to follow a running conversation. Both interactive
`run` and `attach` replay saved output and then stream new events. They can
resume on the same host after a short disconnect without resubmitting the prompt.
Use `--json attach` to see the individual timeline rows.
Press Ctrl+C to leave the view while the agent continues. To remove a child
agent's parent link, use `pilsner detach CHILD_ID` on a supported host.

In the workspace composer, select a different provider and model before sending
the next message to move a conversation. The target receives a bounded summary
of earlier messages. Switching back starts a fresh native session. Stop holds
pending switches along with the rest of the queue.

To explore a different direction, use the fork action on an earlier reply.
It opens a new draft with the chat history through that point. The original
conversation stays available, and no provider starts until you send the draft.

Each key under `providers` in config.json describes a launch profile. For example:

    {"providers":{"team":{"adapter":"acp","command":"/opt/team/agent",
      "probe":false,"models":[{"id":"reviewer","label":"Reviewer"}],
      "defaultModel":"reviewer","modes":[{"id":"plan","label":"Plan","args":["--plan"]}]}}}

Custom profiles only run discovery subprocesses with `probe: true`. Configure
profile arguments and environment on the host, then run `pilsner daemon reload`.
Use `pilsner daemon reload --format json` for the settings applied live,
those requiring a restart and those controlled by launch options. The
legacy `--json` form returns a compact acknowledgement. Reload closes
active preview tunnels. An invalid edit leaves the running catalog intact. See the
[catalog contract](crates/catalog/README.md) for adapter limits.

## Local setup

On Unix, `pilsner onboard` starts a private local daemon or reuses one
that is already running. A fresh home uses a dynamically assigned loopback
port. Use `pilsner --home /absolute/private/path onboard --timeout 45`
to choose another home and wait up to 45 seconds. Existing configuration
is preserved. For a non-loopback listener, use
`pilsner daemon start` explicitly. See `pilsner daemon status` for the
active address. Onboarding does not install providers or download models.

With a self-hosted `relayUrl` saved in `config.json`, use `pilsner onboard --relay`
to connect or `pilsner onboard --no-relay` to disable relay access and retain the
URL. Stop the daemon before changing a running relay. To generate a read-only
invitation, use `pilsner daemon pair --relay --scope observe`. Pairing checks
the active relay against the saved endpoint and refuses mismatches. Pilsner
reads its own `PILSNER_HOME`, `PILSNER_HOST` and `PILSNER_PASSWORD`; it never
uses ambient Paseo settings to select a home, destination or password.

Use `pilsner daemon set-password` for a saved password. For a standalone
deployment, a service manager can inject `PILSNER_DAEMON_PASSWORD` into
`pilsner daemon run` or `pilsner daemon start`. The launch password takes
precedence over the saved credential until the daemon stops. Supply it again
to `pilsner daemon restart` to keep or rotate it. An ordinary local client
continues to use the local owner credential. For a direct remote connection,
set `PILSNER_HOST` or `--host` and supply `PILSNER_PASSWORD` on the client.
The two password variables are deliberately separate.

Use `--voice enable` with both local `voice` and `dictation` commands configured.
`--voice disable` retains those commands for later use. `--voice ask` respects a
saved choice and only prompts interactively. Use `--hostnames dev.example.org,.team.example.org`
or its `--allowed-hosts` alias to allow exact HTTP host names and DNS suffixes.
Numeric addresses and localhost remain accepted. These options do not change
the loopback listener or authenticate a client.

To request a specific local port, use `pilsner onboard --port 7878` or
`pilsner onboard --listen 127.0.0.1:7878`. Use one flag, with port 0 for
automatic assignment. Only numeric loopback addresses are accepted. A new
home saves the requested listener. A home with existing settings and no
listener uses the override for this launch only. A conflict with an active
or saved listener fails without changing that listener.

Use `pilsner daemon stop --keep-terminals` to explicitly preserve shells
for the next start. To close all bound terminals and restart a supervised
daemon at its current address, use `pilsner daemon restart --kill-terminals`.
Both require a local owner connection. Omit `--host`, `--key`, `--listen`
and `--web`. Ordinary restarts preserve shells. If closure is unconfirmed,
check [recovery](docs/recovery.md) before retrying.

## Terminal activity

Within a Pilsner terminal, a provider's own hooks can run
`pilsner hooks AGENT EVENT`, for example `pilsner hooks codex PermissionRequest`.
The command reports running, waiting or idle state to that terminal's
local worker. It supports Claude, Codex and OpenCode. Unknown events and
calls outside a configured terminal are quiet no-ops. On Unix, Claude's
`Notification` hook reads a bounded JSON payload on standard input.

## Browser

Use Node 26.15.0 (see `.node-version`) and its bundled npm. Add the browser compilation target before building:

    rustup target add wasm32-unknown-unknown
    npm --prefix apps/workspace ci
    npm --prefix apps/workspace run build:web

On Unix, use an existing private Pilsner home (0700). Set a unique password
at the hidden prompt, then select the local port:

    pilsner daemon set-password
    pilsner daemon config set listen 127.0.0.1:7878

Use 12 to 256 UTF-8 bytes with no control characters or surrounding spaces.
Run the first command again to rotate the password. To stop password access
on a local-only daemon, run `pilsner daemon set-password --remove`.
Rotation and removal disconnect password sessions.

For an externally managed password, use a private file and an absolute path
instead of the interactive command. Example config.json:

    {"listen":"127.0.0.1:7878","passwordFile":"/absolute/path/to/private/password"}

Start a fresh daemon with the built-in web server:

    pilsner daemon start --web "$PWD/apps/workspace/packages/app/dist"

Open http://127.0.0.1:7878 and choose Direct connection. Use host 127.0.0.1,
port 7878, and the password you set. This password permits actions as the
host account. See [host access](docs/security.md).

## Other components

- [Workspace operations](crates/workspaces/README.md)
- [File and conversation search](crates/indexer/README.md)
- [SSH](crates/client/SSH.md) and [paired hosts](crates/host-links/README.md)
- [Forge configuration](crates/forge/README.md)
- [Trusted preview tunnels](crates/tunnels/README.md)
- [Usage reports](crates/usage/README.md) via `pilsner usage [--agent AGENT_ID] [--refresh]` and `pilsner usage inspect REPORT_ID`
- [Desktop packaging and native engine](apps/desktop/README.md)
- [Mobile app and Rust bindings](apps/mobile/README.md)
- [Hub](crates/hub/README.md)
- [Calendars](docs/hub-scheduling.md) and [unmatched Hub events](docs/hub-events.md)
- [Workspace configuration](docs/workspace-config.md) and [script terminals](docs/terminal-scripts.md)
- [Git changes](docs/git-bridge.md) and [client recovery](docs/client-engine.md)
- [Relay](crates/relay/README.md)
- [MCP](crates/mcp/README.md)
- [Local schedules](crates/automation/README.md)
- [Import](crates/migration/README.md) and [recovery](docs/recovery.md)

Use `pilsner search WORKSPACE_ID QUERY` for file contents. Add `--scope paths`
or `--scope conversations` to change indexes. Use `pilsner permission list AGENT_ID`
to inspect a waiting request and `pilsner permission resolve AGENT_ID REQUEST_ID deny`
to refuse it. The other choices are `allow-once` and `cancel`, when supported.

For a redacted local overview, use `pilsner permit ls`. Agent-launched
commands can only decide requests from their descendants in that workspace.
Use `permit allow AGENT_ID REQUEST_ID` or `permit deny AGENT_ID REQUEST_ID`
for one request. Omitting the request ID on allow approves all requests in
the current snapshot. Denying all requires `--all`. Add `--interrupt` to a
denial to stop the requesting turn and hold queued prompts. This also
requires permission to stop the agent. If confirmation is lost, inspect
the list before retrying.

Use `permit inspect AGENT_ID REQUEST_ID` to read a pending public Codex
question. Pipe a JSON object such as `{"answers":{"Color":"Blue"}}` to
`permit allow AGENT_ID REQUEST_ID --input -`. Use the exact displayed
headers and answer every question. Protected questions cannot be displayed
or answered here. For supported denials, `--message "Reason"` explains the
decision to authorized live subscribers; the note is not saved for replay.

Run `cargo test --locked --workspace` and
`python3 tests/host_journey.py target/debug/pilsner` on Linux. The latter
uses an isolated home, a real PTY and a synthetic local coding agent.

Original Pilsner code is [FSL-1.1-ALv2](LICENSE). Inherited material retains
its [upstream terms](NOTICE). See [provenance](docs/upstream.md).
