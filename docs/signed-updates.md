# Verify and stage Linux updates

The Linux x86_64 CLI can check independently signed update metadata and stage
an archive for inspection. Staging never extracts or activates a package.
The separate rehearsal commands below operate only in an explicitly supplied
private root. They leave the Pilsner runtime home and any running daemon
unaltered. Existing published packages do not gain signatures retroactively.

Provision the update public key independently of the download origin. The
key file contains the 32-byte Ed25519 public key as 64 hex digits. Use a
dedicated mode-0700 state directory per channel, separate from runtime files:

```sh
pilsner --json update check --metadata channel.json \
  --trust-key update-key.pub --state-dir update-state

pilsner --json update stage --metadata channel.json --package downloaded.tar.gz \
  --trust-key update-key.pub --state-dir update-state

pilsner --json update download --metadata-url https://updates.example/stable.json \
  --trust-key update-key.pub --state-dir update-state
```

Use `--metadata-url https://updates.example/stable.json` instead of
`--metadata` to discover metadata directly over HTTPS. The endpoint must
return the envelope without a redirect. `stage` takes an already downloaded
regular file. `download` fetches the archive URL from authenticated metadata;
it ignores ambient proxies, sends no credentials, and refuses redirects or
partial and content-encoded responses. The archive is limited to the signed
size (at most 1 GiB) and a two-minute transfer. Metadata is limited to 16 KiB.

To use a private HTTPS origin, pass `--tls-ca-file ROOTS.pem` with
independently trusted PEM CA certificates. This replaces the platform trust
roots for update requests. HTTPS still checks the server name; the separately
provisioned update public key still authenticates metadata. Keep the state
directory and public key under local operator control; do not reset the
checkpoint to make an older release pass.

The envelope holds `payload` (unpadded base64url of the exact UTF-8 JSON)
and `signature` (Ed25519 signature, 128 hex digits). Sign the bytes
`pilsner/update-metadata/v1` followed by one NUL byte and those exact payload
bytes. The payload contains `schema: 1`, `product: "pilsner"`, `target:
"linux-x86_64"`, `channel`, release `version`, positive integer
`sequence`, Unix-second `issued_at` and `expires_at`, and an `archive`
object with `file`, HTTPS `url`, byte `size`, and hex `sha256`. Set a
validity period no longer than 30 days. Allocate a new sequence for each
metadata change, including a validity refresh. The archive basename follows
`pilsner-linux-x86_64-VERSION-BUILD.tar.gz`.

The default stable channel accepts only `MAJOR.MINOR.PATCH`. With
`--channel beta`, a version may also end in `-beta.N`, where N is a
positive decimal number. Version components cannot have leading zeroes.
For example, `0.2.0-beta.10` supersedes `0.2.0-beta.2`, then `0.2.0`
supersedes every beta of that version. A beta feed can carry the signed
stable promotion. Keep separate state and installation roots per channel:
the feed name remains part of each signed record.

An authenticated check advances the checkpoint even if an archive has not
been staged. The CLI rejects a lower version or sequence, different
metadata at an accepted sequence, a different channel, and expired or
future metadata. It also rejects a version older than the running CLI.
Incorrect or interrupted downloads do not create a staged archive. Both
paths hash into a private temporary file and recheck expiry and the exact
accepted checkpoint before publishing it. A newer checkpoint accepted
during the transfer prevents the older archive from being published.
Staging is repeatable for matching bytes and never overwrites a different
existing file. This protects a retained checkpoint; it cannot detect a still-current
older signed release on a first check, a restored checkpoint, or a
compromised clock or signing key.

## Offline signing

Build the private `pilsner-update-sign` executable with the issuer
manifest and `--bin pilsner-update-sign`. This separate binary accepts
no license or billing inputs. Never ship it in an installer or expose it
through the billing service. To check a local candidate, run:

```sh
pilsner-update-sign --manifest "$manifest" --archive "$archive" \
  --channel beta --output "$new_directory" rehearse
```

This checks the candidate's name, commit, content list, byte count and
digest. It uses a fresh disposable key, an in-memory sequence ledger and
an intentionally unresolvable URL. Use the resulting `beta.json` and
`update-key.pub` only with an isolated check. A rehearsal accepts
no provisioned signing key.

For a release, transfer the archive and qualified manifest to a private
signing workstation. Compare the digest of the manifest with the value
recorded independently at review. Provision an update-specific raw
32-byte Ed25519 seed in a mode-0600 file and pin its public hex key through
an independent channel. Use a dedicated private directory and pre-create
its empty ledger file exactly once. Preserve the database across releases.

```sh
pilsner-update-sign --manifest "$manifest" --archive "$archive" \
  --channel "$channel" --output "$new_directory" sign \
  --manifest-sha256 "$reviewed_digest" --key-file "$seed_path" \
  --trust-key "$pinned_key" --ledger "$release_ledger" --archive-url "$https_url"
```

Verify the returned channel with the independently pinned key before
distribution. Only publish metadata and archive bytes. The signer records
the exact envelope in SQLite before writing a new output directory.
Sequence numbers advance independently per channel and are never reused.
If output fails, preserve the ledger and retry to a fresh directory. An
unchanged version can be refreshed with the same bytes; a different digest
requires a new version. Metadata expires after 14 days. Keep a consistent
backup of this ledger and reconcile against published sequences before
resuming after a rollback.

## Rehearse installation and rollback

Create a new, empty mode-0700 directory distinct from update state and your
Pilsner runtime. After staging a release, use its signed metadata and the
same update key:

```sh
pilsner --json update install --metadata channel.json \
  --trust-key update-key.pub --state-dir update-state --install-root rehearsal

pilsner --json update rollback --trust-key update-key.pub --install-root rehearsal
```

These examples use the default stable channel. For a beta installation, pass
`--channel beta` to every update operation, including status and rollback.

Install verifies the staged archive again, extracts it into a fresh generation,
and atomically changes the active and previous entries in `installation.json`.
It does not launch a binary or put it on your PATH. Each generation retains its
verified archive and signed metadata. The extractor accepts only the eleven
named root-level USTAR files: `pilsner`, `pilsner-terminal-worker`,
`pilsner-mcp`, `pilsner-automation`, `pilsner-hub`,
`pilsner-hub-connector`, `pilsner-relay`, `README.md`, `LICENSE`,
`LICENSE-APACHE`, and `NOTICE`. The input modes must be 0755 for binaries
and 0644 for docs. Installation removes the write bits. Links, other file
types, extra paths, duplicates, concatenated gzip members, and oversized
entries are refused. Expanded content is limited to 2 GiB total and 512 MiB
per file. Staging and installation can require space for both archives and
expanded copies.

Rollback explicitly selects only the previously active older generation. It
rechecks the signed metadata, saved archive and installed bytes before changing
the pointers. It permits metadata that expired after a successful installation,
but does not change the network update checkpoint. Keep the rehearsal root
private: local owner changes are outside this trust boundary. This procedure
does not migrate an existing installation or application data.

## Select the active executable

Use a known updater binary to query the rehearsal root after each installation
or rollback. `status` re-verifies the active generation before emitting its
absolute `active_cli` and `active_terminal_worker` paths. It fails if the
active files no longer match the signed archive. For example:

```sh
selection=$(pilsner --json update status --trust-key update-key.pub \
  --install-root rehearsal) || exit 1
active_cli=$(printf '%s\n' "$selection" | python3 -c 'import json,sys; print(json.load(sys.stdin)["active_cli"])') || exit 1
"$active_cli" --version
```

Use the returned path directly and keep the archive's executables together.
This does not change shell PATH, and an earlier result still names that
specific generation after a later switch. Run status again to select the
current one.

The opt-in offline qualification runs the coordinator's USTAR archive writer
with seven release-profile executables. Set `PILSNER_TEST_UPDATE_RELEASE_DIR`
to their directory and `PILSNER_TEST_UPDATE_PACKAGER` to the coordinator's
`scripts/release_candidate.py`; then run
`cargo test --locked -p pilsner-cli --test signed_update -- --include-ignored`.
It signs two fixture envelopes, installs both, rolls back, and runs the
selected CLI and an authenticated terminal worker socket in a fresh test home
after each switch. The two fixtures reuse the same executable build; this
tests the selection and switching mechanism without claiming that different
released versions have been tested together.

## Opt in to an update from the app

On Linux x86_64, a loopback daemon started by `"$active_cli" daemon start`
can update its private installation and restart at the same address.
Place a mode-0600 `daemon-update.json` file in that daemon's Pilsner home.
Use absolute paths without symlinks and owner-only permissions for the
configuration, input files and both directories.

```json
{
  "installRoot": "/home/operator/pilsner-install",
  "stateDir": "/home/operator/pilsner-update-state",
  "trustKey": "/home/operator/pilsner-update-key.pub",
  "channel": "stable",
  "metadataUrl": "https://updates.example/stable.json"
}
```

Optionally add `tlsCaFile` to use private HTTPS roots. For an offline
rehearsal, replace `metadataUrl` and `tlsCaFile` with `metadata` and
`package`, pointing to the signed envelope and archive. Start or restart
the daemon from the verified active executable after provisioning the file.
The ability is advertised to the local owner only. The app cannot select
a source, key, package, or target version.

The app receives progress for its request and then the install result. A
success response precedes shutdown so the app can reconnect and verify the
new process and version. The supervisor preserves terminals and checks
that the replacement reports the existing server ID and signed version.
If the response cannot be delivered or the replacement fails verification,
the supervisor tries to restore the previous install pointer. The accepted
metadata checkpoint is retained. Use `update status` to verify and select
the active generation before starting it again after a failed replacement.

The offline wire rehearsal takes two local CLI builds reporting different
versions and the matching terminal worker. Pass the dependency tree and
both frozen Paseo sources to also validate the captured frames against the
pinned codecs:

```sh
python3 -B tests/daemon_update_journey.py OLD_CLI NEW_CLI TERMINAL_WORKER \
  --sdk WORKSPACE_DEPS PASEO_0201 PASEO_MAIN
```
