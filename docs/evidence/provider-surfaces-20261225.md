# Provider surface qualification (2026-12-25)

This record covers the bundled provider documentation rows whose adapters have
fixture-backed Rust and CLI coverage. It does not claim live vendor accounts,
production credentials, or native device qualification.

The SSD-only run used the current Rust daemon binary and passed:

```text
cargo test --locked -p pilsner-providers -p pilsner-catalog -p pilsner-usage
python3 -B tests/provider_cli_journey.py <pilsner>
python3 -B tests/acp_bundled_journey.py <pilsner>
python3 -B tests/acp_models_journey.py <pilsner>
python3 -B tests/muse_journey.py <pilsner>
python3 -B tests/muse_images_journey.py <pilsner>
python3 -B tests/opencode_variant_journey.py <pilsner>
```

The fixtures cover Codex provider discovery and diagnostics, ACP Hoplite and
Antigravity catalog/session behavior, Goose and Hermes configuration, Muse
streaming/questions/permissions/images/resume, OpenCode model variants and
resume, plus the bundled Pi, OMP, Copilot, FX and usage-source adapter suites.
The public provider pages are promoted only for those fixture-backed adapters;
remaining index and account-specific pages stay inventoried.
