# First-party settings and ACP catalog compatibility

Chromium passed all eight cases with no skips or retries. The current host
was a locked Rust build of `834af34c`. The historical compatibility case
used the cached published Paseo daemon `0.8.0` with a disposable home and
a synthetic loopback-only Goose ACP process.

- WEB-303E136EAFAD: The first-party Workspaces link opens its own settings
  screen with plugins disabled. Metadata instructions save to the host and
  survive a browser reload. The screen has no plugin disable control.
  This qualifies the native replacement; arbitrary built-in JavaScript
  plugin bundles were not run.
- WEB-E9BFEC86E0D4: Current hosts register Junie, fx, Hoplite and Goose
  from the catalog. Hoplite add, remove and re-add work in both themes.
  Hoplite is absent from the model picker before opt-in. The older host
  shows the Hoplite upgrade message without changing its config, then
  accepts Goose through the legacy `extends: "acp"` configuration with
  command `["goose", "acp"]`.

No plugin was installed and no vendor account was used. Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-225`:
`final.json`, `final.log`, `final-artifacts`, and `rust.log`.
