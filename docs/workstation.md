# Meshify development storage

All Pilsner data on this workstation belongs under /srv/meshify/pilsner,
on the separate Meshify logical volume. The boot drive is not build storage.
The earlier /srv/meshify-work paths are compatibility links to this tree.

| Path relative to /srv/meshify/pilsner | Contents |
| --- | --- |
| checkout | Private main checkout and worktree registry |
| build | Cargo targets and registry, worktrees, upstream sources, packages, exports, evidence |
| state/SLOT | Isolated profile, npm cache, XDG directories, client and daemon state |
| scratch/SLOT | Backing for /tmp and /var/tmp inside the launcher |
| docker | Local packaging engine, managed containerd, image layers, volumes, sockets and logs |
| private | Restricted Git deployment identity, masked from test processes |

From the checkout or a registered worktree, run commands through the absolute
launcher. It checks the mount and device before creating state and makes the
boot filesystem read-only inside the command. A slot is a short identifier,
such as core, application, engine, business or export02. Keep one slot per
concurrent build tree.

Use a dedicated slot for each independent Cargo workspace or feature set.
In particular, do not build isolated Community packages in the managed-host
slot. Its native client-engine library has a shared filename and a different
dependency graph. For example:

    cd /srv/meshify/pilsner/checkout
    scripts/meshify-run core python3 -B scripts/ci/check_storage.py --development
    scripts/meshify-run core cargo build --locked --workspace
    PILSNER_OFFLINE=1 scripts/meshify-run core cargo test --locked --workspace
    PILSNER_OFFLINE=1 scripts/meshify-run core python3 tests/host_journey.py /srv/meshify/pilsner/build/cargo/core/debug/pilsner

The development check needs no Docker service. It verifies the mount, the
read-only boot volume, system socket isolation and the underlying directories
for the profile, caches, temporary files, Cargo output and host state.
The offline flag limits the process network namespace to loopback. The launcher
masks the real user profile and system Docker socket. Do not override storage
variables or use unwrapped shell redirection for logs. Run Git transport with
the dedicated checkout-local SSH configuration outside the test namespace.

The frozen npm package benchmark needs its own PID and network namespaces.
Use `scripts/meshify-run pkgbench --package-benchmark BINARY DIR_0213 DIR_0201 TRIALS OUTPUT`
from the checkout. The launcher checks that both frozen package trees, the
release binary and its matching terminal worker are on this volume. Point
OUTPUT at a new file directly in `/srv/meshify/pilsner/build/evidence`.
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
runtime limit is a fallback, not a substitute for stopping it. Only use the
engine with trusted workloads. Do not run customer or provider code there.
The local CI check rejects a missing engine, a different socket, temporary
storage on the boot drive, or an unexpected Docker data root. Other machines
use their own runner configuration.

The PostgreSQL fixture expects postgres:16.16-alpine in the private engine.
It disables container networking, uses a private Unix socket, and creates a
fresh database for each isolated test. Check for five PASS lines and a zero
exit status, including cleanup, before recording qualification.
