# Bundled provider qualification

This record covers the bundled first-party registrations in `docs/parity.json`.
It is a local SSD-backed qualification on the fixed Pilsner checkout, not a
claim that vendor accounts or native mobile platforms were qualified.

Commands:

```text
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence cargo +1.100.1 test --locked -p pilsner-usage -p pilsner-providers -p pilsner-catalog -p pilsner-tunnels
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence cargo +1.100.1 build --locked -p pilsner-cli -p pilsner-relay -p pilsner-terminal-worker -p pilsner-mcp -p pilsner-hub -p pilsner-automation
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/acp_bundled_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/acp_models_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/muse_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/muse_images_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/usage_cli_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
PILSNER_OFFLINE=1 scripts/meshify-run bundle-evidence python3 -B tests/tunnel_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```

The focused Rust suites passed, including catalog, ACP, provider stream,
permission, Muse, usage and tunnel lifecycle tests. The six CLI journeys then
passed with the built Rust binary, covering Antigravity, Hoplite, Goose,
Hermes, Muse, usage-source routing and tunnel ownership/revocation. Raw output
is retained at `/srv/meshify/.meshify-work/build/pilsner/evidence/bundled-providers-20261224.log`
and `/srv/meshify/.meshify-work/build/pilsner/evidence/bundled-provider-journeys-20261224.log`.
