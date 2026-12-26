# Frozen timeline lifecycle and tool frames

A disposable Rust host ran synthetic Codex App Server and Hoplite ACP
providers. The fixture captured the host's WebSocket frames in legacy
and modern owned timeline views. The frozen Paseo 0.20.1
(`ccec0727`) and 0.21.3 (`78ce8ef3`) outbound message schemas decoded
the same captured frames in both views.

The decoded live stream included `thread_started`, `turn_started`, `assistant_message`,
`turn_completed`, `turn_failed`, and `turn_canceled`. The failure retained
its public message and the cancellation reported `stopped`. A normalized
Hoplite tool appeared as running and then completed under the same public
call ID. A canonical history request returned those same two states.
Unrelated provider fields and the raw tool ID did not appear in the capture.

Each turn started exactly once. The durable turn ID matched the canonical
user message and terminal event for all three outcomes in both views.
The fixture does not qualify `assistant_chunk`. It
is a separate voice message; no producer was observed in Rust or either
pinned server. The assistant text in this run was an `assistant_message`
timeline item.

Run `tests/timeline_lifecycle_journey.py` with a built host and a new capture
path, then run `tests/timeline_lifecycle_codec.mjs` with the dependency root,
both pinned checkouts and the capture. Logs and capture are in
`/srv/meshify/.meshify-work/build/pilsner/evidence` under
`host-156-integrated.log` (the lifecycle steps) and `host-156-integrated.json`.
