---
name: pilsner-handoff
description: Transfer an in-progress Pilsner task or a specific follow-up to an existing agent without duplicating the work.
---

Resolve the recipient by agent ID and check its workspace and current
activity. If several agents share a title, do not choose by title alone.
Include the requested outcome, branch or checkout, completed changes,
commands already run, open questions and the next concrete action.
Identify any shared files that should have one writer.

Use the companion's `send_agent_prompt` or
`pilsner send AGENT_ID --prompt-file - --behavior queue --no-wait` with
the handoff on stdin. Keep the inherited sender identity. Queue behind an
active turn unless the user asked to redirect or interrupt it.

Record the message receipt. If delivery is unclear, check the queue and
recent history before retrying. Report whether the handoff was accepted,
held for review or completed; acceptance alone does not transfer an
external approval or prove the task finished.
