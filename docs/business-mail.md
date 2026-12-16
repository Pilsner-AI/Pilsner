# Pilsner business mail

Microsoft 365 hosts the shared inbox for pilsner.app. Cloudflare is the
authoritative DNS provider. The domain is not the Microsoft tenant default.
Keep the tenant identity, sign-in material and delegated user list out of
the checkout. Read current assignments from Exchange Online.

The shared mailbox uses info@pilsner.app. Support, sales, legal, security
and webmaster are SMTP aliases. An explicit FullAccess grant lets the
designated user open the mailbox. Sending as the mailbox is separate.
Hermes access is deferred to the owner's other machine.

On 2026-12-15 Microsoft Graph confirmed the domain was verified, Email was
enabled and the tenant default was unchanged. Exchange confirmed DKIM was
enabled and valid. The external test to the support alias and the separate
test to a previously unused address each matched one Delivered record on
the shared mailbox. The second trace included the scoped transport rule.
An original recipient's redirect or drop is not a delivery result; match
the destination record using the same message identifier.

## Routing

The Exchange rule "Pilsner - route unrecognized recipients to shared inbox"
matches envelope recipients ending in `@pilsner\.app$` and redirects them
to info@pilsner.app. The mailbox itself is excluded. The accepted domain is
InternalRelay so Exchange accepts recipients that have no directory entry.
There is no downstream mail server. If adding another mailbox, exempt it
from the rule before accepting mail for it.

To turn off the catch-all, restore the accepted domain to Authoritative
first. Confirm delivery to the named addresses before disabling the rule.
Do not leave unknown recipients in InternalRelay with no active redirect.

## Verification

- Check authoritative nameservers and independent recursive DNS for the
  Microsoft-provided MX, SPF, Autodiscover and both DKIM CNAMEs.
- Check the signing configuration in Exchange. Published CNAMEs alone do
  not demonstrate signing. A signed outbound test needs a sender grant.
- DMARC starts in monitoring mode. Review reports at the security alias
  before considering enforcement.
- Send separate external tests to a named alias and an unused address.
  Verify both land once in the same shared inbox; check Exchange message
  trace if either bounces. Do not record message bodies or sender data here.
- After a DNS or policy change, repeat the checks for this domain only.
  Inbound mail routing is independent of the website build.

## Contact form

The public site links to /contact with an optional topic fragment.
Keep recipient addresses in the private Worker configuration, never in
the public directory. The site uses Cloudflare Email Sending on
forms.pilsner.app. The bounce MX and SPF, DKIM and DMARC records live
under this subdomain. Do not enable Cloudflare inbound routing or replace
the Microsoft root MX. The existing shared inbox is the sole verified
destination of the MAIL binding.

Apply commercial/site/worker/contact.sql to the dedicated pilsner-contact
D1 database before first use. A managed Turnstile widget is restricted
to the two public hosts. Store its secret with Wrangler as TURNSTILE_SECRET
on pilsner-site. The site key is public. Use the siteforms profile for
database and mail administration and sitepublish for Worker deployments.

After a same-origin POST passes validation, rate limits and Siteverify,
the Worker commits a receipt before responding. Retries with the same
UUID and payload return that receipt. Email is a separate delivery step.
The ten-minute trigger drains up to ten waiting messages and clears expired
rate counters. A failed or interrupted delivery may already have reached
Exchange; review uncertain rows against the mailbox before using the
bounded single-record requeue in contact.sql. Never automatically resend
uncertain messages. Check operational state without printing contact data:

    SELECT delivery_state, count(*) FROM contact_receipts GROUP BY delivery_state;

An accepted send indicates handoff, not mailbox delivery. Verify receipt
in Microsoft 365 separately. The owner confirmed delivery from production
08 on December 16, 2026. The production endpoint has no public read API.
For removal requests, identify the specific record privately, remove it
and its mailbox copy under the applicable retention policy, and avoid
copying its contents into logs, Git, screenshots or build evidence.
