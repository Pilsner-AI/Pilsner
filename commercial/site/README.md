# Pilsner storefront

The [Rust server](../billing/README.md) embeds the product demo, pricing and licensing, docs, release catalog, customer account, and sales page. The interactive workspace uses local samples only. Switching tasks changes the example conversation, branch, files, diff and test output without launching a process or sending prompts.

An unconfigured instance is a preview: checkout and release downloads remain disabled. A billing access key is required for purchases and account management. The browser handoff goes to Stripe-hosted Checkout or Portal and never asks for payment details in the Pilsner interface. Sales submissions are available to the local operator.

The public site at https://pilsner.app serves prebuilt pages and one
contact endpoint from a Cloudflare Worker. The website and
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
sales routes. The preview contact form is read-only. Search, code wrapping
and copying work locally. No Google container or Turnstile runs in previews.
The preview configuration has no custom domain or service binding.

For production, pass `--production` after a fresh output directory. This
selects the `pilsner-site` Worker with the apex and www custom domains,
clean paths, crawlable sitemap, robots file, article metadata and release
notice. Check the generated config and dry run from the output directory
with the dedicated Wrangler profile before deploying. After deploying,
compare every URL in sitemap.xml and every public asset to the export
over HTTPS. Expect 404 for /account, /sales, /api/catalog, /_headers,
/wrangler.jsonc and unregistered routes. Never point Wrangler at this
source directory or the billing server.

After publishing Pilsner packages, generate the download catalog from
the public repository without credentials. Give each export a new path:

    python3 -B scripts/public_downloads.py BUILD/releases.tsv
    BUILD/pilsner-site BUILD/production --production --releases BUILD/releases.tsv

The fetcher checks the public repository identity, latest stable release
and newest eligible beta among the 100 most recent releases. A beta with
the same or lower version than stable disappears on promotion. Only
uploaded packages with a GitHub SHA-256 digest and the expected release URL
qualify. The exporter validates channel, version, platform, filename and
checksum before writing the site. Never deploy catalog test fixtures.
Without `--releases`, the site continues to show the development preview.
The Rust exporter embeds the root `CHANGELOG.md` at compile time. Rebuild
it after editing notes. Keep the corresponding entries in `CHANGELOG.zh-CN.md`
in sync and run `scripts/public_downloads_test.py` from the checkout root
with the compiled exporter and an unused destination. The test verifies
minor-version links, absent-note fallback, both languages and promotion.
If a published catalog cannot be refreshed, keep the previous deployment.
Check both `/download` and `/download?channel=beta` against the release
and verify the linked files independently before directing users there.

Production writes the Worker and config beside the public directory.
Only the contents of public are site assets. Keep the D1 database,
the destination binding, the verified sender and the Turnstile secret
with the Worker. Run these checks before deploying:

    node commercial/site/analytics-test.cjs BUILD/production/public
    node --test commercial/site/worker/contact.test.mjs
    PILSNER_MINIFLARE_MODULE=/absolute/path/to/apps/workspace/node_modules/miniflare node commercial/site/worker/runtime-test.cjs

The first check validates a single production container, matching CSP
hash and the absence of public mailbox addresses. The existing GTM
container sends page views to GA4. Do not add a parallel Google tag.
After changing the bootstrap, recompute its hash over the exact inline
script bytes. The local runtime check invokes workerd and D1 with an
intercepted verification service; it never contacts an external mailbox.

The private embedded service uses the same form with its own SQLite store.
Read records locally with `pilsner-billing --db PATH contacts --after ID`.
The hosted form uses separate delivery settings. Keep mailbox addresses and service credentials out of static pages.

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
