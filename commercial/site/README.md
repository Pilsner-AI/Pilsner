# Pilsner storefront

The [Rust server](../billing/README.md) embeds the product demo, edition comparison, docs, release catalog, customer account, and sales page. The interactive workspace uses local samples only. Switching tasks changes the example conversation, branch, files, diff and test output without launching a process or sending prompts.

An unconfigured instance is a preview: checkout and release downloads remain disabled. A billing access key is required for purchases and account management. The browser handoff goes to Stripe-hosted Checkout or Portal and never asks for payment details in the Pilsner interface. Sales submissions are available to the local operator.

For a public preview of pilsner.app, compile the standalone Rust exporter.
Use a fresh output directory on your build volume. Follow docs/workstation.md
on Meshify, including for Wrangler. Run from the repository root:

    rustc --edition 2024 -Dwarnings commercial/site/preview.rs -o BUILD/pilsner-site
    BUILD/pilsner-site BUILD/site-preview
    node commercial/site/preview-test.cjs BUILD/site-preview/public
    wrangler deploy --dry-run --config BUILD/site-preview/wrangler.jsonc --outdir BUILD/site-preview/dry-run

Only the public directory contains deployable assets. Open public/index.html
locally to review. The export includes a 404 page, restrictive response
headers, and relative links for offline browsing. It excludes account and
sales routes, API code and every form. Its configuration has no custom
domain or service binding. No deployment or DNS change is part of a build.

Use PILSNER_PLAYWRIGHT_MODULE and PILSNER_BROWSER_PATH to select Playwright
and the browser executable. The browser-test.cjs test covers all eleven service
routes, while preview-test.cjs exercises all nine public pages at five widths,
including section links, the Atlas review, machine counts and scrolling
long commands on phones. Both run in
the billing website CI job with Chromium. For a second engine, set
PILSNER_PREVIEW_ENGINE to firefox or webkit for preview-test.cjs. Leave
PILSNER_BROWSER_PATH unset to use Playwright's installed browser.

The public field guides live in separate HTML fragments registered in
guides.rs. The static exporter emits each as an independent page. The
self-hosted router uses the same list and embeds only the requested guide.
Keep links relative to the site root in source; the exporter translates
them for offline reading. The machine counter is an example, independent
of license activation and purchase quantity.

Self-hosted Latin font subsets: DM Sans variable (Fontsource 5.3.1),
Manrope variable (5.3.2) and IBM Plex Mono Regular (5.3.2). Original OFL
licenses and notices are in fonts/ and included at /fonts/licenses.txt.
The glass icon, gold mark and outlined wordmark come from the approved
Pilsner logo kit. The landscape and sample project are original Pilsner assets.
