# Workspace preferences on the Rust host

At `8a1eb44b`, Chromium passed 12 distinct cases with one worker and no
retries: both Codex mode preferences, both cross-host project selections,
both model-memory scenarios, the unavailable-provider recovery case, the
native Rust restart case, and four same-directory ownership cases covering
tab isolation, default model, running state, and permission state.

The fixtures use guarded synthetic providers and an authenticated secondary
host. The project-ready, host-unavailable case uses a real executable
available only relative to the project. The restart case pauses an actual
Rust-backed mock turn, restarts the isolated host, and checks that the
agent remains in its own workspace and sibling workspaces have no loader.

Three original cases remain outside the qualification: legacy Node JSON
migration, automatic workspace title generation from the prompt, and
cross-workspace parentage. The latter fixture uses a reserved label and the
Rust creation path does not authorize that relationship.

Reports are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`model-preferences-qualified.json` (11 passed, one legacy skip),
`model-preferences-memory-final.json` (both passed, including the split
catalog case), and `model-preferences-baseline.json` (original failures).
