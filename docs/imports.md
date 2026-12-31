# Importing sessions

Pilsner can bring existing conversations into its durable timeline without
starting a provider, copying credentials, or changing the source installation.

## Import a recent conversation

1. Connect to the host that has the original session. Open **New workspace** and choose **Import session**. On compact screens the button is in the header.
2. Check the host and workspace shown in the picker. Use the provider filter or search for a prompt if those controls are available.
3. Choose the conversation to import. Check its timeline and working directory before sending a new message.

The picker lists sessions the connected host can discover. If you need to
import a complete Paseo snapshot, a T3 Code database or a portable file,
use the terminal options below.

## Terminal alternatives

Run imports from a direct local owner connection in the registered checkout.
Use an idempotency key when a client may lose its reply; retrying the same key
does not create a second conversation.

### Sources and commands

| Harness | Mode | Example |
| --- | --- | --- |
| Paseo | Snapshot importer | `pilsner import paseo --source ~/.paseo --dry-run` |
| Codex | Native history | `pilsner agent sessions --provider codex` then `pilsner agent import THREAD_ID --provider codex` |
| OpenCode | Native history | `pilsner agent sessions --provider opencode` then `pilsner agent import SESSION_ID --provider opencode` |
| T3 Code | Read-only SQLite projection | `pilsner agent import THREAD_ID --provider t3code --source ~/.t3code` |
| Claude Code | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider claude --source /path/export.jsonl` |
| Pi | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider pi --source /path/export.jsonl` |
| Oh My Pi | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider omp --source /path/export.jsonl` |
| ACP | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider acp --source /path/export.jsonl` |
| Copilot | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider copilot --source /path/export.jsonl` |
| Muse | JSON/JSONL transcript | `pilsner agent import SESSION_ID --provider muse --source /path/export.jsonl` |
| Any other harness | Portable transcript | `pilsner agent import SESSION_ID --provider acp --source /path/export.jsonl` |

The final row is an interoperability path, not a claim that Pilsner can read a
vendor's private database. Export the conversation from the harness first,
then use `acp` as the generic provider label when no more specific label fits.

## Portable transcript format

Use either a JSON array or newline-delimited JSON. Each message must include a
recognized role and text content:

```json
{"role":"user","content":"Review the parser"}
{"role":"assistant","content":"I found one unchecked branch."}
```

`human` and `model` are accepted aliases. Imports reject incomplete turns,
malformed JSON, unknown envelope identities, and mixed or reverted sessions
before the Pilsner database transaction is published. A single import is
bounded to 512 exchanges and 2 MiB of text. Tool calls, credentials, running
processes, attachments and provider runtime handles are deliberately excluded;
keep the original source if those details matter.

## Safe workflow

1. Stop or quiesce the source harness when it writes a database or live JSONL.
2. Run the command with `--dry-run` where supported and review the report.
3. Import into the intended registered checkout with `--workspace-id` when more
   than one workspace uses the same directory.
4. Confirm the new conversation and only then resume work in Pilsner.

The source remains untouched. Paseo snapshots additionally preserve queue order,
workspace identity, recoverable timeline rows and an atomic rollback record; see
the [Paseo migration reference](../crates/migration/README.md).
