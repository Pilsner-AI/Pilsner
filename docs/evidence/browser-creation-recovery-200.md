# Browser creation recovery at 06d7fb3f

In both draft entry points, a known failure of the first prompt now opens
the saved agent. The draft still handles failures where no agent was saved
or where the host cannot confirm the outcome.

Chromium passed all 21 applicable cases with one worker and no retries.
They cover repeated submissions, receipt replay after reconnect, remounts,
separate intentional drafts, retry after failed initialization, switching
the launch target, and reading and correcting a rejected first prompt in
the saved chat. The legacy plugin metadata case is explicitly skipped for
the Rust host.

The Rust fixture gates are enabled only on the isolated worker for this
spec. They preserve durable host creation and unchanged leak checks.
Fixture cleanup retires the agents and terminals it owns before removing
their projects.

The locked Rust build, strict daemon Clippy, app typecheck, production
export, and both focused draft tests passed. Reports are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`creation-recovery-v3-full.json`, `creation-recovery-final-clippy.log`,
`creation-recovery-v3-typecheck.log`, and `creation-recovery-v3-unit.log`.
