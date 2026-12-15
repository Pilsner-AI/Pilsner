# Pilsner Enterprise management

Build and test this workspace independently of Community:

```sh
cargo build --locked --manifest-path enterprise/Cargo.toml
cargo test --locked --manifest-path enterprise/Cargo.toml
```

Keep the SQLite database, its WAL/SHM sidecars, and trust configuration in a private directory controlled by the service user. Supply a JSON trust file with `license_keys` and `policy_keys` maps from key ID to the corresponding 32-byte Ed25519 public key encoded in hex. Set `max_lease_seconds` to reduce the 24-hour maximum. Rotate trust by adding the new public key while the current key is still trusted, installing the newer signed records, then retiring the old key after checking all affected state. Keep signing keys in a separate issuer environment.

Use `pilsner-enterprise --db PATH --trust-file PATH` with these subcommands:

- `install-license ORG SIGNED_FILE` or `status ORG MACHINE`.
- `install-policy ORG MACHINE SIGNED_FILE` or `evaluate ORG MACHINE SUBJECT ACTION RESOURCE`.
- `mint-enrollment ORG MACHINE`, `complete-enrollment ORG MACHINE PROOF_JSON`, `machine-identity ORG MACHINE`, or `reset-enrollment ORG MACHINE`.
- `audit ORG --after SEQUENCE --limit COUNT --ndjson` to poll the local audit for SIEM ingestion. Persist the last successfully ingested sequence and resume from it. Keep database backups separately if audit retention is required.
- `serve --credentials-file PATH` to expose the same operations on loopback, by default `127.0.0.1:8890`. The credentials file is a JSON array of objects with `organization_id`, `role` (`administrator` or `reader`), and `token_sha256` (hex SHA-256 of a randomly generated bearer token). Use at least 32 random bytes per token, encoded as unpadded Base64URL. Keep credentials and proxy logs private; put any remote ingress behind TLS and operator-managed authentication and throttling.

The loopback API URL prefix is `/v1/organizations/{org}`. Administrator operations are `PUT /license` (JSON `{"signed":"<license envelope>" }`), `PUT /machines/{machine}/policy` (same envelope wrapper), `POST /machines/{machine}/enrollment` (JSON `{"seconds":900}`), and `DELETE /machines/{machine}/enrollment`. Readers can use `GET /machines/{machine}/license`, `GET /machines/{machine}/identity`, `POST /machines/{machine}/evaluate` (JSON with subject, action, resource), and `GET /audit?after=0&limit=100`. To complete enrollment, the machine submits its signed proof and one-time token to `PUT /machines/{machine}/enrollment`.

A machine can run `machine-key KEY_PATH` locally to create a private key in a new file and print only its public key, then run `enrollment-proof ORG MACHINE --key-file KEY_PATH --token-file TOKEN_PATH`. Write the raw token to a private file and transfer the proof through a protected channel. The proof includes the one-time token; do not log it. On Linux/macOS the CLI enforces private modes for these files; on Windows, provision equivalent ACLs before use.

Community capabilities and local owner recovery are handled by the caller's existing local authentication. Trust the machine and organization values only from deployment-local configuration, not request input. License status falls back to Community at the exact expiration second, or when the installed revision removes the machine. A managed action with an active Enterprise license and absent, invalid or expired policy lease should fail closed; treat an explicit policy denial as binding. License and policy verification use the local system clock. An offline installation cannot learn of a newly signed revocation until that revision is delivered, and software alone cannot prevent an administrator from rewinding both the clock and durable storage. Audit records are not immutable against the machine owner; export them to a separate collector. The enrollment key proves possession at enrollment; it is not hardware attestation or a general API sign-in credential.

## Directory and sign-in

Use a separate management credential with the `provisioner` role to grant an IdP access only to SCIM. The organization's SCIM base URL is `/v1/organizations/{org}/scim/v2`. Users and Groups support create, enumerate, find by equality filter, read, replace, patch, and delete. Disable a user with `active: false` to revoke sessions immediately without removing the directory record. Group changes apply to the next authenticated request. Management administrators can revoke all active sessions for an individual user with `revoke-sessions ORG USER_ID` or `DELETE /v1/organizations/{org}/users/{user}/sessions`. Non-core SCIM attributes are not persisted; advanced filters, bulk, sort, password writes, and ETags are unavailable.

With `serve --sso-file PATH`, configure a private JSON array of providers. Each entry has `organization_id`, an administrator-defined `id`, and a nested `protocol` object:

- For OIDC set `protocol: "oidc"`, `issuer`, `authorization_url`, `token_url`, `redirect_url`, `client_id`, optional `client_secret`, and the trusted public `jwks` JSON. Register the public HTTPS URL ending in `/v1/organizations/{org}/sso/{provider}/oidc`. The browser uses the authorization code flow with PKCE and a state cookie. The callback verifies the nonce, issuance and expiration, issuer, audience, and signature. Pin trusted provider configuration, rotate the configured JWKS through deployment, and keep the configuration file private. Confidential clients use `client_secret_basic` with the token endpoint in this release.
- For SAML set `protocol: "saml"`, `idp_entity_id`, `idp_sso_url`, `sp_entity_id`, `acs_url`, and `idp_certificates` as a list of PEM or base64 DER certificate strings. Register the HTTPS ACS ending in `/v1/organizations/{org}/sso/{provider}/saml`. The metadata is at `/v1/organizations/{org}/sso/{provider}/metadata`. The SP sends a Redirect binding request, accepts signed POST responses bound to a current request, and rejects unsolicited requests. Use an HTTPS reverse proxy over the loopback listener so Secure cookies work.

Link the signed provider subject to a provisioned directory ID with `link-identity ORG PROVIDER SUBJECT USER_ID` or the equivalent administrator API. Pilsner never automatically links by email or username. The system owner keeps independent local Core authorization for recovery. Use `/console` for machine access, signed document installation, directory lookup, session revocation, SSO initiation, and audit browsing. The console does not persist management tokens in web storage.

The Rust fixtures cover a synthetic signed OIDC token and a signed SAML browser callback through the SCIM and session API. Live Microsoft Entra, Okta, and self-hosted IdP deployments have not been verified. OIDC discovery, automatic JWKS refresh, IdP-initiated SAML, signed AuthnRequests, encrypted SAML assertions, and single logout are outside this implementation.

## Core policy adapter

Use `pilsner_enterprise::gate::Gate::managed` at managed operation boundaries, supplying the already verified subject, current directory groups, and repository identity. A typed action selects the relevant rule. Only `AllowManaged` authorizes a managed action; `LiveApprovalRequired` needs a separately verified online approval or must be denied. `UseCommunityAuthorization` delegates to Core's ordinary authorization and does not authorize an Enterprise operation. The local owner recovery path remains independently authenticated by Core.

Rules tagged as organization, group, repository, and machine scopes combine as an intersection in that order. Any matching denial wins. The organization must authorize an operation, and later scopes may narrow the allowed resource set. Rules tagged for live approval and intrinsically sensitive membership, policy, and permission changes are never authorized by an offline lease alone.
