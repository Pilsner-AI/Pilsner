# Meshify development storage

Use the existing projects/build layout on the Meshify SSD. The physical
work area is /srv/meshify/.meshify-work. Its /srv/meshify-work bind mount
names the same inodes. The launcher accepts either path and normalizes it to
the SSD path before opening the build sandbox. Never create a project at
the volume root, use the boot disk for output or follow a missing mount.

| Relative to /srv/meshify/.meshify-work | Contents |
| --- | --- |
| projects/pilsner | Private checkout and Git worktree registry |
| build/pilsner | Cargo targets, registry, tools, worktrees, frozen sources, packages, exports and evidence |
| cache/pilsner/state/SLOT | Isolated profiles, npm, XDG, host and client state |
| cache/pilsner/scratch/SLOT | Backing for /tmp and /var/tmp in the sandbox |
| cache/pilsner/docker | Private packaging engine, volumes, sockets, image layers and logs |
| private/pilsner | Deployment identity, masked on both mount paths during tests |

From the checkout or a registered worktree, run commands through the absolute
launcher. It checks the mount and device before creating state and makes the
boot filesystem read-only inside the command. A slot is a short identifier,
such as core, application, engine, business or export02. Keep one slot per
concurrent build tree.

The launcher reads each checkout's `rust-toolchain.toml` and `.node-version`.
It selects matching SSD installations from `build/pilsner/tools`.
Current integration uses Rust 1.100.1 and Node 26.15.0 with npm 11.21.3.
Verify `rustc --version` and `node --version` inside the slot before testing;
older worktrees can target different releases. These are build tools, not
additional host dependencies.

For Android qualification, keep the SDK, Gradle user home, AVD and native
project copy under `build/pilsner/`. Set `PILSNER_ANDROID_EMULATOR=1` together
with `PILSNER_OFFLINE=1` on the launcher to pass only the KVM device to the
emulator. Start ADB, the emulator and its fixture host in that same launcher
invocation. Separate launcher invocations get independent loopback networks.
Use `APP_VARIANT=development` for the separate `app.pilsner.mobile.debug`
identity, even when building a release-mode bundle for the emulator.

Use a dedicated slot for each independent Cargo workspace or feature set.
Start the launcher inside the intended checkout. Cargo targets go in
`build/pilsner/cargo/SLOT` on main and
`build/pilsner/cargo/worktrees/TREE/SLOT` in a linked tree. Both use the
SSD registry in `cargo/home`. The names home and worktrees are reserved.
Use the launcher's CARGO_TARGET_DIR for binary paths inside a worker.
Do not pass another checkout's manifest to a running build environment.
In particular, do not build isolated Community packages in the managed-host
slot. Its native client-engine library has a shared filename and a different
dependency graph. For example:

    cd /srv/meshify/.meshify-work/projects/pilsner
    scripts/meshify-run core python3 -B scripts/ci/check_storage.py --development
    scripts/meshify-run core cargo build --locked --workspace
    PILSNER_OFFLINE=1 scripts/meshify-run core cargo test --locked --workspace
    PILSNER_OFFLINE=1 scripts/meshify-run core python3 tests/host_journey.py /srv/meshify/.meshify-work/build/pilsner/cargo/core/debug/pilsner

The development check needs no Docker service. It verifies the mount, the
read-only boot volume, system socket isolation and the underlying directories
for the profile, caches, temporary files, Cargo output and host state.
The offline flag limits the process network namespace to loopback. The launcher
masks the real user profile and system Docker socket. Do not override storage
variables or use unwrapped shell redirection for logs. Run Git transport with
the private GitHub App launcher outside the test namespace. The remote is
`https://github.com/Pilsner-AI/Pilsner-Private.git`. The older deploy key
is not required. The App launcher reads the local registration on the SSD,
requests an installation token scoped to this repository and keeps Git
credentials out of the checkout, command arguments and ordinary build jobs.

For shell-only tooling construct the complete command from literal arguments
with an argument quoting library such as Python's `shlex.join`. Treat a whole
script as one argument to a shell **inside** the launcher. Outer-shell
substitution runs before the mount guard, even when the command it generates
would have used the launcher. Use argv-based directory and process queries.

    bash /srv/meshify/.meshify-work/private/pilsner/github-app/run status
    bash /srv/meshify/.meshify-work/private/pilsner/github-app/run git fetch origin main
    bash /srv/meshify/.meshify-work/private/pilsner/github-app/run git push origin main
    bash /srv/meshify/.meshify-work/private/pilsner/github-app/run gh run list --limit 4

The frozen npm package benchmark needs its own PID and network namespaces.
Use `scripts/meshify-run pkgbench --package-benchmark BINARY DIR_0213 DIR_0201 TRIALS OUTPUT`
from the checkout. The launcher checks that both frozen package trees, the
release binary and its matching terminal worker are on this volume. Point
OUTPUT at a new file directly in `/srv/meshify/.meshify-work/build/pilsner/evidence`.
The launcher saves per-trial reports and failures alongside it as OUTPUT.log.
The probe is built in the normal guarded slot. Only read-only tools and
fixtures and a private scratch directory are mounted for the comparison.
Do not nest `benchmarks/run.sh` in the regular development sandbox.

For local packaging only, start the temporary engine from a trusted checkout.
The engine helper is a host operation and uses systemd-run. It does not install
a persistent service or change the system daemon. Stop it after the job.

    scripts/meshify-engine start
    scripts/meshify-run core python3 -B scripts/ci/check_storage.py
    PILSNER_OFFLINE=1 scripts/meshify-run core python3 -B scripts/ci/hub_postgres.py
    scripts/meshify-run core bash scripts/ci/export.sh
    scripts/meshify-engine stop

The engine has a read-only system filesystem with a single writable project
directory. It starts a private containerd in the same mount namespace. The
default network bridge and firewall changes are disabled. Its three-hour
runtime limit is a fallback, not a substitute for stopping it. Startup
checks the private socket's Docker ping endpoint because the listener can
appear before the image store is ready. Only use the
engine with trusted workloads. Do not run customer or provider code there.
The local CI check rejects a missing engine, a different socket, temporary
storage on the boot drive, or an unexpected Docker data root. Other machines
use their own runner configuration.

The PostgreSQL fixture expects postgres:16.16-alpine in the private engine.
It disables container networking, uses a private Unix socket, and creates a
fresh database for each isolated test. Check for one PASS line per entry in
`CASES` and a zero exit status, including cleanup, before recording qualification.
