# Compatibility evidence

Run `python3 scripts/parity.py` to validate and summarize the ledger.
Use `--from-upstream DIR` with the four clean checkouts named in the script
to regenerate the inventory. Stable IDs are hashes of subsystem, relative
reference path and capability. Existing entries retain their evidence.
`--release` fails while any required item lacks verification.

The inventory tracks source-level observations rather than an estimated percentage
of product completion. A message, flag, provider page, or browser scenario has
different weight and may reference the same workflow. Third-party plugin surfaces
are out of scope; stock capabilities remain required.

## Running contract checks

Build the CLI and worker together: `cargo build --locked --workspace`. Run
`python3 tests/host_journey.py target/debug/pilsner`. This uses a disposable
home, a synthetic Codex app-server, real Git and a real shell. The native provider
integration is not an authenticated vendor run.

Install the client with `npm --prefix apps/workspace ci`, then
`npm --prefix apps/workspace run build:web`. From the repository root run:

    node apps/workspace/scripts/contract-host.mjs target/debug/pilsner
    node apps/workspace/scripts/smoke-host.mjs target/debug/pilsner

The contract test checks inbound and outbound messages against pinned schemas.
The browser test requires Chrome and uses an isolated loopback host, generated
password and empty user profile. It tests authentication and project discovery.
It does not imply all inherited controls are implemented on the Rust host.
