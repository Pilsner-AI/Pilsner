# Codex model selection across workspace creation

`WEB-3B579B0BD038` passed in Chromium on the Rust host and browser build
from 0e433506, with no retries. Codex 0.172.0 supplied its own model
catalog. The test selected GPT-6 Astra twice from the new-workspace
composer. Both new workspaces had an agent with the selected model.
The picker and saved preference retained the selection after both turns.

The two requests reaching the loopback Responses endpoint both specified
`gpt-6-astra`. It returned different markers, which appeared in the
corresponding chats. The test waits for the native turns to finish before
archiving their workspaces: showing the final text can precede the
completion event. No hosted inference or existing subscription was used.

Run `new-workspace-model-memory.real.spec.ts` in the real-provider
Playwright project with an absolute `CODEX_TEST_BINARY` and the offline
launcher. Workstation evidence: `astra-240.log`, `astra-240.json`,
`astra-240-artifacts` and `astra-types-240.log`.
