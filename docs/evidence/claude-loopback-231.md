# Claude Code workflows against a loopback model

These checks use Claude Code 2.1.312 with a disposable configuration and
project on the offline workstation. The actual CLI talks to the fixture's
Anthropic Messages endpoint through `ANTHROPIC_BASE_URL`. The key is a
dummy string. The fixture supplies deterministic model text and tool calls;
Claude Code owns plan files, permission callbacks, file reads and writes,
workflow execution, and the native workflow journal.

| Pinned case | Coverage |
| --- | --- |
| `WEB-6D51B2B15811` plan approval | The owner can read a pending native plan across a browser reload. Dismiss returns a native tool denial and leaves README unchanged. Implement allows the plan, then the test separately approves Claude's native Write request and verifies the exact added line. |
| `WEB-F7814E13DD36` project inspection | The browser approves one native Workflow call. A workflow child reads four synthetic project files and returns a report, recorded in Claude's workflow journal. The parent reply appears after the report exists. |

Before the plan fix, the owner received a live approval event with plan
Markdown, then a timeline response replaced it with a pending permission
that had no Markdown. The timeline response now applies the same local owner
check as the agent detail response. Plan text remains absent from persisted
permission activity and ordinary logs.

The pinned cases are only partially covered. The timeline still does not
show collapsible resolved Claude plans after daemon restart. Pilsner does
not route completed Claude workflows into its generic provider-child detail
pane; the inspection fixture verifies the report in native workflow output.
Hosted inference, authentication, and model quality are outside this run.

Inside the offline launcher, pass a built host and a disposable vendor binary:

```bash
node apps/workspace/scripts/smoke-real-claude-workflows.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CLAUDE"
python3 -B tests/claude_permissions_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```
