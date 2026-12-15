# Recovery

Stop the daemon before copying its data directory. Preserve the database and its
WAL/SHM sidecars together, the identities directory, configuration and the worktree
directories. A Git checkout can contain uncommitted changes outside the database.
Keep backup permissions private. Restore to a fresh home with the source stopped;
never let two hosts use one identity concurrently. Keep a copy of the original
before any schema change. The daemon refuses unsupported reader versions.

If a provider's final response was not durable at restart, inspect the provider's
history and the Pilsner timeline before resubmitting. Pending messages are held.
The terminal worker may survive an ordinary daemon restart. Reattach through
terminal list and capture instead of starting another copy of a shell command.

If Codex disconnected during a conversation rewind, run
`pilsner agent rewind status AGENT`. A lost reply or host crash can leave an
unused fork. Pilsner keeps the original selected and blocks new prompts and
archival while the outcome needs review. Inspect the original first. To keep
it, use `pilsner agent rewind keep-original AGENT REQUEST_ID` with the ID
from status. The host verifies the original native thread and its turn count
before releasing the hold. If verification fails, preserve the database and
both threads for inspection. See codex-rollback.md.

The importer stages before publication. Use a dedicated, previously unused home.
Run import paseo --report to inspect exclusions. With the destination host stopped,
import paseo --rollback parks a marked imported database without deleting it.
An unrecognized database or remaining sidecar blocks parking.
