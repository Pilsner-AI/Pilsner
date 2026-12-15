# Pilsner business mail

Microsoft 365 hosts the shared inbox for pilsner.app. Cloudflare is the
authoritative DNS provider. The domain is not the Microsoft tenant default.
Keep the tenant identity, sign-in material and delegated user list out of
the checkout. Read current assignments from Exchange Online.

The shared mailbox uses info@pilsner.app. Support, sales, legal, security
and webmaster are SMTP aliases. An explicit FullAccess grant lets the
designated user open the mailbox. Sending as the mailbox is separate.
Hermes access is deferred to the owner's other machine.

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
  The shared inbox and mail routing are independent of the website build.
