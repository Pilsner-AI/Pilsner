# Pilsner Remote

This crate contains the signed-ticket and channel-authorization primitives for
the hosted Remote relay. Tickets authorize an opaque encrypted channel between
an enrolled host and client; the relay can validate identity, audience, scope,
and expiry without decrypting workspace content.

The hosted service is an optional paid Remote add-on. Self-hosted relay and
direct, SSH, and VPN connections use the same collaboration protocol without
depending on this service.
