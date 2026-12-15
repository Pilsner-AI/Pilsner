# Codex conversation rewind

Use the rewind action on a user prompt, or inspect `pilsner --json logs AGENT`
and run `pilsner --key REQUEST_ID agent rewind from AGENT SEQUENCE`. Choose
the sequence of the first user message to retire. The host accepts completed
turn boundaries on idle Codex agents with no actionable queue. Steering within
a turn does not create another boundary. Repeating a confirmed request key
for the same boundary returns its receipt. For an uncertain result, see
recovery.md before taking further action.

`rewind_codex` uses the configured Codex app-server and expects a saved source
thread and a positive count of native turns to remove. The optional expected
source turn count must match before any fork is sent. A native turn can include
more than one user message; the caller is responsible for choosing the cut in
native turns and for keeping its local timeline in sync.

On legacy Codex versions before 0.156, Pilsner forks the original, verifies
the copy, then sends `thread/rollback` to the copy. On Codex 0.156 or newer,
and for paginated histories, Pilsner sends `thread/fork` with `beforeTurnId`.
The original is never sent to `thread/rollback`. Conversation rewind does
not roll back files, commands, or other changes made during the conversation.

`Confirmed` provides the original and new native IDs and the before and after
turn counts. The adapter independently reads the fork and checks the retained
ordered IDs, verifies ancestry if reported, and checks that the original is
unchanged. Only `Confirmed` should change the daemon's selected identity or
history. `NoEffect` is a failed preflight or a definite protocol rejection
before a fork succeeded. `Unknown` means a write may have happened; keep the
original identity and do not retry automatically. An unused fork may remain.
`verify_codex_source` checks the original and its expected count without
issuing a write, for an explicit reconciliation.

History and RPC deadlines are bounded. Unsupported or incomplete history fails
closed. The adapter has only been tested with synthetic app-server fixtures;
it has not been run on a real account or conversation.
