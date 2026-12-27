# Pilsner billing

Run the opt-in [sandbox journey](../../scripts/stripe_sandbox_journey.py) from
the repository root with a dedicated Stripe CLI configuration file and
current local binaries. It creates a new test customer and subscription.
Use a private test-only profile with a restricted test key and exactly one
monthly and one yearly recurring price for a single product. The harness
requires Stripe CLI, Python with cryptography, the installed workspace
dependencies and Chromium for Playwright. Do not pass credentials as flags.

```sh
python3 -B scripts/stripe_sandbox_journey.py --profile /private/test/stripe.toml \
  --stripe /tools/stripe --billing /build/pilsner-billing \
  --issuer /build/pilsner-issuer --management /build/pilsner-enterprise
```

The local listener receives Stripe CLI forwarded test events. The script
uses temporary signing, policy and handoff keys and a new loopback database.
Only the test organization it creates is eligible for cleanup. Set the
corresponding test subscription to cancel at period end if the harness is
forcibly interrupted. For deployment use a secret store for restricted API
and webhook credentials. Check active Stripe Tax registrations before
enabling tax collection; this rehearsal does not enable automatic tax.

With `--renewal`, the test adds a short trial to its own paid sandbox
subscription. It waits for Stripe to generate a new cycle invoice, verifies
the subscription, customer, invoice reason and test mode, then accelerates
collection of the draft. The CLI listener must deliver a signed paid event
and the third offline revision must have the new expiration. The test does
not change the machine clock or use a production endpoint.

This private test service serves the storefront and handles recurring Enterprise purchases, quoted per machine. Checkout and customer account management use Stripe-hosted pages. Pilsner does not collect card data. The service refuses live API keys and live webhook events.

Build with `cargo build --locked --manifest-path commercial/billing/Cargo.toml`. In a private disposable directory, run:

```sh
pilsner-billing --db billing.sqlite create-account ORG
pilsner-billing --db billing.sqlite serve --listen 127.0.0.1:8891
```

The first command prints a one-time billing access key. Give it to a previously verified organization administrator through a secure channel. Only its digest is stored. Use `rotate-access-key ORG` to replace it. The preview serves product, pricing, documentation, download, account, and sales pages without Stripe credentials. It does not have published binaries. The service binds only to loopback. Use a private TLS reverse proxy with rate limits for a dedicated sandbox; disable request body and authorization logging. Keep SQLite and its journal in a private directory and back up the billing and issuer databases separately.

Pass `serve --config PRIVATE_CONFIG` to enable sandbox billing and configure download links. On Unix the config file must be mode 0600, ideally a file mounted from a secrets vault. The JSON has this structure:

```json
{
  "origin": "https://pilsner-sandbox.example",
  "pricing": {
    "monthly": { "stripe_price": "price_your_monthly_variant", "display": "Your local monthly price" },
    "annual": { "stripe_price": "price_your_annual_variant", "display": "Your local annual price" },
    "max_machines": 100,
    "checkout_label": "pilsner-checkout-RandomAb"
  },
  "downloads": [],
  "stripe": { "restricted_key": "<test restricted key>", "webhook_secret": "<test endpoint signing secret>" }
}
```

Use a single Enterprise Product with fixed per-unit monthly and annual recurring Prices. The UI displays the text you configure; keep it consistent with the Stripe prices. Keep the two Price IDs active in this service as long as they occur on subscriptions. Download entries have `platform`, `version`, `url` (HTTPS), and `sha256` (64 hex characters). List only approved artifacts with reproducible checksums. Prices, release files, an endpoint secret, and a test restricted key are operator-provided; this repository contains none.

Set up the test Customer Portal for cancellation, payment methods, and invoice history. Leave Portal price and quantity editing disabled; the account page owns seat changes. A paid increase uses Stripe proration and pending updates. A reduction or restoration within already paid capacity changes the next recurring quantity without reducing the signed current term. The issuer refuses fulfillment below the number of assigned seats; reclaim assignments before the next paid term. After Stripe confirms a subscription is canceled and the prior paid term has ended, the organization's administrator can open a new Checkout from pricing using the same billing access key. The new Checkout reuses the Stripe customer. A completed Checkout whose subscription Stripe reports as `incomplete_expired` can also be cleared; submit again to start a fresh session. A subscription that is only past due or marked to cancel later remains blocked. Unresolved or mismatched Stripe state requires operator review. Refunds, disputes, and chargebacks do not automatically alter previously signed offline files. Use an explicitly signed revocation and distribute it when necessary.

Configure the webhook for `invoice.paid` at `/api/stripe/webhook`. Grant the restricted key only the permissions for Checkout Sessions, subscriptions, invoices and invoice lines, and Customer Portal sessions. Webhook signatures are checked against the exact bytes with a five-minute time tolerance. No Checkout redirect, webhook alone, unpaid invoice, or client-supplied price grants seats. A replacement purchase must match the completed Checkout's customer, subscription, price, and quantity. Its invoice must be paid and start at or after the previous paid term's end. Retired subscriptions cannot advance the ledger, even if a delayed invoice arrives. A duplicate webhook for the same invoice does not produce another entitlement. Schedule `pilsner-billing --db billing.sqlite reconcile --config PRIVATE_CONFIG` to process queued invoices. The worker confirms invoice status and validates the Stripe subscription, line price, quantity, and paid interval. For billing cycles paid before an existing term ends, the paid period end extends coverage without a gap. Retry failed runs; an invalid or unrelated invoice cannot create a license. Monitor worker status and protect the invoice metadata from arbitrary changes.

Each reconciliation run visits at most 100 invoices. It saves its scan position
before contacting Stripe and wraps once it has visited the batch's original
queue. If a process exits or Stripe is unavailable, queued invoices remain
eligible for retry. Inspect failed runs and keep running the worker during
recovery so later payments and older retries both progress.

For repeatable fulfillment by the isolated issuer, use the [authenticated
file handoff](../../docs/fulfillment.md). The manual fallback is:

1. In billing, run `pilsner-billing --db billing.sqlite export-receipt ORG > receipt.json`.
2. Transfer the receipt to the isolated issuer over an authenticated operator-controlled channel, then run `pilsner-issuer --ledger ISSUER_DB --key-id LICENSE_KEY --key-file PRIVATE_KEY apply-receipt receipt.json > license.json`. The receipt is not itself a proof of payment. Verify the transfer and expected terms. Repeated fulfillment of the same receipt returns the same signed file.
3. Import the signed file into billing with `pilsner-billing --db billing.sqlite import-license ORG license.json --trust-file LICENSE_PUBLIC_KEYS_JSON`. The trust file is a map from issuer key IDs to hex-encoded Ed25519 public keys. Billing verifies the signature, account scope, paid expiry, quantity, and revision before exposing the file to the account. The license signing key never enters billing.
4. The account shows when payment is reconciled but fulfillment is pending. After fulfillment, download the signed file and install it alongside the independently configured trust keys. Assign paid machines via the issuer and distribute newly signed revisions and policy leases before expiry.

Sales inquiries are stored in the private database and available to an operator with `pilsner-billing --db billing.sqlite sales --after ID`. No email is sent automatically. Rate limit submissions at the private ingress and apply your documented retention policy.

Stripe Tax is disabled. Confirm jurisdictions and registrations with the business and verify active registrations and product tax codes before enabling collection. No live Stripe account, customer payment, release, or external deployment has been tested or configured by this implementation.

To run the fixtures, use `cargo test --locked --manifest-path commercial/billing/Cargo.toml` and the sibling issuer's test command. The loopback Stripe fixture covers hosted session requests, webhook validation and deduplication, quantity updates, invoice ordering, canceled and unpaid Checkout recovery, and signed-license download authorization. For the browser smoke test, install Playwright and Chromium in a disposable test environment and run `node commercial/site/browser-test.cjs PATH_TO_BILLING_BINARY`.
