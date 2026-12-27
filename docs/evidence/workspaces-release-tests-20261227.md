# Release-mode workspace verification

The workspace crate passed its complete locked release-mode test suite from
the current checkout. The run used the SSD target directory with incremental
compilation disabled to keep build storage bounded.

Command:

```text
CARGO_TARGET_DIR=/srv/meshify-work/build/pilsner/target \
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
cargo test --locked --release -p pilsner-workspaces
```

Result: **29 library tests, 50 integration tests and doc tests passed; 0
failures**. The raw output is retained at
`/srv/meshify-work/build/pilsner/evidence/workspaces-release-tests-20261227.log`.
