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
