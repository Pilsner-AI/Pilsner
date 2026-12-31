# CLI guide

The README is intentionally product-focused. This page keeps the complete local CLI reference for operators who need the detailed command behavior.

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

## License and managed startup

Pilsner works locally without activation. On a prepared desktop, use
**File > Enterprise Setup...** to import the administrator's configuration
and activate the machine with its separate one-use invitation. Follow the
[Enterprise setup guide](enterprise-setup.md) for provisioning and recovery.

For a local headless deployment, use the CLI and both helpers from the same
distribution. Use the same private host home, management database, trust file
and machine ID throughout. The following Unix example uses placeholders;
create these private directories and use the paths supplied by your
administrator:

```sh
MANAGED_HOME=/absolute/private/pilsner-host
MANAGEMENT_DB=/absolute/private/state/host-policy.sqlite
TRUST_FILE=/absolute/private/config/enterprise/trust.json
DEPLOYMENT=/absolute/private/config/enterprise/deployment.json
SIGNED_LICENSE=/absolute/private/incoming/license.json
SIGNED_POLICY=/absolute/private/incoming/policy.json

pilsner --home "$MANAGED_HOME" license import "$SIGNED_LICENSE" \
  --organization example-org --machine example-machine \
  --db "$MANAGEMENT_DB" --trust-file "$TRUST_FILE"
pilsner --home "$MANAGED_HOME" --json license status \
  --organization example-org --machine example-machine \
  --db "$MANAGEMENT_DB" --trust-file "$TRUST_FILE"
pilsner-enterprise --db "$MANAGEMENT_DB" --trust-file "$TRUST_FILE" \
  install-policy example-org example-machine "$SIGNED_POLICY"
pilsner --home "$MANAGED_HOME" daemon run \
  --managed-deployment "$DEPLOYMENT" --listen 127.0.0.1:0
```

`license install` is an alias for `license import`. After successful import,
`pilsner --home "$MANAGED_HOME" license status` reuses the saved scope. Pass
`--machine` if no machine was saved. If omitted on initial import, the
database defaults to `<home>/enterprise/management.db`. Pilsner can use a
protected `<home>/enterprise/trust.json` or the distribution's
`enterprise/trust.json`; pass `--trust-file` for a different approved file.
For enrollment or an existing deployment, always specify the same
`--db` the managed host uses. This includes the desktop-managed
`enterprise-host` home: its setup database can be elsewhere in the desktop
profile. License status verifies a machine's seat and does not authorize
operations or determine the local owner.

For headless startup, the [deployment file](enterprise-setup.md#headless-example)
must point to that exact absolute database path, with matching trusted public
keys and an administrator-defined local identity. Use the selected managed home
for `pilsner daemon status` and `pilsner daemon stop`. To restart a managed
host, stop it and run the same explicit `daemon run --managed-deployment`
command. Ordinary startup does not replace a managed host if its deployment
is unavailable. An expired license or policy does not let an existing managed
session switch to local recovery. An independently authenticated local
owner can reconnect for the recovery that the managed host permits; see the
[recovery guidance](enterprise-setup.md#deployment-requirements).

## Work with agents and workspaces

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
in the provider's saved history. See [history checks](protocol.md).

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
See [provider commands and controls](provider-commands.md).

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
[catalog contract](../crates/catalog/README.md) for adapter limits.

