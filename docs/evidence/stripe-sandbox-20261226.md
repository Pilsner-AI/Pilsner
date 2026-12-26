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

The sandbox denied test-clock creation. This run does not establish automatic
renewal or direct delivery of a Stripe-signed webhook to a public endpoint.
The test profile, ephemeral signing material and billing state stay separate
from customer packages. The local regressions are in
`commercial/billing/tests/fulfillment.rs` and `commercial/billing/src/stripe.rs`;
see `billing-153-acceptance.log` and `fulfillment-worker-153.log` in the
workstation evidence directory. Production credentials and Checkout are disabled.
