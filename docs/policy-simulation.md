# Simulate managed policy

Use an example request to see what the installed policy would decide before
trying the operation on a managed machine:

```json
{
  "subject": "member",
  "groups": ["developers"],
  "repository": "selected",
  "action": "permission_grant",
  "resource": "repo/selected"
}
```

```sh
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  simulate-policy ORG MACHINE --example-file example.json
```

The CLI opens an existing database read-only. The equivalent HTTP operation
is `POST /v1/organizations/{org}/machines/{machine}/simulate-policy` with
the same JSON body and an organization administrator or reader bearer
credential. Provisioner credentials and credentials for other organizations
cannot simulate policy there. HTTP responses are not cacheable.

The simulator accepts the same typed actions as managed enforcement. The
subject, groups and repository are hypothetical inputs; the simulator does
not resolve them against the directory or authenticate that subject.
Omit groups and repository to model a request without them. The input is
limited to 12 KiB and 64 groups.

The result reports the current signed license status and revision, the
verified policy revision when available, a decision and a reason. A rule
reference identifies the `rules` or `restrictions` array and its zero-based
index in that revision. For an allow-list miss, the reference points to a
candidate grant in the blocking scope; it does not say that grant matched.
When the decision follows from no applicable policy, no rule is reported.
The license status explains missing, expired, revoked or unlicensed seats.
An active license with a missing, expired, invalid or mismatched lease
reports that the lease is unavailable. A regular Community result does not
grant local owner access.

Use the same store the deployment actually reads: the management store
can have a newer revision than an offline machine. Simulation uses the
current local clock and the existing signed snapshot, not an incoming
policy draft. It does not create an audit entry, start work, mint an
approval or look up or consume approval tokens. A live approval result
means the real operation still needs a separate authorized approval.
Storage capacity checks and other runtime conditions can still prevent an
otherwise allowed operation. The legacy `evaluate` interface remains
available for its simpler rule-only check.
