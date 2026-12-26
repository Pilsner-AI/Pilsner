# Frozen terminal wire qualification

The live PTY fixture used the frozen Paseo 0.20.1 and 0.21.3 SDKs and their
protocol schemas. A disposable loopback Rust host launched a small Python
program in raw terminal mode. The program reported the exact bytes it
read and its controlling terminal size. Both pins passed.

- JSON `terminal_input` carried ordinary input, resize, palette and mouse.
  Binary slots also carried raw input and a resize using the same owner.
- No mouse bytes reached a program with reporting disabled. A real PTY
  received SGR down, release, drag and hover, X10 press-only encoding,
  and UTF-8 drag and release at a column beyond the legacy byte range.
  An out-of-bounds event was dropped.
- The PTY queried OSC 11 and DSR 996 at creation and after a live palette
  update. It received the exact new background and polarity, without a
  client-generated response.
- Both SDKs decoded create, subscribe, capture, release and kill responses.
  Their stream routers delivered live output to the subscribed slot.

Structured events support primary buttons and no-button motion, using
X10, VT200, button-motion, or any-motion tracking with the default, UTF-8,
or SGR encoding. The JSON variant has no modifier or explicit wheel
fields; client-encoded data still uses the existing ordinary input path.
The pinned upstream hosts accept these structured events but ignore them.
An older detached Rust worker also remains compatible and ignores the new
operation.

Run `tests/terminal_input_journey.py` with the CLI binary, Node executable,
dependency root, and the two pinned upstream checkouts. The local evidence
is `/srv/meshify/.meshify-work/build/pilsner/evidence/terminal-wire-156-live.log`.
No provider accounts or external services were used.
