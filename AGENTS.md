# Pilsner development

On the Meshify workstation the checkout is /srv/meshify/.meshify-work/projects/pilsner.
All output, profiles, temporary files, dependencies, logs, development identities
and container layers must stay on /srv/meshify, in the Pilsner-specific
projects, build, cache and private directories in .meshify-work. Never write to
the boot drive or put project folders directly at the SSD root.
Check the mount before any write. Use the absolute checkout scripts/meshify-run
launcher for every build, script and test, including in agent worktrees.
Example: scripts/meshify-run core cargo test --locked --workspace.
Set PILSNER_OFFLINE=1 before the launcher for loopback-only qualification.
Use a distinct slot for each worker. Run the launcher from inside its worktree;
use CARGO_TARGET_DIR from that invocation to locate binaries. Never use the
system Docker socket.
Pass an argument array to the launcher. If a tool requires a shell string,
single-quote every argument, including the full body of any inline script.
Never let the outer shell expand substitutions, redirects or pipelines;
run the entire script inside the storage sandbox.
See docs/workstation.md. Use login:false and /bin/bash for tool shells.

Read docs/tasks.md, docs/progress.md, docs/backlog.md and docs/decisions.md.
Update tasks.md on handoff and record verification in progress.md.
The private integration branch is main. Assign independent GPT-6.2-Sol tasks in
isolated worktrees. The coordinator owns integration, root manifests and lockfiles,
and verifies changes before pushing. No release publishing from development jobs.

Run Rust 1.100.1. Keep test homes and ports isolated from real user services. Never
start a developer's provider, access a real agent transcript, replace a checkout,
or modify an existing Paseo installation in a fixture. Test with temporary homes,
synthetic providers and loopback ports. Never put credentials or release keys in Git.

Community must resolve and build without enterprise/ or commercial/. Original core
uses FSL-1.1-ALv2. Preserve attribution for upstream code; mark modified files.
Public SDK and wire contracts use Apache-2.0. Do not copy AGPL importer code.
Capture observed evidence and limitations; a fixture is not live qualification.
