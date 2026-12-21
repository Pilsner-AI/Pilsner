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

When a v2 client has no data connection, the relay repeats the active
connection list after about ten seconds. If the data connection is still
missing five seconds later, the relay closes that control socket with
code 1011. Its replacement receives a new list and a full attachment
window. Waiting clients retain their bounded queues. This handles a
stalled connection on one node; it does not move sessions between nodes.

The relay reads these optional limits at startup. Use decimal integers;
invalid limits prevent startup. A change requires a restart.

| Environment variable | Default | Allowed range |
| --- | ---: | ---: |
| `PILSNER_RELAY_MAX_CONNECTIONS` | 1024 | 1 to 1024 |
| `PILSNER_RELAY_INGRESS_BUDGET_BYTES` | 134217728 | 33554482 to 134217728 |
| `PILSNER_RELAY_MAX_PENDING_FRAMES` | 32 | 1 to 32 |
| `PILSNER_RELAY_MAX_PENDING_BYTES` | 2097152 | 1 to 2097152 |
| `PILSNER_RELAY_DATA_ATTACH_TIMEOUT_MS` | disabled | 1000 to 120000 |

Connection admission counts WebSockets and pending upgrades. An exhausted
relay rejects new upgrades with HTTP 503. Ingress accounting covers queued
frame payloads and overhead; it is not an overall process memory limit.
Pending limits apply per v2 connection ID. A peer exceeding capacity or
waiting too long for delivery closes with 1013. The relay discards its
pending frames and leaves other clients on that route connected.

The server ID and v2 connection ID are limited to 256 decoded UTF-8 bytes.
Invalid percent encoding and invalid UTF-8 are rejected before admission.
Omitted or blank versions select v1, which ignores the connection ID.
Treat generated v2 connection IDs as opaque.

Loopback tests exercise routing, attachment, binary and text framing, and
replay rejection. To check the independent Noise vectors, set
`PILSNER_PASEO_NOISE_FIXTURES` to the pinned Paseo checkout's
`packages/relay/src/noise/fixtures/nk-25519-chachapoly-sha256.json`.
