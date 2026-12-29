# Distribution rehearsal, 2026-12-28

The local Linux release rehearsal used source commit
`6d49fb9cd57f2aa628230f70b6dc7a6b9929babd`, Rust 1.100.1 and isolated
Meshify SSD slots. The public release was inspected without credentials.
The rehearsal did not publish artifacts, move tags or use production keys.

The download catalog test initially failed on the root changelogs. Three
headings described the active 0.2.0 beta series, but the version planner
requires one entry. Both languages now retain all beta.1 through beta.3
notes in the beta.3 entry, and the app bundle uses the same content. The
catalog fixture, six release preparation scenarios, package verifier and
bundled release notes check passed after the repair.

The locked Rust release build produced seven Linux x86_64 executables. Two
packages from the same inputs compared byte for byte. The 51,294,880-byte
archive at `release/rc-6d49fb9c/pilsner-linux-x86_64-0.2.0-beta.3-6d49fb9c.tar.gz`
has SHA-256
`db45b6d40c7fc720fe8ed44e73a1a7c2225c20ff0f3a9ab84966060b248fa72d`.
The manifest lists five inventoried parity rows and no complete native,
external-integration or commercial qualification record for that commit.
An explicit `--production` invocation refused to create an output directory.

```text
production release blocked: 5 parity rows remain inventoried; native-qualification has no complete passing record for 6d49fb9cd57f2aa628230f70b6dc7a6b9929babd; external-integration has no complete passing record for 6d49fb9cd57f2aa628230f70b6dc7a6b9929babd; commercial-qualification has no complete passing record for 6d49fb9cd57f2aa628230f70b6dc7a6b9929babd
```

The private signer passed both tests, including refusal before opening
release credentials and preservation of its sequence on restart. Its
disposable rehearsal key signed this exact archive. An archived beta.1
updater verified the beta.3 metadata, staged and installed the candidate,
and ran the verified active executable, which reported `0.2.0-beta.3`.
Beta status requires the same explicit channel as installation.
All four signed updater integration tests passed. The opt-in rehearsal
packaged the seven release binaries into two fixture generations, selected
the upgraded generation, rolled back, and ran the selected CLI and
authenticated terminal worker after each switch.

The public GitHub catalog listed one downloadable beta: Linux x86_64
`pilsner-linux-x86_64-0.2.0-beta.3-1269e558.tar.gz`. The public download
page returned HTTP 200. An independent download matched GitHub's SHA-256
`295e28c7950864da47b6dd24cfb5e2616356d6c26182fee02ec6adbc4e6d4a3b`;
the archive contains seven executables and four legal/readme files.
The published archive predates this rehearsal.

The CI workflows run Linux checks (including container package smoke tests)
and dependency submission. The Electron configuration specifies Linux
desktop packages, signed and notarized macOS packages, and Windows installers;
the mobile configuration lists Android APK/AAB and iOS build targets. A
configuration is not a successful build or a signed artifact.

`DEPLOY-8BFFF76BB1B3` remains open. Current release install and update
qualification is still needed for Linux ARM64 and Linux desktop packaging,
Windows x64, macOS ARM64 and x64, iOS and Android. This run does not qualify
Apple notarization, store distribution, channel-specific desktop update
manifests or versioned container publication. Stable publication needs the
remaining parity checks, exact-commit native, external integration and
commercial evidence, and production review and signing. Upstream-specific
Paseo npm and store automation is tracked separately in
[deployment exclusions](upstream-deployment-exclusions-20261227.md).

Raw logs and the independently downloaded archive are in
`/srv/meshify-work/build/pilsner/evidence/distribution-20261228/`.
See `exact-head-package.log`, `changelog-repair-final.log`,
`production-gate.log`, `offline-signer.log`,
`signed-current-archive-beta.log`, `signed-install-rollback.log` and
`public-artifact.log`.
