# Standalone web and listener deployment

The standalone CLI and worker share the same launch resolution. A `--listen` argument takes precedence over `PILSNER_LISTEN`, then the saved `listen` value. Pilsner accepts one numeric TCP address, including bracketed IPv6 and port zero. A nonloopback address still requires saved `allowRemote` and a password. Managed desktop launches still require loopback. A malformed override fails instead of falling back. Bare `PORT`, multiple listeners, and Unix socket listener syntax are not supported by this change.

`PILSNER_HOSTNAMES` adds patterns to the saved `hostnames` list. `PILSNER_ALLOWED_HOSTS` is the alias when the primary variable is absent. The list permits exact names and dot-prefixed suffixes; `true` allows any syntactically valid hostname. Localhost names and numeric IPs remain valid. Saved changes apply on reload without discarding the deployment patterns. When serving web assets, the hostname policy also applies with no explicit list.

The web UI is disabled by default. `PILSNER_WEB_UI_ENABLED` takes precedence over saved `webUi.enabled`. When enabled, `PILSNER_WEB_UI_DIST_DIR` takes precedence over `webUi.distDir`, with `web` under the selected home as the default. Resolve relative config and environment directories against the selected home. Explicit `--web PATH` enables serving and takes precedence over both variables. The directory must contain a regular `index.html`; missing assets and directories overlapping private host storage fail preflight. Install assets as a dedicated static distribution. This work does not package a web build into the Rust executable.

Example for a private home whose `web` directory already contains the release assets:

```json
{
  "listen": "127.0.0.1:7878",
  "hostnames": ["workstation.example.test"],
  "webUi": { "enabled": true, "distDir": "web" },
  "relayEnabled": false
}
```

Changes to listen or web settings require restart. Reload reports the affected field as override controlled when a launch option owns it. `PILSNER_RELAY_ENABLED` controls foreground deployments, while managed starts continue to use the saved relay setting. A foreground override disables live relay edits and is reported when the saved relay value changes. No `PASEO_*` variable is inherited from the shell.

| Evidence area | Ledger rows |
| --- | --- |
| Listen selection and authorization | CONFIG-F8AF747A3B14 |
| Hostname deployment list and alias | CONFIG-64378624BD0F, CONFIG-EFBE5B0F2158 |
| Web enablement and distribution directory | CONFIG-2011D784566D, CONFIG-92C1188588F8 |
| Foreground versus managed relay | CONFIG-8ACB8FFC07A6, CONFIG-C5DB1ABF6446 |
| Saved configuration example | CONFIG-9CE8BE0F846F |

The reference is Paseo `78ce8ef31e010c3aaa8045b946b644d2a57e6db1`, `public-docs/configuration.md` and `packages/server/src/server/config.ts`. Two deliberate differences remain: no trusted proxy environment switch (Rust does not interpret forwarding headers for address or authority), and no plaintext server password environment override. The existing `PILSNER_PASSWORD` authenticates CLI connections; host passwords use a private file or `daemon set-password`. The existing CLI supports `PILSNER_HOME` and `PILSNER_HOST`.

With the Meshify SSD launcher and loopback-only networking, the CLI built successfully and the following journeys passed:

- `tests/host_deployment_journey.py`: environment, file and flag precedence; live hostname union; refused remote bind and unsafe replacement; foreground versus managed relay verified over the owner socket.
- `tests/onboard_voice_hostnames_cli_journey.py`, `tests/daemon_config_cli_journey.py`, and `tests/onboard_cli_journey.py`: host header validation, live reload, config roundtrip and isolation, and the existing `PILSNER_HOME` behavior (CONFIG-215ED2BABF3B).
- `tests/daemon_status_cli_journey.py` and `tests/daemon_password_journey.py`: authenticated remote CLI target selection and password behavior, including password verifier privacy, rotation and restart. These qualify the existing client equivalents in CONFIG-1DA13535627C and the client side of CONFIG-28059ED907AF.
- `cargo test --locked -p pilsner-daemon --test web_assets`: static asset content types, HEAD and Range handling, SPA navigation and daemon route precedence.
