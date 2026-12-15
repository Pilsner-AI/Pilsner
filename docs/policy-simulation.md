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
current local clock and the existing signed snapshot. It does not create an audit entry, start work, mint an
approval or look up or consume approval tokens. A live approval result
means the real operation still needs a separate authorized approval.
Storage capacity checks and other runtime conditions can still prevent an
otherwise allowed operation. The legacy `evaluate` interface remains
available for its simpler rule-only check.

## Preview an unsigned draft

Administrators can preview proposed grants and additional restrictions before
requesting a signed policy. Put the same example under `example` and the
proposal under `draft`:

```json
{
  "example": {
    "subject": "member",
    "groups": ["developers"],
    "action": "agent_prompt",
    "resource": "repo/selected"
  },
  "draft": {
    "rules": [
      {
        "subject": "member",
        "action": "agent_prompt",
        "resource": "repo/selected",
        "effect": "allow"
      }
    ]
  }
}
```

```sh
pilsner-enterprise --db MANAGEMENT_DB --trust-file TRUST_JSON \
  simulate-draft-policy ORG MACHINE --draft-file draft.json
```

The equivalent HTTP operation is
`POST /v1/organizations/{org}/machines/{machine}/simulate-draft-policy`.
It requires the organization administrator bearer credential. The local
CLI relies on the operator's existing filesystem access and opens the
database read-only.

The machine must be enrolled and have an active signed policy. The draft
provides new grants and optional additional `restrictions`. Installed
flat denies and all installed scoped restrictions are still enforced,
including allow-lists and live approval. For example, a draft cannot
expand an installed group's resource allow-list by adding another allow
rule for that group. Proposals cannot supply a replacement identity,
license, revision, or expiration. The body is limited to 64 KiB and the
retained and proposed clauses together must fit the signed policy's rule
limits.

The response always labels the preview `hypothetical: true`. It names the
installed `base_policy_revision` and marks any rule reference as
`installed` or `draft`. A preview does not mint or install a lease,
authorize an operation, create an audit record, or consume approval.
