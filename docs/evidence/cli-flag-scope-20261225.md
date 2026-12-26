# CLI flag evidence, updated 2026-12-26 UTC

The legacy help inspection did not establish parity for missing options.
Unimplemented flags remain tracked. Agent naming and labels are covered by
`tests/agent_run_cli_journey.py`. Relay toggles, preservation of a disabled
URL, restart behavior and pairing with a checked endpoint are exercised in
`tests/pairing_offer_journey.py` and `tests/pairing.py`. All three local
onboarding and pairing journeys passed sequentially in
`build/pilsner/evidence/host-153-serial-01.log`.

Both hostname aliases have positive and negative loopback requests in
`tests/onboard_voice_hostnames_cli_journey.py`. Voice choices can enable
configured local commands or retain them while disabled. Pilsner does not
download upstream's default speech models. That difference remains tracked.
