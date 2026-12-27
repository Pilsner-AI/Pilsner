# Paired route compression

Two locally paired Rust daemons and a loopback relay exercise the Observe host
route without adding any file or terminal authority. The inner session
negotiates independently after a plain hello, uses the existing Rust frame
encoder and decoder, and preserves the per-route input bound and FIFO delivery.
Initial route negotiation and standalone host links remain plain.

Chromium uses the production SDK, routed transport and Web Streams codec. It
opens only the managing daemon socket, observes no encoded outer frames, reads
two compressed directory replies in order, and decodes their exact UTF-8 bytes.
The same browser fixture opens a direct SDK session, verifies that an unsupported
frame version closes its socket with WebSocket code 1002, and repeats a directory
request on the replacement socket.
The ordinary legacy connected-host file assertion is retained for its native
server fixture. It is not applicable to the Rust Observe grant, which does not
permit file access.

Verified in the offline SSD worktree:

- `routed-host-frame-compression.spec.ts`: two Rust browser cases passed;
  the legacy unrestricted file case was skipped by design.
- `tests/frame_transport.mjs`: Paseo 0.20.1 and 0.21.3 codecs passed direct
  negotiation, ordered raw and compressed requests and replies, and
  connection-scoped refusal.
- `tests/paired_route_wire_journey.py`: a split compressed request completed;
  a request over the logical limit closed only its own route, leaving the outer
  session and another route usable.

The rebuilt web export also passed `directory-bootstrap.spec.ts`: opening a
restored workspace, applying directory pushes, and reconnecting use one owned
bootstrap per connection. Archive subscriptions use the hydrated workspace
directory instead of starting a parallel fetch.

`host-version-after-daemon-restart.spec.ts` passed with a real isolated Rust
daemon stopped and restarted on the same endpoint and identity. Its browser
fixture substitutes only the version label in server_info. The previous
badge stays while offline, the new badge and help entry appear after reconnect,
and the page does not reload. This is not a cross-binary upgrade test.
