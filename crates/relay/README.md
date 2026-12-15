# Pilsner relay

Run `pilsner-relay --listen 127.0.0.1:4000` or set
`PILSNER_RELAY_LISTEN`. The single-node service provides `/ws` and the
`/healthz` and `/readyz` probes. Put it behind a TLS reverse proxy for use
over the internet. Keep the advertised server and connection IDs private;
the relay uses them for routing and does not authenticate their ownership.

Routing follows the v1 and v2 routes of the Paseo relay pinned in
[upstream.md](../../docs/upstream.md). The v2 protected endpoint codec uses
Paseo's Noise NK handshake and framing; the relay forwards records without
decrypting them. The codec requires the daemon's trusted public key and
does not downgrade to legacy encryption. Use separate v2 connection IDs
for independent protected handshake and nonce state.

Loopback tests exercise routing, attachment, binary and text framing, and
replay rejection. To check the independent Noise vectors, set
`PILSNER_PASEO_NOISE_FIXTURES` to the pinned Paseo checkout's
`packages/relay/src/noise/fixtures/nk-25519-chachapoly-sha256.json`.
