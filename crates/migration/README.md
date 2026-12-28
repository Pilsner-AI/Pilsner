# Paseo host import

Stop the Paseo daemon before importing. Pass its home and a database filename
in an existing directory outside the Paseo home. Preview builds and verifies
the same data without publishing a file. The importer snapshots the known
files into a private temporary directory, checks their identity and modification
metadata before and after copying, and fingerprints their ordered paths and
bytes. Separate JSON and SQLite commits do not share a transaction; quiesce the
source for a consistent cut. A byte-identical reimport returns the stored
receipt without changing the destination, even if Pilsner has added local
data there. It refuses a different snapshot or an unrelated destination.
Database checkpoints can change the snapshot fingerprint without changing
the logical records.

Preview and import both build and verify a database on disk. Allow space
for a copy of the recognized source files in your temporary directory, a new
database and SQLite's temporary files. Preview keeps its database in the
temporary directory; an import stages its database beside the destination
so publication can be atomic. The importer verifies and syncs the finished
database before publishing it and never overwrites a destination.

If the import process stops unexpectedly, retry the same command with the
same quiesced source. A stop before publication leaves no destination; a stop
after publication lets the retry return the verified receipt without
rewriting the database. A different snapshot or unrelated database still
requires a new destination. An abrupt stop can leave a private
`.pilsner-import-*` directory beside the destination or a `pilsner-paseo-*`
directory in your temporary directory. Retries ignore these artifacts. Once
you have confirmed no import is running, you can remove the abandoned
temporary directories from that run; they may contain conversation data.
Leave `.pilsner-rollback-*` directories intact if you need the parked databases.

The import recognizes both pinned releases in `docs/upstream.md`. It
preserves host, project, workspace and agent IDs, recorded worktree placement,
local ancestry, active root timeline rows, and queued prompts in source order.
For a legacy agent without a workspace ID, import prefers the oldest exact
directory match, then the deepest enclosing workspace, excluding the user's
home and the filesystem root as parents. An active agent never inherits an
archived workspace. This lookup uses only the original registry. A stale
running or initializing agent without a session handle is imported closed.
It does not access recorded working directories or worktrees. Missing workspace
references become archived records. Duplicate project roots stop the import
because the target requires unique project roots.

Agents whose recorded parent is missing, belongs to another server,
points to themselves, or forms a cycle become roots. The import report
counts discarded links and cyclic links. Only the reserved ancestry labels
are removed for those agents so they remain visible in root history.
Valid children of a recovered root keep their links.

JavaScript can store an unpaired UTF-16 surrogate as a JSON escape. The
importer uses a replacement character for display and reports the number
of affected timeline items. The source retains the original history,
and queue metadata retains the original escaped JSON. Invalid JSON still
aborts the import before publication.

If a recognized workspace label journal is still prepared, the importer
restores the previous label catalog and workspace assignments in the new
database and records that recovery in the report. A committed journal
leaves the saved catalog and assignments as they are. Malformed journals
and ambiguous undo targets stop the import. The source journal and workspace
files are never changed.

Codex and Claude UUIDs and OpenCode session identifiers can be carried
directly when the source persistence provider, session ID and native handle
agree and any runtime identity matches. The importer does not check whether
native history still exists; an explicit new prompt may resume that session
only if the same provider state is available. No provider launches during
import or startup. File-based Pi and Oh My Pi handles, custom ACP handles,
and mismatched or unverified handles are not attached to runtime sessions.

Queued prompts, including ones Paseo might already have delivered, use held
dispatch state `imported` and never enter Pilsner's actionable queue. Their
full source columns, raw JSON and recipient sequence counters remain in
`paseo_import_queue_metadata` and `paseo_import_queue_recipients`, even for
missing agents. These tables hold conversation data; keep the database
private. Attachment files and provider runtime data are not copied. Explicitly
resubmit only prompts you intend to run.

Supported agent modes are stored on the imported agent. Reviewable host
settings are available through `pilsner import paseo --configuration` or
`pilsner_migration::configuration(path)`:
only loopback listen, built-in provider enabled/disabled flags, and named
models are exported. The importer omits arbitrary commands, environment,
remote settings, permissions and credentials, and does not write a host
configuration file. Schedules retain their cadence, prompt, target and source
status as disabled records in the host database, with no next run. Their
runtime logs, provider options and MCP settings are omitted. The standalone
scheduler only adopts a schedule after an explicit review. See the
[scheduler's import commands](../automation/README.md). An adopted schedule
starts paused.

Stop Pilsner before rollback. Rollback recognizes import markers and parks
the database in a private sibling directory. It refuses databases with
SQLite sidecars. Tests use only disposable fixtures and do not start a
provider.

## Portable harness transcripts

Pilsner can import a complete text transcript from Claude Code, Pi, Oh My Pi,
ACP-compatible harnesses, Copilot and Muse without launching the source
provider. Export one conversation as JSON or JSONL with `role` and `content`
fields, then run:

```sh
pilsner agent import SESSION_ID \
  --provider claude \
  --source /private/path/to/transcript.jsonl \
  --cwd /absolute/path/to/the/registered/checkout
```

The same command works with `pi`, `omp`, `acp`, `copilot` and `muse`. The
reader accepts common `message`, `text`, `output` and `response` envelopes,
requires complete user/assistant exchanges, checks an embedded session ID when
one is present, and limits the import to 512 exchanges and 2 MiB of text. It
opens the source read-only and does not copy credentials, attachments, tools,
extensions or running processes. Codex and OpenCode continue to use their
native history APIs; T3 Code uses its read-only SQLite projection importer:

```sh
pilsner agent import THREAD_ID \
  --provider t3code \
  --source ~/.t3code \
  --cwd /absolute/path/to/the/registered/checkout
```

Use the same idempotency key after a lost reply. Unsupported or partial source
records stop before the Pilsner database transaction is published.

The optional scale fixture generates four years of synthetic history across
Codex, Claude, OpenCode, Pi, and a custom ACP provider. It checks preview,
120,000 active timeline rows, 2,000 held queue records, source bytes, and
receipt reuse. From the repository root, run:

```sh
cargo test --locked \
  -p pilsner-migration --lib -- \
  recovery_tests::scale::qualifies_multi_year_mixed_provider_import_at_scale --ignored --exact --nocapture
```

Use the same synthetic history to verify recovery from a process kill before
the database commit, after staging but before publishing, and immediately
after publication. Each child announces the exact checkpoint and waits for
termination. The test verifies the surviving files and retries with the
abandoned staging and snapshot directories still present, then checks receipt
reuse after removing those artifacts.

```sh
cargo test --locked \
  -p pilsner-migration --lib -- \
  recovery_tests::recovers_multi_year_import_after_forced_interruption --ignored --exact --nocapture
```
