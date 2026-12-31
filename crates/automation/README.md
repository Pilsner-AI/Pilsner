# Pilsner automation

Saved local Swarm timers run in the loopback host itself. Create one in
**Swarms** and use **Schedules** to inspect it or manage the timer. The
host and standalone scheduler reserve work under the same dispatch lock.
The host does not activate old prompt or Research schedules by itself.

For agent and Research timers, keep `pilsner-automation --home PATH serve`
running next to the local host.
It makes authenticated requests through the Pilsner CLI. The service does
not start the daemon or connect to a remote host. Override the executable
with `--cli PATH` or `PILSNER_CLI` when it is outside PATH.

Use the primary CLI to manage schedules through the authenticated host.
Run these examples in a registered Git workspace. For a remote host, pass
`--host` and an explicit `--cwd` on that host.

```shell
pilsner schedule create 'Review dependency updates' --provider codex --every 1d --isolation worktree --no-archive-on-finish
pilsner schedule ls
pilsner schedule inspect SCHEDULE_ID
pilsner schedule pause SCHEDULE_ID
pilsner schedule update SCHEDULE_ID --cron '0 9 * * MON' --timezone America/New_York --expires-in 30d
pilsner --key one-manual-review schedule run-once SCHEDULE_ID
pilsner schedule logs SCHEDULE_ID
pilsner schedule resume SCHEDULE_ID
pilsner schedule delete SCHEDULE_ID
```

Pass `--json` for structured output. Listing shows new-agent jobs by default;
`ls --all` also includes existing-agent targets. A manual run keeps the
next recurring time. Reuse its original key after losing the reply. The
host resolves relative expiry at the first successful write.

From an agent running on the host, manage recurring prompts for that
agent using the launcher's PILSNER_AGENT_ID and PILSNER_WORKSPACE_ID.
The host checks that the stored agent, workspace and heartbeat match.
An update changes the cadence only. Omitting the timezone keeps the
current zone. Paused and completed heartbeats stay inactive.

```shell
pilsner heartbeat create 'Check build status' --cron '0 9 * * MON' --timezone Europe/London --name Builds --max-runs 4 --expires-in 30d
pilsner --key change-build-time heartbeat update HEARTBEAT_ID --cron '30 9 * * MON'
pilsner heartbeat delete HEARTBEAT_ID
```

Standalone scheduler examples:

```shell
pilsner-automation --home PATH cron --name 'Weekly review' --agent AGENT_ID \
  --expression '30 9 * * MON' --prompt 'Summarize open work in this project.'
pilsner-automation --home PATH heartbeat --name 'Status' --workspace WORKSPACE_ID \
  --provider codex --seconds 3600 --prompt 'Report the current project status.' --paused
pilsner-automation --home PATH cron --name 'Isolated review' --workspace WORKSPACE_ID \
  --worktree --archive-on-finish false --expression '0 9 * * MON' --prompt 'Review recent changes.'
pilsner-automation --home PATH list
pilsner-automation --home PATH run-once SCHEDULE_ID
pilsner-automation --home PATH resume SCHEDULE_ID
pilsner-automation --home PATH pause SCHEDULE_ID
pilsner-automation --home PATH edit SCHEDULE_ID --seconds 1800
pilsner-automation --home PATH remove SCHEDULE_ID
```

Five-field cron expressions default to UTC. Standalone interval heartbeats
submit a prompt at a fixed interval, measured from the last eligible tick or the time of resume. An agent
target receives a new prompt. A workspace target gets a new background agent
on each accepted invocation. By default the agent starts in the existing
workspace. Pass `--archive-on-finish true` or `false` to create a separate run
workspace and either archive it after its initial turn or keep it active.
Add `--worktree` with that choice to give each run its own checkout from a
Git-backed source workspace. Archiving a run keeps its checkout on disk.
Use `--thinking-option-id` to select a thinking option for new workspace agents.
A paused schedule can still run manually; `run-once` does not change the next
recurring time.
Pause a schedule before using standalone `pilsner-automation edit` or
`pilsner-automation remove`. Edit accepts `--name`,
`--prompt`, and either `--seconds` or `--expression`.

Paseo import preserves schedules as disabled records. To bring one into the
standalone scheduler:

```shell
pilsner-automation --home PATH import list
pilsner-automation --home PATH import review SOURCE_ID
pilsner-automation --home PATH import adopt SOURCE_ID --review-key REVIEW_KEY
```

Review shows the converted prompt, target and cadence. If they match your
expectations, pass the returned review key to adopt that exact version.
Adoption creates a paused schedule and sends no prompt. Use its new ID with
`run-once` to submit once, or `resume` to start recurring runs. Repeating
adoption does not overwrite local edits or recreate a removed schedule.

The scheduler can adopt whole-second heartbeats and compatible five-field UTC
cron expressions. It can target an existing agent in an active workspace or
use a uniquely matching active workspace as the source of a new agent's run
workspace. Worktree targets require a Git-backed source. Schedule runs cannot
be used as sources. Review shows the effective archive choice, including
Paseo's default of archiving when no choice was saved. New agent targets
preserve the supported provider, model, mode, thinking option and title.
The host checks whether the configured provider can use the option at
dispatch. Review explains why a schedule cannot be converted, for example
if it uses a non-UTC timezone, expiry, or a run limit. Previously adopted
schedules keep their original settings.

The local automation database lives under `PATH/automation`. One service per
home is allowed. The service advances the next occurrence before dispatch and
records an idempotency key. Missed occurrences are skipped on restart and when
the scheduler is over 15 seconds late. A request whose outcome is unknown is
recorded as `unknown` and is not retried. Inspect the target agent before
manually retrying such a request. Pausing future runs does not cancel work
already accepted by the daemon.

The graphical client and CLI use the same database. The host serves the
schedule lifecycle and last 100 dispatch records over the session protocol.
A successful dispatch means the host accepted the prompt or agent; it is
not a provider completion receipt. An interrupted attempt remains uncertain
and consumes a run slot. Retrying a manual request with the same request ID
returns the stored job without submitting a second prompt.

Graphical creation accepts new-agent jobs and existing agent targets,
five-field cron with an IANA timezone, and whole-second intervals. The
optional run limit and absolute expiry are checked before dispatch. Pause
before editing a legacy existing-agent target. For new-agent jobs, graphical
edits may change target settings, expiry and run limits in place. Host deletion
is atomic even while a schedule is active. Already accepted work continues.
Advanced provider settings outside the supported fields are refused.
Recurring dispatch requires the local service described above. On a managed
host only the local execution identity may create, edit or resume recurring
work. Manual requests retain the current caller's authorization.
