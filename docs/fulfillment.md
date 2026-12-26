# Offline fulfillment handoff

Billing places a reconciled paid invoice in its durable receipt ledger.
The isolated issuer turns that receipt into a signed Enterprise license.
An authenticated file exchange connects the two processes without bringing
the issuer's private signing key into billing or giving the issuer Stripe
credentials.

Provision a separate 32-byte random handoff key, encoded as 64 hex digits,
in private files on the billing and issuer systems. Use different keys for
different deployments and keep the handoff key separate from the license
signing key. Protect the request and reply files in transit and at rest. The
handoff authenticates input from the billing authority; it is not a proof of
payment from Stripe. Anyone with the handoff key can submit requests to the
issuer. The license still requires the independent issuer signature.

## Run a bounded worker

On Linux, schedule the three local roles independently using
`scripts/fulfillment_worker.py` and trusted, absolute binary paths.
Provision mode-0700 directories for outgoing and incoming artifacts on each
system. Keep all keys and databases outside those directories.

```sh
# Billing system after invoice reconciliation
python3 scripts/fulfillment_worker.py stage --billing BILLING_BINARY --db BILLING_DB \
  --handoff-key-file HANDOFF_KEY --outbox BILLING_REQUESTS --limit 25

# Issuer system after requests arrive
python3 scripts/fulfillment_worker.py issue --issuer ISSUER_BINARY --ledger ISSUER_DB \
  --key-id ID --key-file ISSUER_SIGNING_KEY --handoff-key-file HANDOFF_KEY \
  --inbox ISSUER_REQUESTS --outbox ISSUER_REPLIES --limit 25

# Billing system after replies arrive
python3 scripts/fulfillment_worker.py collect --billing BILLING_BINARY --db BILLING_DB \
  --handoff-key-file HANDOFF_KEY --trust-file LICENSE_PUBLIC_KEYS_JSON \
  --inbox BILLING_REPLIES --limit 25
```

Transfer only completed `in_*.json` files through the private authenticated
channel you control. Preserve mode 0600 and publish complete files atomically
without overwriting an existing name. Once the destination has durably accepted
a copy, remove the source copy or archive it outside the spool. Neither billing
command accepts a signing key, and the issuer command never opens billing's
database or Stripe configuration.

Each run emits one JSON summary. Check the exit code and failed item IDs.
Successful inputs are consumed only after the issuer reply is durable or
billing has imported it. Failures remain in the inbox for retry. If a lost
reply leaves an invoice pending, staging again reproduces the same request,
and issuance returns the same license; collecting a duplicate is safe.
After repairing failed files, retry from the start. To continue past a
problem item, use `--after` with the summary's `last` value (organization
for staging, invoice for the other roles). Do not advance a saved cursor
permanently past failures; return to the start regularly to catch new work.
Use empty spools after a handoff key rotation, so old authenticated bytes are
not mistaken for new copies. The worker does not contact Stripe or transfer
files between hosts.

## Manual handoff

1. In billing, run `pilsner-billing --db BILLING_DB pending-fulfillment` to
   list currently paid invoices awaiting a current license. The list is in
   organization order and accepts `--after ORG` and `--limit 100`.
2. Run `pilsner-billing --db BILLING_DB export-fulfillment ORG --handoff-key-file
   HANDOFF_KEY` and transfer its JSON output to the issuer as a private file.
3. Run `pilsner-issuer --ledger ISSUER_DB --key-id ID --key-file SIGNING_KEY
   fulfill REQUEST_JSON --handoff-key-file HANDOFF_KEY` and transfer its JSON
   output back to billing.
4. Run `pilsner-billing --db BILLING_DB import-fulfillment REPLY_JSON
   --handoff-key-file HANDOFF_KEY --trust-file LICENSE_PUBLIC_KEYS_JSON`.
   The result identifies the invoice, whether it is current and published,
   and whether the reply was already recorded.
5. Download from the authenticated customer account or use
   `pilsner-billing --db BILLING_DB export-license ORG` to redeliver the
   latest published signed file. This can be the previous license while an
   invoice is pending. Install the bare envelope using
   `pilsner-enterprise --db MANAGEMENT_DB --trust-file ENTERPRISE_TRUST
   install-license ORG LICENSE_JSON`. The Enterprise trust file is
   separately provisioned and includes the issuer's public verification key.

Issuance and its receipt commit together before the issuer writes the reply.
If the output was lost, retry the same request. The issuer returns the same
artifact without allocating another revision; changed terms for the same
invoice are rejected. Re-importing the same reply is safe. If a new paid
invoice has superseded the in-flight request, billing can record the valid
historical reply without publishing it over the newer entitlement. Export the
new current request instead. Keep the invoice and issuer ledgers backed up
independently and treat the issuer ledger as authoritative for revisions.
To rotate the handoff key, update both trusted systems and export the current
request again; a request already fulfilled still returns its stored artifact.

The strict version 1 JSON contract caps request input at 4,096 bytes and reply
input at 280,000 bytes. The request includes `version`, `receipt` and a hex
HMAC-SHA256 `mac`; the reply adds `signed_license`. Authentication uses the
UTF-8 bytes of the compact receipt JSON in this field order: `invoice_id`,
`organization`, `license_id`, `paid_at`, `expires_at`, `quantity`.
Prepend `pilsner/fulfillment/request/v1` and a NUL byte for the request, or
`pilsner/fulfillment/reply/v1` and a NUL byte for the reply. In a reply, append
a NUL and the exact UTF-8 signed license string. Billing checks the reply
against its stored receipt and separately verifies the issuer signature.

The legacy commands `export-receipt`, `apply-receipt`, and
`import-license` remain for manual operator-controlled use; they are not an
authenticated file handoff. No live Stripe service, customer payment, key
transfer or external deployment is required to test this workflow.

To exercise the full path, build the issuer and set
`PILSNER_TEST_ISSUER_BINARY` to its executable before running
`cargo test --locked --manifest-path commercial/billing/Cargo.toml --test fulfillment -- --ignored`.
