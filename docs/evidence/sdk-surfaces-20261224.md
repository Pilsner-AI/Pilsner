# SDK surface qualification

Seven Rust-backed SDK journeys passed against the current daemon and built
client package: configuration, provider catalog, projects/workspaces, agents,
paired hosts, terminals and tool policy. Each fixture checks reconnect,
redaction, cleanup and the relevant authorization boundary. The old-host
tool-policy refusal variant is intentionally excluded from this qualification
because the current Pilsner host implements the policy surface.

Raw output: `/srv/meshify/.meshify-work/build/pilsner/evidence/sdk-surfaces-clean-20261224.log`.
