# Android pairing dependency repair

The prior Android pairing attempt failed before app execution because Metro
could not resolve `@getpaseo/highlight`: the package source and symlink were
present, but `packages/highlight/dist/index.js` was absent. In the guarded
SSD slot, running

```
PILSNER_OFFLINE=1 scripts/meshify-run desktop243 bash -c   "cd apps/workspace && npm run build:highlight"
```

completed successfully and created the missing artifact. The symlinked
workspace package then contained `dist/index.js`, and a fresh Metro start
reported `packager-status:running` with no highlight resolution error.

A current-source Android launch could not be completed in this follow-up
because the previously running Pilsner243 emulator had exited before the
retry (`adb: device emulator-5700 not found`). Therefore this repair
qualifies the dependency blocker only; it does not claim pairing or device
behavior. No source workaround was added and no package was published.
