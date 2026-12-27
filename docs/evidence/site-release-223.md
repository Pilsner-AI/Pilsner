# Public website release, 2026-12-27 UTC

Pilsner site source `20c52551`, changelogs `f83ddcf3`. Wrangler 4.173.1
deployed version `3959f397-480c-4ae9-9b78-10ec114c2ec2` to the apex and
www routes. The previous version was `f4ce51b2-7bc2-4490-9d25-0c92d2c6463b`.
This was a website publication only. There was no release catalog, binary
publication, account, or payment route in the deployed export.

The build renders the reviewed English release bullets and checks the
matching Chinese version, date, sections, bullet counts and links.
Published versions with known notes target one anchor per minor version.
Absent entries fall back to the changelog index. The catalog fixtures
covered stable and beta selection, promotion and rejection of private,
draft or malformed assets. The channel UI passed at 390 and 1440 px;
the full preview passed on five widths. Both the stable and beta files
in those tests are synthetic and were absent from the live site.

Before publishing, the only expected differences after accounting for
Cloudflare's injected beacon were the changelog and the two shared files
for channel selection. Wrangler uploaded those three. After publication
all 77 apex HTTPS checks passed: site pages and assets matched the generated
bytes after removing the extra Cloudflare beacon, and six private or invalid
paths returned 404. Analytics and query privacy passed for 59 generated
pages including 404. Nine contact cases and a local workerd/D1 replay
passed without delivering mail. Database and mail configuration are unchanged.

Local evidence under `/srv/meshify/.meshify-work/build/pilsner/evidence/`:
`site-223.log` (the separate release rehearsal timed out in Git setup),
`release-notes-tests-224.log` (all six passed on rerun), `site-qualified-223.log`,
`site-rollback-223.log`, `site-before-224.log`, `site-deploy-223.log`,
`site-after-224.log`, `site-223/changelog-{390,1360}.png`.
