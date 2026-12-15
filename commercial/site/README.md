# Pilsner storefront

The storefront is served by [the private billing service](../billing/README.md) with no static tooling dependencies. It includes the product page, editions and pricing, an operator reference, release download catalog, licensed customer account, and sales inquiry. The illustrated worktree schematic is inline SVG. History and navigable URLs work directly against the service.

An unconfigured instance is a preview: checkout and release downloads remain disabled. A billing access key is required for purchases and account management. The browser handoff goes to Stripe-hosted Checkout or Portal and never asks for payment details in the Pilsner interface. Sales submissions are available to the local operator.

The optional Chromium smoke test opens all six routes on desktop and mobile, checks pricing and account controls, and submits a disposable inquiry.
