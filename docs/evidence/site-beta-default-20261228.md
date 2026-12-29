# Public beta website refresh

Date: 2026-12-28 UTC

The public website was rebuilt from the current source and deployed to the
existing `pilsner-site` Worker. The release catalog contains the public
`v0.2.0-beta.3` Linux archive:

- Archive: `pilsner-linux-x86_64-0.2.0-beta.3-1269e558.tar.gz`
- SHA-256: `295e28c7950864da47b6dd24cfb5e2616356d6c26182fee02ec6adbc4e6d4a3b`
- Deployment: `bef34954-5dc3-4348-9073-f972db705baa`

The catalog renderer now shows beta releases by default when no stable release
exists. The stable section remains present but hidden and explains that stable
qualification is in progress. `?channel=beta` continues to work.

Verification:

- `rustc --edition 2024 -Dwarnings commercial/site/preview.rs`
- Wrangler 4.173.1 dry run: 80 assets, production bindings resolved
- `node commercial/site/analytics-test.cjs`: passed on 59 pages
- HTTPS checks for `/`, `/download`, `/download?channel=beta`, `/changelog` and
  `/guides`: HTTP 200

The browser automation suite was not rerun in this shell because the Playwright
module is not installed. The source-level static and analytics checks passed.
