# Claude Code workflows against a loopback model

These checks use Claude Code 2.1.312 with a disposable configuration and
project on the offline workstation. The actual CLI talks to the fixture's
Anthropic Messages endpoint through `ANTHROPIC_BASE_URL`. The key is a
dummy string. The fixture supplies deterministic model text and tool calls;
Claude Code owns plan files, permission callbacks, file reads and writes,
workflow execution, and the native workflow journal.

| Pinned case | Coverage |
| --- | --- |
| `WEB-6D51B2B15811` plan approval | The owner can read a pending native plan across reload. Dismiss denies the native tool and leaves README unchanged. Implement approves the plan; a separate native Write approval lets Claude add the exact line. After daemon restart, expanding the completed turns shows the rejected and approved cards, with the rejected plan collapsed and the approved plan expanded. |
| `WEB-F7814E13DD36` project inspection | The browser approves one native Workflow call. A workflow child reads four synthetic project files. The generic child pane shows the native report's four sections before and after daemon restart, without showing the workflow script or child prompt. |

Before the plan fix, the owner received a live approval event with plan
Markdown, then a timeline response replaced it with a pending permission
that had no Markdown. The timeline response now applies the same local owner
check as the agent detail response. Explicit native plan decisions now store
Markdown separately from the resolution event. Only an authorized local
owner using the Claude plan history capability receives a rendered plan.
Permission activity, generic history, and password-authenticated history
do not receive that text.

Workflow reports use the parent's existing scoped child-history API. Claude's
session, tool call, task and run must match the bounded journal read. The
report is stored as child text, without the journal path or raw native frames.
The schema 33 to 34 test preserves existing Codex child rows and checks that
deleting a timeline event cascades to its private plan. Hosted inference,
authentication, and model quality are outside this run.

Workstation evidence: `claude-live-231-final-browser.log`,
`claude-live-231-history-permissions.log`, `claude-live-231-provider-storage.log`,
and `claude-live-231-journal-test.log`.

Inside the offline launcher, pass a built host and a disposable vendor binary:

```bash
node apps/workspace/scripts/smoke-real-claude-workflows.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CLAUDE"
python3 -B tests/claude_permissions_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```
