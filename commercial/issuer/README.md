# Offline Pilsner issuer

The separate `pilsner-update-sign` binary uses its own release identity
and sequence ledger. See [offline update signing](../../docs/signed-updates.md).
The following instructions apply to `pilsner-issuer` only.

Build with `cargo build --locked --manifest-path commercial/issuer/Cargo.toml`. This tool is for a separate issuer environment. It manages a private SQLite ledger and emits signed JSON files for Enterprise management to verify offline. The ledger stores the latest terms and signed artifact for each organization, and allocates ascending revisions transactionally. Keep reliable backups and a single authoritative ledger; issuing from an old backup can create revision conflicts or overallocate seats.

Supply `--ledger PATH --key-id ID --key-file PATH`. The signing key file contains a 32-byte Ed25519 seed encoded as hex. The tool refuses it if group or other Unix users have access; Windows needs an equivalent file ACL. Keep the signer away from CI and management. The tests use synthetic keys only. Key custody, generation, separation by signing purpose, and secure transfer are operator responsibilities.

- `issue ORG LICENSE_ID --expires-at UNIX_SECONDS --max-machines N` creates revision 1 without activating any machine.
- `activate ORG MACHINE` assigns an available seat. `reclaim ORG MACHINE` removes it. Deliver every new revision to installations that need to see the change.
- `renew ORG --expires-at UNIX_SECONDS [--max-machines N]` extends the term and optionally updates its seat limit without discarding existing assignments.
- `apply-receipt RECEIPT_JSON` issues or renews from a reconciled commercial receipt. Process receipts only after authenticating their transfer from the controlled billing environment and checking invoice terms. The signer verifies receipt consistency, not Stripe payment. Replaying the same invoice returns its original signed file; older receipts, conflicting retries, and reductions below assigned seats are refused. After signing, return only the signed license JSON to billing. For subsequent enrollment or reclamation, return the newly exported signed revision as well.
- `revoke ORG` emits a terminal revocation and clears seats. `export ORG` prints the latest installed artifact for delivery or retry.
- `policy ORG MACHINE --rules RULES_JSON [--seconds N]` issues a machine-specific lease for an active seat. The rules file is a JSON array containing `subject`, `action`, `resource`, and `effect` (`allow` or `deny`). Subject/action support the wildcard `*`; resources support exact values, `*`, or a descendant scope such as `workspace/*`. Deny takes precedence. The lease stops at the license expiry or the requested duration, whichever is earlier, and cannot exceed 24 hours.

Enterprise activation and renewal do not depend on connectivity to the issuer. There is no network distribution service in this workspace. Use the [authenticated fulfillment file handoff](../../docs/fulfillment.md) for receipts from billing. Beyond the supplied artifact, the installer needs separately provisioned public trust keys.

To add layered restrictions, pass `--restrictions RESTRICTIONS_JSON` alongside the existing `--rules` input. Restrictions contain `scope`, `rule`, and optional `live_approval`. For example, `{"scope":{"type":"group","id":"reviewers"},"rule":{"subject":"*","action":"agent_prompt","resource":"repo/source/*","effect":"allow"},"live_approval":false}`. Organization scope omits `id`; group, repository, and machine scopes require it. Every scope can restrict earlier permissions. An offline lease cannot grant operations that require live approval.
