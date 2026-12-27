# Stripe sandbox checkout and offline activation, 2026-12-26 UTC

Used the official Stripe CLI 1.57.0 with a temporary restricted test account.
No live transactions or automatic tax collection. No credentials, checkout
URLs, payment objects, account identifiers or license files are stored here.

- Stripe accepted monthly and annual test prices, a hosted Checkout session
  and an idempotent retry. Chromium completed the hosted test-card form for
  a Checkout created by the Rust billing service.
- Stripe returned an active subscription and a paid invoice for two machines.
  A local test webhook signer replayed the sandbox event twice. Billing recorded
  one receipt after fetching the authoritative Stripe state.
- Separate stage, issue and collect workers delivered the signed entitlement.
  Two authenticated downloads agreed. A change to three machines through the
  Rust service produced a paid proration in Stripe. Replaying the old invoice
  did not undo the increase. The next signed entitlement granted three machines.
- Offline Enterprise imported revisions one and two with the same paid term,
  accepted an identical retry, and rejected rollback and the wrong organization.

The first sandbox run did not establish automatic renewal or forwarding
from Stripe. See the independent rerun below.
The test profile, ephemeral signing material and billing state stay separate
from customer packages. The local regressions are in
`commercial/billing/tests/fulfillment.rs` and `commercial/billing/src/stripe.rs`;
see `billing-153-acceptance.log` and `fulfillment-worker-153.log` in the
workstation evidence directory. Production credentials and Checkout are disabled.

## Signed delivery and activation rerun

The dedicated restricted Stripe CLI test profile authenticated an
`invoice.paid` listener forwarding to an ephemeral loopback billing server.
The server verified the signature and queried the provider before granting
capacity. No synthetic signatures were used for this rerun. Chromium completed
the hosted test form for a new organization after verifying a repeated
Checkout request returned the same session and the unpaid account had no
license. The signed purchase granted two machines, then the paid proration
granted three. Each stage/issue/collect pass handled exactly one receipt.

For both deliveries the management executable verified the signed license
and returned the expected organization ID, revision, machine capacity and
paid expiration. Download and import retries were identical. Reinstalling
revision one after revision two returned a stale revision error. Account
recovery invalidated the previous access key while preserving the license.
Stripe confirmed cancellation at the end of the term. The harness checks
that the active license remains current and that there are two paid receipts.
It expires incomplete test sessions or schedules cancellation for its own
test subscription during cleanup.

The complete run is `stripe-direct-181g.log` in the SSD evidence directory.
`billing-181-acceptance.log` passed seven ordinary tests and both opt-in
issuer/worker tests. `issuer-181-acceptance.log` includes early renewal,
seat capacity and enrollment preservation. These exercise an authenticated
local test listener, not a deployed public webhook endpoint. The restricted
profile rejects test-clock creation, so automatic renewal used a controlled
invoice fixture, not a Stripe clock. No live subscription was accessed.

## Provider-created renewal, 2026-12-27 UTC

`stripe-renewal-227.log` passed the complete `--renewal` journey. A short
trial on the newly purchased test subscription advanced its billing cycle.
Stripe created a positive `subscription_cycle` invoice. The harness checked
test mode, organization, customer and subscription before accelerating
finalization and collection of only that test invoice. The signed CLI
forwarder and server-side invoice lookup produced a longer three-machine
term. The offline manager accepted revision three and Stripe confirmed
cancellation at term end. This covers provider-created renewal and paid
delivery, not an unattended collection interval or a public webhook.

The first run stopped during reconciliation. A scoped re-fetch of its
four sandbox invoices recovered three paid receipts and ignored the
zero-value adjustment. The harness now reports a fixed failure category
and retries transient reconciliation failures up to three times. The
production code walks bounded batches with a durable high-water mark so
100 unresolved invoices cannot hide the next payment or starve retries.
All ten billing tests and strict Clippy passed in `billing-225.log`,
including worker restart, duplicate delivery and offline fulfillment.
