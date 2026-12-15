# Reconcile fleet policy on managed machines

Management distributes the signed license and the currently valid signed
policy for one enrolled machine. Administrators still install both signed
documents into the management store using the existing commands and API.
Management does not create signatures or extend a lease.

1. Provision the host with its organization ID, machine ID, trust keys, and
   dedicated local SQLite policy store. Use the same store as the existing
   managed host's deployment binding.
2. Enroll the machine using the existing Ed25519 machine key and one-use
   enrollment token. The machine keeps the private key in a private file.
3. Run the management binary on the machine to refresh the local store:

   ```sh
   pilsner-enterprise --db /path/to/host-policy.sqlite --trust-file /path/to/trust.json \
     reconcile-policy ORG MACHINE --management-origin https://management.example \
     --key-file /path/to/machine.key
   ```

The command takes no management administrator credential. The origin must
use HTTPS and normal certificate verification; numeric loopback HTTP also
works for local testing. Configure transport TLS on your proxy and keep
request bodies out of proxy logs. Redirects and ambient HTTP proxies are
disabled on the client. Schedule reconciliation before the lease ends and
monitor command failures. The command prints the verified license status and
the locally effective policy revision, if present.

The client sends a signed proof to
`POST /v1/organizations/{org}/machines/{machine}/policy/fetch`. The proof
binds the requested organization and machine, a random 32-byte nonce, and
its Unix timestamp. The server accepts at most 60 seconds of clock skew and
consumes the nonce in its durable store before responding. A management
bearer token or a proof for a different machine cannot fetch these
documents. Removing the machine's seat or resetting enrollment prevents
further fetches with the old key. An active machine receives the signed
license for its own organization; that existing document contains the
organization's licensed machine IDs. It receives no other machine's policy.

The client verifies both signatures and scopes and applies the revisions
in one transaction. Old revisions cannot overwrite newer ones. A new
license revision without a matching policy invalidates the prior lease for
managed operations; license and policy installation can be staggered on
the server. A network failure, rejected proof, invalid returned document,
or partially received reply leaves the local store as it was.

An offline managed host can use a previously installed, matching lease
through the last second before it expires. On expiry, a paid host without a
valid lease denies managed operations. On license expiry, any independent
local owner recovery still requires its own authentication and cannot be
granted to an existing managed session. Removing a seat or resetting a key
does not remotely erase a copy already cached on a machine; that copy
expires under its signed bounds. For immediate on-site withdrawal, stop
the managed service or locally install the appropriate signed license
revision.

Reconciliation is a one-shot CLI operation. Fleet-wide rollout orchestration,
automatic signer renewal, and live vendor or customer deployment
qualification are outside this implementation.
