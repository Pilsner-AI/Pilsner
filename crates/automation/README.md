# Pilsner automation

Keep `pilsner-automation --home PATH serve` running next to the local host.
It makes authenticated requests through the Pilsner CLI. The service does
not start the daemon or connect to a remote host. Override the executable
with `--cli PATH` or `PILSNER_CLI` when it is outside PATH.

Examples:

```shell
pilsner-automation --home PATH cron --name 'Weekly review' --agent AGENT_ID \
  --expression '30 9 * * MON' --prompt 'Summarize open work in this project.'
pilsner-automation --home PATH heartbeat --name 'Status' --workspace WORKSPACE_ID \
  --provider codex --seconds 3600 --prompt 'Report the current project status.' --paused
pilsner-automation --home PATH list
pilsner-automation --home PATH run-once SCHEDULE_ID
pilsner-automation --home PATH resume SCHEDULE_ID
pilsner-automation --home PATH pause SCHEDULE_ID
```

Five-field cron expressions use UTC. Heartbeats submit a prompt at a fixed
interval, measured from the last eligible tick or the time of resume. An agent
target receives a new prompt. A workspace target gets a new background agent
on each accepted invocation. A paused schedule can still run manually;
`run-once` does not change the next recurring time.

The local automation database lives under `PATH/automation`. One service per
home is allowed. The service advances the next occurrence before dispatch and
records an idempotency key. Missed occurrences are skipped on restart and when
the scheduler is over 15 seconds late. A request whose outcome is unknown is
recorded as `unknown` and is not retried. Inspect the target agent before
manually retrying such a request. Pausing future runs does not cancel work
already accepted by the daemon.
