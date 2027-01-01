# Pilsner Enterprise management

Build and test this workspace independently of the public workspace:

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
- `deliver-audit ORG --sink-file PATH [--limit COUNT]` to post the next audit page to an HTTPS collector. Run on your service scheduler and monitor its exit status.
- `serve --credentials-file PATH` to expose the same operations on loopback, by default `127.0.0.1:8890`. The credentials file is a JSON array of objects with `organization_id`, `role` (`administrator` or `reader`), and `token_sha256` (hex SHA-256 of a randomly generated bearer token). Use at least 32 random bytes per token, encoded as unpadded Base64URL. Keep credentials and proxy logs private; put any remote ingress behind TLS and operator-managed authentication and throttling.

The loopback API URL prefix is `/v1/organizations/{org}`. Administrator operations are `PUT /license` (JSON `{"signed":"<license envelope>" }`), `PUT /machines/{machine}/policy` (same envelope wrapper), `POST /machines/{machine}/enrollment` (JSON `{"seconds":900}`), and `DELETE /machines/{machine}/enrollment`. Readers can use `GET /machines/{machine}/license`, `GET /machines/{machine}/identity`, `POST /machines/{machine}/evaluate` (JSON with subject, action, resource), and `GET /audit?after=0&limit=100`. To complete enrollment, the machine submits its signed proof and one-time token to `PUT /machines/{machine}/enrollment`.

A machine can run `machine-key KEY_PATH` locally to create a private key in a new file and print only its public key, then run `enrollment-proof ORG MACHINE --key-file KEY_PATH --token-file TOKEN_PATH`. Write the raw token to a private file and transfer the proof through a protected channel. The proof includes the one-time token; do not log it. On Linux/macOS the CLI enforces private modes for these files; on Windows, provision equivalent ACLs before use.

Unlicensed local features and local owner recovery are handled by the caller's existing local authentication. Trust the machine and organization values only from deployment-local configuration, not request input. Enterprise authorization ends at the exact expiration second, or when the installed revision removes the machine. A managed action with an active Enterprise license and absent, invalid or expired policy lease should fail closed; treat an explicit policy denial as binding. License and policy verification use the local system clock. An offline installation cannot learn of a newly signed revocation until that revision is delivered, and software alone cannot prevent an administrator from rewinding both the clock and durable storage. Audit records are not immutable against the machine owner; export them to a separate collector. The enrollment key proves possession at enrollment; it is not hardware attestation or a general API sign-in credential.

To distribute signed leases to enrolled machines and reconcile the policy
store used by the managed host, see [Fleet policy reconciliation](../docs/fleet.md).
For the supervised refresh process, see [Scheduled fleet policy refresh](../docs/fleet-refresh.md).
Use the console's Machine inventory or the scoped reader endpoint
`GET /machines?limit=25` to [check assignment, enrollment and policy delivery](../docs/fleet.md#check-policy-delivery).

## Directory and sign-in

Open **Directory > Connect and verify a directory** in the HTTPS management
console. Copy the **Organization SCIM URL** to your identity provider, then
choose **Check SCIM discovery**. The check uses your administrator session.
Use a separate, organization-scoped `provisioner` credential in the provider
and [verify delivery with a test user and group](../docs/enterprise-setup.md#verify-directory-provisioning).

The SCIM base path is `/v1/organizations/{org}/scim/v2`. Use
`/ServiceProviderConfig`, `/ResourceTypes` and `/Schemas` to discover the
supported mappings. Users and Groups support create, enumerate, equality
filters, read, replace, patch and delete. Creation returns the resource URL
in `Location`, `Content-Location` and `meta.location`. Group reads accept
`excludedAttributes=members`. Explicit PATCH paths accept bare attributes
or the corresponding core schema URI, such as
`urn:ietf:params:scim:schemas:core:2.0:User:active`.

Disable a user with `active: false` to revoke sessions immediately without
removing the directory record. Group changes apply to the next authenticated
request. To end all sessions for one user, choose **Revoke sessions** in
Directory, use `revoke-sessions ORG USER_ID`, or call
`DELETE /v1/organizations/{org}/users/{user}/sessions`. Non-core SCIM
attributes are not persisted. Advanced filters, bulk, sort, password
writes and ETags are unavailable.

With `serve --sso-file PATH`, configure a private JSON array of providers. Each entry has `organization_id`, an administrator-defined `id`, and a nested `protocol` object:

- For OIDC set `protocol: "oidc"`, `issuer`, `authorization_url`, `token_url`, `redirect_url`, `client_id`, optional `client_secret`, and the trusted public `jwks` JSON. Register the public HTTPS URL ending in `/v1/organizations/{org}/sso/{provider}/oidc`. The browser uses the authorization code flow with PKCE and a state cookie. The callback verifies the nonce, issuance and expiration, issuer, audience, and signature. Pin trusted provider configuration, rotate the configured JWKS through deployment, and keep the configuration file private. Confidential clients use `client_secret_basic` with the token endpoint. If the token endpoint uses a private CA, add its trusted PEM roots with `serve --sso-ca-file PATH`. This supplements the built-in HTTPS roots; it does not disable certificate or hostname verification.
- For SAML set `protocol: "saml"`, `idp_entity_id`, `idp_sso_url`, `sp_entity_id`, `acs_url`, and `idp_certificates` as a list of PEM or base64 DER certificate strings. Register the HTTPS ACS ending in `/v1/organizations/{org}/sso/{provider}/saml`. The metadata is at `/v1/organizations/{org}/sso/{provider}/metadata`. The SP sends a Redirect binding request, accepts signed POST responses bound to a current request, and rejects unsolicited requests. Use an HTTPS reverse proxy over the loopback listener so Secure cookies work.

Link the signed provider subject to a provisioned directory ID with `link-identity ORG PROVIDER SUBJECT USER_ID` or the equivalent administrator API. Pilsner never automatically links by email or username. The system owner keeps independent local Core authorization for recovery. If a subject changes or a link is wrong, run `unlink-identity ORG PROVIDER USER_ID` locally against the deployed database, or send `DELETE /v1/organizations/{org}/identity-links/{provider}/{user}` with an administrator token. Unlinking revokes that user's sessions and the provider's pending sign-ins, while keeping the directory user and groups. Then link the verified replacement subject. Use `/console` for machine access, signed document installation, directory lookup, session revocation, SSO sign-in and sign-out, and audit browsing. SSO sessions do not provide management administrator privileges; the console keeps the scoped management token in memory only.

The opt-in [Keycloak browser fixture](tests/keycloak_sso.mjs) uses Keycloak 26.4.7, Chromium and the compiled Enterprise service with separate loopback HTTPS origins. It covers confidential OIDC code exchange with S256 PKCE, explicit private CA trust, subject linking, console sign-out and administrator revocation. The SAML client uses an SP-initiated Redirect request and a signed POST response; the fixture checks NameID linking, rejection of malformed and replayed responses, and administrator revocation. For a deployment, configure a stable NameID and explicitly link it to the provisioned directory user.

Run the fixture through the Meshify launcher with the Enterprise binary path as its argument. It requires the pinned Keycloak image already in the private engine, OpenSSL and Chromium through Playwright. Set `PILSNER_PLAYWRIGHT_MODULE` and `PILSNER_CHROMIUM_EXECUTABLE` if those tools are outside the default lookup locations.

Microsoft Entra, Okta, and deployments beyond loopback remain unverified. Automatic OIDC discovery and JWKS refresh, IdP-initiated SAML, signed AuthnRequests, encrypted SAML assertions, and IdP single logout are outside this implementation.

## Core policy adapter

Use `pilsner_enterprise::gate::Gate::managed` at managed operation boundaries, supplying the already verified subject, current directory groups, and repository identity. A typed action selects the relevant rule. Only `AllowManaged` authorizes a managed action; `LiveApprovalRequired` needs a separately verified online approval or must be denied. `UseCommunityAuthorization` delegates to Core's ordinary authorization and does not authorize an Enterprise operation. The local owner recovery path remains independently authenticated by Core.

Rules tagged as organization, group, repository, and machine scopes combine as an intersection in that order. Any matching denial wins. The organization must authorize an operation, and later scopes may narrow the allowed resource set. Rules tagged for live approval and intrinsically sensitive membership, policy, and permission changes are never authorized by an offline lease alone.

Use [policy simulation](../docs/policy-simulation.md) to explain an example
managed request without dispatching work or consuming an approval.

Apply `hook_execute` at every managed hook dispatch, with a resource such as `repo/REPOSITORY_ID/hook/CONTENT_SHA256` derived from the actual hook and repository by the caller. An allow rule can then grant execution of that exact hook. Hook installation changes trust and always requires verified live approval. The adaptor records typed authorization decisions in the local audit, including missing or expired leases on an active seat. It does not capture command lines, prompt or tool contents, environment variables, subject or group IDs, or resource strings. Local owner authorization on license expiry is outside the managed audit boundary.

## Audit collector delivery

The private sink JSON file contains `sink` (a stable stream ID unique to this deployment and organization), `endpoint` (an HTTPS collector URL), optional `bearer_token`, and optional `include_identifiers` (default `false`). Set `include_identifiers` to send organization, machine, and opaque directory object IDs. Each POST contains JSON `{ "schema": 1, "stream": "...", "events": [...] }`. Events always include a sequence, Unix timestamp, kind, and revision; managed decisions also include the typed action and result.

The collector should return 2xx only after durably accepting the whole batch. Pilsner advances the saved cursor only after 2xx, so retry after timeout or failure. The collector should deduplicate by `(stream, sequence)` to handle a restart after remote acceptance but before local checkpoint. Schedule repeated invocations to drain backlogs; each invocation sends at most one page. Use a new stream ID to export history to a replacement collector. Keep the local database and separate logs backed up if retention is required.

For a bounded backlog that retains unacknowledged records during collector
outages, configure [required audit streams](../docs/audit-recovery.md).

## Live approvals and signed managed hooks

An administrator can issue a scoped, one-use approval at `POST /v1/organizations/{org}/machines/{machine}/approvals`. Send JSON with `scope` containing `subject`, optional `repository`, typed `action`, and `resource`, and optional `seconds` (1 to 300, no later than the installed lease expiry). Distribute the returned token only to the authorized subject through a protected channel. The daemon calls `Gate::managed_with_approval` with independently authenticated identity, current directory groups, and actual operation scope. Token possession alone cannot authorize anything; the current signed lease must allow the operation, the token is bound to the current license and policy revisions, and approval is consumed once. `DELETE` on the same route revokes all outstanding approvals for that machine.

Build with `--features managed-hooks` and provide `serve --hook-trust-file PATH` to enable administrator hook installation. The hook trust file maps dedicated signing key IDs to hex Ed25519 public keys. Sign a version 1 `HookManifest` over the `ManagedHook` domain with `signing_message`, and package it with `signed_envelope`. The manifest binds the organization, repository, hook ID, monotonically increasing revision, binary SHA-256, and allowed events. It does not accept precompiled native code. The exact policy resource is `repo/REPOSITORY/hook/HOOK_ID/MODULE_SHA256`.

An administrator can `PUT /v1/organizations/{org}/machines/{machine}/hooks` with `signed` manifest envelope, `wasm` as Base64URL without padding, and `approval`. Use `organization_administrator` as the subject for this management endpoint, with action `hook_install` and the exact hook resource. Installation always requires live approval. The authenticated daemon may also use `Gate::install_hook` and `Gate::run_hook` with its own verified subject and actual repository. Treat a blocked result, missing or inactive policy, and a fault as managed denial. Check a hook before dispatching the corresponding host operation.

The module ABI is `pilsner_hook(i32) -> i32`: events are workspace setup (1), worktree setup (2), and before agent turn (3); return 0 to pass or 1 to block. The runtime permits no imports, WASI, environment, network, filesystem, or process access. Each invocation receives a fresh store limited to 100,000 fuel units, 2 MiB of linear memory, 128 KiB of Wasm stack, and a single bounded table and memory. Active hooks are reverified against the current trust keys on each use. This release does not pass command or agent contents into hooks.

## Audit retention and redaction

Organization administrators can read or update `GET / PUT /v1/organizations/{org}/audit-policy` with `retention_days` (1 to 3650, default 90), `redact_identifiers`, and `pseudonymous_context` (both default false). When enabled, identifier redaction removes existing and future machine and directory object IDs from that organization's audit. It does not remove organization scope. Optional pseudonymous context uses an organization-specific salt to correlate managed subjects and resources without recording their raw values; turning it off removes prior fingerprints. Neither setting enables raw commands, prompts, hook inputs, credentials, tool payloads, or environment values.

Updating the policy applies redaction and prunes existing records according to the new window. Run `audit-prune ORG` regularly to enforce retention on the schedule you need. Collector checkpoints survive local pruning. These policies affect the local DB and subsequent exports; separately retained backups and already-delivered external copies require their own retention controls.

In `/console`, connect with the organization's administrator token and find Audit preservation holds under Audit trail to list, place, or release holds. The release confirmation names the case and organization; another active case can still protect the same events.

Organization administrators can place an audit preservation hold with `PUT /v1/organizations/{org}/audit-holds/{case-id}` and a JSON body such as `{"first_sequence":125,"last_sequence":400}`. Both bounds are inclusive. Omit `last_sequence` to cover future records from `first_sequence` onward, or start at 1 to hold the entire organization. Use a case reference that contains no personal data. `GET /v1/organizations/{org}/audit-holds` lists holds by ID, including released holds; page with `?after=CASE_ID&limit=25`. `GET` on a case path reads that case.

Release a hold with `DELETE /v1/organizations/{org}/audit-holds/{case-id}`. Releasing one case leaves overlapping holds in force. An identical retry of a placement or release does not create a second audit event. IDs are not reusable; use a new case ID to establish a different range. Release does not run a purge. Covered records become eligible the next time pruning runs, subject to the retention window and required collector checkpoints.

Holds survive restart and license expiry. They preserve existing local audit rows for regular audit queries and export, but cannot recover records already pruned. Redaction still applies to held rows, and existing collector cursors are not replayed automatically. Required outbox capacity applies to audited hold changes; if a change is rejected for capacity, drain the required collector or raise the organization limit before retrying. Back up the database separately: a hold does not protect other copies or storage from direct administrator access.

The sink format defaults to `batch`. Set `include_pseudonyms: true` to export correlation fingerprints only when the organization has enabled them. Identifier and pseudonym exports are independently off by default. Alternative `format` values:

- `splunk_hec`: use the HTTPS `/services/collector/event` endpoint. The credential field is `bearer_token`, but it is sent with Splunk's `Authorization: Splunk` scheme. The body contains newline-delimited HEC events; a successful HTTP response must report HEC code 0. This checks HEC ingestion acceptance, not the optional downstream indexer acknowledgment API.
- `otlp_http`: use the HTTPS OTLP/JSON `/v1/logs` endpoint, with optional bearer authentication. The resource identifies `pilsner-enterprise` and the stream; log records carry the event kind and sequence. A partial-success response reporting rejected logs does not advance the cursor.
- `azure_http`: use the HTTPS Logs Ingestion API URL for the Data Collection Rule stream, without a query string. The exporter adds the API version and submits the rows with a current externally acquired Entra bearer token. Configure the stream schema with `TimeGenerated` (datetime), `Stream` and `Kind` (string), `PilsnerSequence` and `Revision` (long), plus the optional string fields `Action`, `Decision`, `OrganizationId`, `MachineId`, `ObjectId`, `SubjectFingerprint`, and `ResourceFingerprint` as needed. Token refresh and cloud provisioning are operator-managed.

The vendor request encodings and response checks were exercised against local loopback sinks. Live vendor accounts, collector deployments, and end-to-end index retention have not been verified.
