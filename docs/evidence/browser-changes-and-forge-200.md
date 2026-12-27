# Changes, pull requests, and merge archive on Rust

An isolated Chromium run against the Rust host used real temporary Git
repositories and a read-only synthetic forge. The final run finished with
73 passes, three skips, and no failures or retries.

| Spec | Passed | Failed | Skipped |
| --- | ---: | ---: | ---: |
| `changes-pane.spec.ts` | 66 | 0 | 3 |
| `pr-pane.spec.ts` | 6 | 0 | 0 |
| `auto-archive-after-merge.spec.ts` | 1 | 0 | 0 |

Changes covered one-body refreshes, externally changed checkout state, exact
base selection, bounded scrolling across 2,000 files, editing and reopening
the same file through a symlink alias, and a first push with the upstream set
on a real bare remote. The offline Git shim accepted only the fixture's
approved HTTPS URL. The legacy non-origin transfer case remains skipped because
Rust requires a single trusted origin.

The final run includes three previously failing subfolder cases:
file actions, folder actions and drag to chat, and reopening a retained file.
The root symlink regression also passed. The two legacy cases that expect
parent or sibling files are skipped on Rust and retain their original
assertions on the legacy host. Subfolder comparison only reads staged and
pending changes under the registered path; it does not enable Git writes,
history, or forge operations on the parent repository.

PR pane covered open, merged, closed and draft requests, mixed checks,
and activity comments. The synthetic CLI did not contact a service or use
credentials. The original live auto-archive spec was unchanged and unrun.

The local merge fixture pushed through a bare repository and checked the
merge parent. The Rust watcher archived a clean detached checkout with the
setting enabled and the exact head reported merged. With the setting off,
the request open, an approval pending, or untracked data present, the
workspace stayed active. Manual restore recovered the worktree and agent;
a later refresh did not archive it again. The storage suite verified queued
work refusal, per-agent authorization, and latch persistence after reopening
the database, while another merged head remained eligible.

Artifacts are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`changes-nested-and-forge-final.json` is the final integrated run;
`forge-changes-qualified.json` is the preceding integrated browser run;
`changes-pane-parallel.json` is the 56-pass baseline.
`forge-topics-checks.log` and `changes-forge-rust-final-v2.log` contain
the 39 archive, migration, forge, checkout, diff wire, and creation tests.
The Rust workspace build, scoped strict Clippy, and app type checking also passed.
`changes-nested-browser-v2.json` records the subfolder and symlink cases.
`changes-nested-rust.log` covers parent and adjacent registration exclusion,
cross-boundary renames, symlinks, and revision and root refusal, as well as
the existing checkout and wire regressions. `changes-nested-final-checks.log`
records strict Clippy and four forge scope and refresh checks.
