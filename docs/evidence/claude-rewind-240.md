# Claude conversation and file rewind

`WEB-308C8A32AD40` passed with Claude Code 2.1.312 and a deterministic
Anthropic Messages service on loopback. The disposable provider used a
fresh configuration, an isolated checkout and a dummy key. Chromium used
the same app source as the base revision; the host and terminal worker
were rebuilt from this worktree with Rust 1.100.1.

Rewinding the first turn cleared the browser conversation and native
session. The next turn started a new native session with empty model
history. The test then asked Claude to create `qa.txt` through its own
Write tool. Combined rewind used Claude's `rewind_files` preview and
restore commands to remove that file. The original conversation is
left intact on disk; Pilsner adopts an independent native transcript
containing only the retained turns. The next prompt and a second prompt
after daemon restart both resumed that branch, without the retired turn
in the model request.

The fixture also confirmed that invalid or retired prompt references,
a manual file edit, and a symlink to a file outside the checkout were
refused. A separate run dropped Claude's successful file restore reply:
the restore occurred, but the original session and unresolved operation
survived restart, and Pilsner blocked another rewind and refused to mark
the original checkout intact.

Combined rewind currently accepts verified native Write creations under
the registered checkout. It refuses overwrites, unsupported tools and
ambiguous transcript histories. No hosted inference or account
authentication was exercised.

Inside the offline launcher:

```bash
node apps/workspace/scripts/smoke-real-claude-workflows.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CLAUDE" --rewind-only
node apps/workspace/scripts/smoke-real-claude-workflows.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CLAUDE" --rewind-interrupt-only
```

Workstation logs: `claude-rewind-240-provider-build.log`,
`claude-rewind-240-rewind.log` and `claude-rewind-240-rewind-interrupt.log`.
