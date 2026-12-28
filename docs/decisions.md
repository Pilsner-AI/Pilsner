# Decisions

- 2026-12-28: Build Pilsner Roam as a first-class collaboration layer before
  the remaining stable-release closure. Community workspaces use Viewer,
  Participant, Editor, Admin and Agent roles; Enterprise policy can cap those
  capabilities. Hosted Remote is a paid add-on, while direct, SSH, VPN and
  self-hosted relay remain independently available. Arbitrary generated app
  surfaces are deferred until the rest of the product and release work is
  complete.

- 2026-12-28: Use one public Pilsner release repository at
  `Pilsner-AI/Pilsner`; keep `Pilsner-Private` private for development. Publish
  one product and one release stream. Enterprise capabilities are unlocked by a
  valid Enterprise license in the same installation and release line.
- 2026-12-28: The public launch is `v0.2.0-beta.3`. The website may announce and
  distribute the beta while stable native, external-integration, commercial,
  and remaining parity evidence is still being qualified.

- Private integration on main, local worker branches. No milestone PR requirement.
- Keep existing Paseo installations independent. Only import into a fresh home.
- Keep the storefront in commercial/site while the Rust billing server
  embeds it. The public preview exports only static assets and is independent
  of checkout. Separate the repository if publishing ownership or access diverges.
- Fixed reference: Paseo 0.21.3 and Hub 0.12.0, with a 0.20.1 migration fixture.
- Preserve the Expo presentation on desktop, web and mobile. Isolate Chromium
  browser content. Use Rust for process, protocol, storage and service ownership.
- Keep conventional local development free. Community builds require no account.
  No arbitrary plugin installation. Port bundled features as application code.
- Use the owner-selected glass and outlined Pilsner wordmark across the app
  and website. The supplied kit uses gold #F4B41A and brown #5C3310.
- Sell Enterprise per enrolled host per month or year. Retiring a machine immediately
  releases capacity. Viewing clients do not count. Signed policy leases default to
  24 hours, clipped to the license end. No renewal grace period.
- Enforce managed operations inside Pilsner. A local owner recovers company data;
  losing the management link does not grant unrestricted access.
- Customer-hosted Hub and relay are Community features. Vendor-operated remote
  control and managed compute remain post-launch.
- Use separate private billing and signing systems. No live charges during development. Publish the complete production release
  when ready; the long soak was canceled by the owner. The existing private
  Linux prerelease is a development preview. Dollar pricing and legal seller are not set.
  The owner authorized the public static website before general availability.
  Keep checkout and account routes out of that export. The public site now
  has a single contact form, with private Cloudflare storage and delivery
  to the verified shared inbox. Never publish mailbox addresses. Enable
  GA4 only in production, using the existing GTM container once per page.
