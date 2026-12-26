# Host and integration verification

Run date: 2026-12-26 UTC. Linux x86_64, Rust 1.100.1, disposable profiles
and isolated loopback networking. No provider subscription was used.

The daemon library suite passed 135 tests, including
`speech_provider_overrides_are_independent_and_never_rewrite_saved_preferences`.
The test loads the speech settings document, supplies separate overrides for
dictation, voice input, voice output and the preferred agent, and verifies the
effective values, their sources and fallback to the saved values. A partial
patch can clear either model or provider independently; invalid types, unknown
fields, empty names and overlong provider values fail validation.

The two `voice_policy` tests verified the owner-only projection, persisted
model preference, viewer denial, profile privacy and permission checks on
the currently bound agent. Mirroring the frozen server, storing a voice LLM
preference does not start an agent or redirect an active conversation. Live
speech services require separate credentials and explicit owner configuration.

The document upload test passed with the client's 60-second post-FileEnd
receipt budget. Verification still checks private receipts, malformed
documents, unauthorized previews, altered content and queue metadata.
The web asset tests verified scheme hints, multiple forwarding headers,
SPA fallback, HEAD, byte ranges and precedence of built-in routes. See
`host-180-integrated.log`. The Tailscale unit fixture independently passed
under umask 022 after using the production private-home initializer
(`deployment-180.log`).

The Hub test run used the private PostgreSQL 16.16 engine. All 34 fresh
databases passed, followed by the schema 21 backup seed and restore into
a separate database with migration and receipt/lease checks. The Keycloak
26.4.7 fixture passed all 11 OIDC, SAML and SCIM browser checks. The logs
are `postgres-180.log` and `keycloak-180.log`. These are operator-hosted
reference services, not customer deployments or live provider webhooks.
