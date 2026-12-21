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

For repeated reconciliation, run the [supervised refresh process](fleet-refresh.md).

## Check policy delivery

Connect to the management console with a scoped reader or administrator
token. Machine inventory lists the current license assignments, including
machines awaiting enrollment. It shows total capacity, assigned IDs and
enrolled identities separately. Use Refresh fleet to read the current
state; installing a signed document also refreshes the list.

| Status | What management knows |
| --- | --- |
| Not enrolled | A slot is assigned but no machine identity is enrolled. |
| No current lease | No valid policy matches the current license and machine at the time of the read. |
| Awaiting fetch | A matching policy is available but has not been served to the current enrollment. |
| Served | Management processed an authenticated fetch for both current revisions. |

The fetch record is written in the same transaction as proof consumption,
before sending the response. It cannot establish that the response arrived,
that the machine applied it, or that the machine is online. A license-only
response has a null fetched policy revision. Failed requests do not change
this history. Reset and retirement clear it even if the same ID later returns.

The API is `GET /v1/organizations/{org}/machines?limit=25`. Follow the
exclusive `next_after` machine ID as the URL-encoded `after` parameter
until the cursor is null. The page limit is 1-100. Each page is a separate
snapshot in machine ID order. Restart from the first page if the license
revision changes. The API requires an active license, rejects provisioner
tokens and does not return keys, policy text or proofs.

## Publish signed policies to selected machines

Obtain signed machine leases from the organization's policy signer. Prepare
one JSON document with the current license revision and a separate signed
envelope string for every target. This example uses a placeholder:

```json
{
  "license_revision": 2,
  "policies": [
    {"machine_id": "build-01", "signed": "<serialized signed policy envelope>"}
  ]
}
```

The management console accepts a batch of 1-100 distinct enrolled machines,
up to 2 MiB of JSON. Choose **Preview batch**, check the target IDs and
revisions, then **Publish batch**. A preview replays validation and audit
capacity checks in a transaction that rolls back. It does not reserve
authority or audit space. Publication checks the entire batch again and
commits the changed leases and their audit records together. An invalid
signature, stale revision, unavailable machine or exhausted audit outbox
leaves the batch unapplied. A batch cannot authorize a new machine.

For an initial rollout, publish a small batch, inspect its delivery and
check the expected policy locally on those hosts before selecting the next
group. Each batch commits separately. To restore an earlier rule set,
have it signed at a higher revision under the current license; old signed
revisions remain stale. After a lost acknowledgement, refresh inventory
and preview the same file again. Reapplying identical active leases does
not duplicate audit entries. A later revision cannot be overwritten by a retry.

An administrator token can submit the document to
`POST /v1/organizations/{org}/policy-rollouts/preview` and then
`POST /v1/organizations/{org}/policy-rollouts`. Both return the license
revision, preview flag and the sorted machines with revisions and change
indicators, without the signed envelopes. Local operators with access to
the management store can use the same trust and database options:

```sh
pilsner-enterprise --db management.sqlite --trust-file trust.json fleet ORG --limit 25
pilsner-enterprise --db management.sqlite --trust-file trust.json rollout-policies ORG canary.json
pilsner-enterprise --db management.sqlite --trust-file trust.json rollout-policies ORG canary.json --apply
```

## Assign a named group

In **Manage machine groups**, enter an ID, load it, and save the enrolled
machine IDs with the current license revision. This is a set of rollout
targets, independent of directory user groups and seat allocation. Clearing
the member list disables targeting without recycling the group revision.
When a machine is retired or its enrollment is reset, the stored group
becomes stale even if a new machine uses the old name. A new license
revision also requires review. Reload and save the intended set to renew it.

Choose **Group** as the rollout target and preview a signed policy for
every member. The service checks exact membership, the loaded group
revision and the license again at publication. A conflict requires a fresh
review. Changing a group by itself never installs or removes a policy.

The authenticated API uses `GET /machine-groups/{group}` for readers and
`PUT /machine-groups/{group}` for administrators, relative to
`/v1/organizations/{org}`. Input is at most 64 KiB. Use the saved revision
as `expected_revision`, or zero to create. For example, in members.json:

```json
{"expected_revision":0,"license_revision":2,"machine_ids":["build-01"]}
```

For the CLI and API add `"group_revision": 1` to the signed **batch**
document in the preceding example, using the actual saved revision. Keep
the signatures intact. Administrator POST endpoints are
`/machine-groups/{group}/policy-rollouts/preview` and
`/machine-groups/{group}/policy-rollouts`. Using the wrong batch format
for the selected route is an error.

```sh
pilsner-enterprise --db management.sqlite --trust-file trust.json set-machine-group ORG canary members.json
pilsner-enterprise --db management.sqlite --trust-file trust.json machine-group ORG canary
pilsner-enterprise --db management.sqlite --trust-file trust.json rollout-policies ORG grouped.json --group canary
pilsner-enterprise --db management.sqlite --trust-file trust.json rollout-policies ORG grouped.json --group canary --apply
```

## Restore a policy as a new revision

Open **Policy history** for a licensed, enrolled machine. The service
retains the newest 100 installed policy revisions per organization and
machine, including changes made through individual or group batches.
The first database upgrade records the verified current policy with an
unknown install time. It cannot reconstruct already superseded leases.
History lists timestamps, counts and restore provenance. It does not return
the signed envelope, subjects, rules or resources. Protect database backups
like the policy files; stored history includes the original signed policies.

Select the earlier revision. Use the organization's independent policy
signer to issue the same ordered rules and restrictions at a higher
revision, bound to the current machine, license and validity window. The
historical signing key must still be trusted. Do not reinstall an old
envelope. For example, to restore the behavior of revision 5 over 8,
put the newly signed revision 9 in restore.json:

```json
{"expected_revision":8,"source_revision":5,"signed":"<new signed envelope>"}
```

Upload the file, choose **Preview restore**, check the machine and
revisions, then **Install restored policy**. The CLI also previews by default:

```sh
pilsner-enterprise --db management.sqlite --trust-file trust.json policy-history ORG build-01 --limit 25
pilsner-enterprise --db management.sqlite --trust-file trust.json rollback-policy ORG build-01 restore.json
pilsner-enterprise --db management.sqlite --trust-file trust.json rollback-policy ORG build-01 restore.json --apply
```

Under `/v1/organizations/{org}/machines/{machine}/policy`, readers use
`GET /history?limit=25` and the exclusive `before` cursor from
`next_before`. Administrators POST the same request to `/rollback/preview`
and `/rollback`. A different head or mismatched policy is a conflict.
Refresh and review again. An expired lease cannot be published. Replaying
the same successful restore while it is current and valid is a no-op.
Check fleet delivery separately; publication does not confirm host adoption.
