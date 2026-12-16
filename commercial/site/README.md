# Pilsner storefront

The [Rust server](../billing/README.md) embeds the product demo, edition comparison, docs, release catalog, customer account, and sales page. The interactive workspace uses local samples only. Switching tasks changes the example conversation, branch, files, diff and test output without launching a process or sending prompts.

An unconfigured instance is a preview: checkout and release downloads remain disabled. A billing access key is required for purchases and account management. The browser handoff goes to Stripe-hosted Checkout or Portal and never asks for payment details in the Pilsner interface. Sales submissions are available to the local operator.

The public site at https://pilsner.app is a static export. The website and
the developer preview can be published before application binaries are ready.
For a local copy, compile the standalone Rust exporter.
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

For production, pass `--production` after a fresh output directory. This
selects the `pilsner-site` Worker with the apex and www custom domains,
clean paths, crawlable sitemap, robots file, article metadata and release
notice. Check the generated config and dry run from the output directory
with the dedicated Wrangler profile before deploying. After deploying,
compare every URL in sitemap.xml and every public asset to the export
over HTTPS. Expect 404 for /account, /sales, /api/catalog, /_headers,
/wrangler.jsonc and unregistered routes. Never point Wrangler at this
source directory or the billing server.

Nested articles use the shared Rust renderer for linked, structured
breadcrumbs. Register new articles in guides.rs, add their parent link
to the appropriate index and cover their directory in preview-test.cjs.
The production export includes a 1200 by 630 social card. Rebuild it
with `node commercial/site/share-card.cjs` using the same Chromium
environment as the preview test after changing the logo or illustration.

Use PILSNER_PLAYWRIGHT_MODULE and PILSNER_BROWSER_PATH to select Playwright
and the browser executable. The browser-test.cjs test covers all public pages
and two service routes. preview-test.cjs exercises the static pages at five widths,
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
