# Verify and stage Linux updates

The Linux x86_64 CLI can check independently signed update metadata and stage
an archive for inspection. The commands do not extract or activate the
package, modify the Pilsner runtime home, or restart a daemon. Existing
published packages do not gain signatures retroactively.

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
"linux-x86_64"`, `channel`, numeric-triplet `version`, positive integer
`sequence`, Unix-second `issued_at` and `expires_at`, and an `archive`
object with `file`, HTTPS `url`, byte `size`, and hex `sha256`. Set a
validity period no longer than 30 days. Allocate a new sequence for each
metadata change, including a validity refresh. The archive basename follows
`pilsner-linux-x86_64-VERSION-BUILD.tar.gz`.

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
compromised clock or signing key. Release signing, installation and rollback
rehearsal are separate operational work.
