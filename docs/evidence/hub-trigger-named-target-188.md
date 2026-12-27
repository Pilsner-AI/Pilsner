# Named agent choices and exact directory targets

Trigger YAML can select from a finite collection of full agent settings:
`run.agent.select: ${{ paseo.inputs.agent }}` selects one entry in
`run.agent.choices`. The input must be a required or defaulted string
whose allowed values exactly match the keys. Hub validates each branch's
settings before install. Invocations store the resolved agent, so replay
does not pick a different provider. An invalid choice cannot launch work.

The alternate target form is `run.target: {daemon: devbox, cwd: /path/to/repo}`.
The worker must opt in with `--report-target-paths`. It checks the local
workspace is active before reporting its path; the Hub matches that exact
path to one workspace in that worker's current organization grant. The
trigger revision records the binding. A similarly named worker in another
organization and another worker granted the same workspace cannot claim the
run. The worker rechecks the directory and its grant at claim and launch.
If a path moves or the report expires, the run cannot launch at the old path.

The SQLite and isolated PostgreSQL fixture checks all choice branches at
install, explicit selection and rejected inputs, and denied claims from a
peer or another organization. Moving the mapped directory blocks the run
until the same worker reports the original path again. The connector
fixture uses `--catalog-only` and verifies the default named choice reaches
a real native-protocol Codex fixture while an ungranted path fails to save.

Use the workstation launcher with `PILSNER_OFFLINE=1` and slot `wire180`.
The scoped journey is
`python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --named-target`.
Logs: `hub-188-named-target-build.log`, `hub-188-named-target-sqlite.log`,
`hub-188-named-target-postgres.log` and `hub-188-named-target-connector.log`.

Named agent choices are authored in YAML. Worktree directives and busy
steering of mapped-directory jobs are outside this slice.
