# Atomic composer queue handoff

The Rust host commits an admitted prompt and running status in one storage transaction. The baseline browser trace showed that the socket nevertheless delivered `agent_update:running` immediately before `agent_stream:user_message` after paused promotion. The browser could render the working footer while the promoted prompt still appeared only in the queue. The subscriber now delivers the committed user row before sending the corresponding directory state; the Chromium journey asserts this frame order as well as the rendered handoff.

Auto-dequeue needed a second change. When a successful turn has an eligible queued follow-up, the storage transaction already records a deferred finish. The host now derives the existing `nextTurnPending` protocol hint from that state for both the completion event and the initializing agent snapshot. The event hint is live-only and is omitted from historical replay. Storage coverage verifies that it is present while the next turn is pending and clears when the last follow-up is removed.

The isolated SSD build produced a fresh CLI and neighboring terminal worker. The storage regression test passed. Chromium used a static app export, a real Rust daemon, and the existing deterministic Mock provider. All ten composer queue cases and the separate permission notification passed together in 1.3 minutes. The atomic journey covers Send now from pause, automatic dequeue, and Send now while scrolled up (WEB-DE8ED2309FE2).

A separate Chromium journey verifies that a pending plan sends an OS notification through the app's browser notification adapter and that deciding the plan clears the pending request. This checks the permission notification without requiring the missing plugin example or a plugin settings mutation. It does not qualify the plugin-specific notification settings scenarios.

The SSD evidence directory is `browser-159-queue`: `baseline.log`, `reordered.log`, `continuity.log`, `final.log`, and `notification.log`.
