# Assistant images and tool overview

On 2026-12-26, the encoded image regression reproduced against a loopback
Rust daemon with the `web-162-local-host` browser export. The real WebSocket
request already contained the decoded absolute filename (spaces and Cyrillic
intact) and the registered workspace as its cwd. The image remained at the
640-by-640 placeholder because the file bridge required relative paths.

The bridge now strips the existing grant from absolute file reads before
running the normal path and filesystem checks. The daemon does not decode
percent escapes. A literal `%20` is part of the filename. Directory listing,
mutations and download tickets keep their prior path rules. The file transfer
journey checks both legacy and streaming reads and refuses a separate
registered workspace, traversal, a symlink, and a reserved staging name.
The download and file watch journeys passed, and both frozen clients decoded
binary transfers, including large reads and concurrent ping. Formatting and
strict Clippy for the workspace bridge passed.

All 11 assistant image Chromium cases passed together in 50.9 seconds using
the rebuilt daemon on the `0f3e6caf` base and the shared browser cleanup.
The run also covered pagination, remount, zoom and pan, image geometry,
same-path revisions, near-10 MiB transfers, late image completion and
conditional reads. No live providers or external services were used.

The structured timeline journey captured Codex, ACP and Mock frames from a
real daemon. Both frozen Paseo clients decoded the tool states and stable
call IDs, plan and todo items, the parent sub-agent card, canonical and
projected history, and scoped running and idle updates. A separate observer
received no scoped frames.

All eight tool overview Chromium cases passed together in 47.8 seconds
against the Rust Mock stream (integration commits `b9e7ce7f` and
`1cf3f7d9`). The production export had no React profiler counters. The
profiling run used `PASEO_WEB_PROFILING=1` and the normal static packaging
assets, including `pilsner-engine.wasm` and `pilsner-worker.js`. In the
expanded-turn case, a pointer trace showed that the ambiguous Read selector
clicked the Thinking button, whose prose contained "read". Selecting the
exact accessible Read button exercised the intended disclosure and motion
checks without altering the app UI.
