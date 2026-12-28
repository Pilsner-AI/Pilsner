# Managed deployment

Use the separate management binary and the official managed host from
deploy/enterprise. See deploy/README.md and enterprise/README.md for trust
files, identity setup, enrollment, signed leases, the console and collectors.
Build enterprise-host/Cargo.toml with its own lockfile. Put the terminal worker
next to the managed executable. The development composition uses a local
management SQLite store, not a fleet-wide PostgreSQL control plane.

The management binary requires the default `sso` feature, which provides
the OIDC and SAML endpoints. The managed host, billing and issuer use the
library with default features disabled. Those workspaces do not resolve
the sign-in providers. The managed host still enables `managed-hooks`.
Keep the management identity suite in the default-feature test run.

Supply --deployment with the binding in deploy/enterprise/deployment.example.json,
--home with a separate private host directory and an optional --listen address.
Organization, machine, local subject/groups and repository scope are controlled by
the deployment. Keep the trust file and management database protected. A relay
device, an organization session and an independently authenticated local owner
are separate identities. This governs Pilsner-mediated operations only.

A policy must authorize the managed action and every applicable narrower scope.
The daemon checks the bound principal when admitting a request and again before
claiming a queued provider turn, including its effective provider and model.
Invalid or expired policy while paid never grants Enterprise access. If payment
coverage expires, a managed session cannot gain local recovery authority in place.
The owner must reconnect using the local credential. Resuming managed operations
after renewal requires fresh authorization. Active provider cancellation is
asynchronous and cannot undo an external action. Test this behavior with
crates/daemon/tests/dispatch_policy.rs and the enterprise-host tests.

Removing a child agent's parent link requires both read access to the child
and the `agent_detach` action. For a repository binding named `alpha`, the
action resource is `repo/alpha/agent_detach`; a machine-only binding uses
`machine/<machine-id>/agent_detach`. A prompt grant alone cannot detach
children. The host evaluates the operation against the resolved child and
rejects it when the signed policy expires.

Each enrolled execution identity consumes a machine slot. Viewer-only clients,
agent count and individual users do not consume slots. The default policy lease
is 24 hours, clipped to the license end. The installation receives verification
keys, never the commercial signing key. Test issuer, management and host packages
independently before a deployment rehearsal.

Use [machine groups and policy history](fleet.md) to stage changes and
restore earlier rules with a new signature. At the exact license boundary
administrators can no longer reset enrollment, revoke approval records or
change audit settings. Existing data remains available for recovery.

Run the machine refresh process under a supervisor as described in
[fleet refresh](fleet-refresh.md). Recurring fetches and retries use stable
machine-specific offsets; the first fetch remains immediate. See
[fleet qualification](fleet-qualification.md) for the 1,000-machine
replacement and outage exercise. To prevent pruning while required collectors are offline,
configure a bounded audit outbox before relying on delivery. See audit-recovery.md
for the behavior at capacity and the recovery procedure.
