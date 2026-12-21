# Frozen Paseo host qualification

The fixture starts the unmodified TypeScript daemon worker from each frozen
source commit, using a fresh home, a loopback port, and no provider tools on
`PATH`. It tests wrong-password rejection, protocol v1 login, provider
discovery, inspection of a dirty synthetic Git checkout, and the empty project
inventory. It checks both framing capabilities and round-trips a compressible
4,500-byte request ID through the frozen host. The startup probe waits for
`/ws` to accept an upgrade; an open TCP
port alone can still return HTTP 503 during initialization.

| Release | Frozen source commit | Result |
| --- | --- | --- |
| 0.20.1 | `ccec0727196aa4790a681349656ac01bdd51100e` | PASS |
| 0.21.3 | `78ce8ef31e010c3aaa8045b946b644d2a57e6db1` | PASS |

Both returned three provider records, no enabled ready providers, the expected
branch and dirty state, and no projects. These runs do not qualify provider
execution, relay, native UI, or connection to an existing installation.

For a repeat, stage each commit with runtime dependencies matching that
release. The command below uses the workstation's existing cached runtime
dependencies and TS loader. Adjust the dependency cache locations if they move.
No benchmark homes or other data are used.

```bash
PILSNER_OFFLINE=1 /srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run frozen bash -c '
set -euo pipefail
base=/srv/meshify/.meshify-work/build/pilsner
stage=$(mktemp -d "$base/frozen-source.XXXXXXXX")
for spec in 0.20.1:paseo-0.20.1:ccec0727196aa4790a681349656ac01bdd51100e 0.21.3:paseo:78ce8ef31e010c3aaa8045b946b644d2a57e6db1; do
  IFS=: read -r version source commit <<< "$spec"
  mkdir -p "$stage/$version"
  git -C "$base/upstream/$source" archive "$commit" | tar -x -C "$stage/$version"
  cp -a --reflink=auto "$base/benchmarks/enterprise-bench.uPl6eoHK/$version/node_modules" "$stage/$version/"
  for dep in tsx esbuild @esbuild get-tsconfig resolve-pkg-maps; do
    if [ ! -e "$stage/$version/node_modules/$dep" ]; then
      cp -a --reflink=auto "$base/tmp/application-clean-install.QyDIpD/node_modules/$dep" "$stage/$version/node_modules/$dep"
    fi
  done
done
cargo build --locked -p pilsner-client --example frozen_host
python3 -B tests/frozen_host.py "$stage" "$CARGO_TARGET_DIR/debug/examples/frozen_host"
'
```
