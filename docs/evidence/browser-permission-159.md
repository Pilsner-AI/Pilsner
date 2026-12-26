# Live plan approval

Both Paseo pins (main `78ce8ef31e010c3aaa8045b946b644d2a57e6db1` and 0.20.1 `ccec072`) keep the synthetic plan prompt pending and show Implement and Dismiss. Rust now uses its regular bounded permission listener for that fixture. The same decision round trip processes approval, denial, cancellation and expiry; the fixture no longer acknowledges arbitrary permission IDs. The approved mock emits its synthetic completion response without creating a second plan card.

Native Claude `ExitPlanMode` now projects a plan approval. The request retains the native input privately; an authorized owner can read the plan text while it is pending, including on agent refetch. Approval delivers the original input to the matching native callback. The plan body and arbitrary native input stay out of persisted permission activity and Debug output. A similarly named MCP tool does not become a plan. Plans are not granted by automatic tool policy.

The isolated Rust CLI and neighboring terminal worker built successfully. The provider permission tests and runtime permission integration test passed. A Python process implementing Claude's stdio protocol verified the exact native approval, owner socket projection and refetch, and redaction from durable logs, alongside native denial, questions, withdrawal, and restart. No live provider was contacted.

Chromium used a static app export and an actual Rust daemon in a dedicated SSD slot. A seven-case run passed all six `plan-card-markdown.spec.ts` cases (WEB-453EAE488FEF) and the Mock-backed `codex-plan-approval.spec.ts` case (WEB-196C825E9342). The project badge (WEB-07888BAF4F1A), same-directory pending-permission indicator, and queue hold/cancel cases passed together. Their fixtures cancel the held turns before disposing of the workspace; the working badge uses an available Rust Mock model.

Two notification settings cases did not reach permission handling: one requires a plugin example absent in this checkout, and the other encounters an unsupported host settings mutation. The real-provider browser suites were not run; a passing Mock plan ceremony is not qualification of Codex's native plan-turn implementation or the cross-provider permission-steering scenarios.

Logs and traces are in the SSD evidence directory `browser-159-permission`, including `final.log` and `workspaces.log`.

The broader composer queue run passed eight of ten cases. Its second client lacked the Rust test bridge; installing the same origin-bound bridge for that context made the case pass on retest (`two-client.log`). The remaining atomic queue-to-transcript transition case still reports a frame where the running indicator precedes the promoted timeline row (`approval.log`).
