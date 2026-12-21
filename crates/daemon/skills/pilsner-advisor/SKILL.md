---
name: pilsner-advisor
description: Get an independent second opinion from a Pilsner agent about a specific engineering choice or diagnosis.
---

Identify the decision, constraints and evidence that would change the
answer. Use an existing suitable advisor when possible. For a new advisor,
choose a permitted provider and model from the host catalog and request
analysis only. Include the relevant file paths, observations and one
question. Keep secrets and unrelated conversation history out of the prompt.

Use `send_agent_prompt` with `activeTurnBehavior: "queue"` to avoid
interrupting existing work. Keep the returned ID for follow-up. Compare
the response against the actual code or reproduction, check the strongest
counterexample, and report the recommendation with any unresolved assumption.
