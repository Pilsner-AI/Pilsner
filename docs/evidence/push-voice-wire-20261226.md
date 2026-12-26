# Frozen mobile push and live voice wire checks

Paseo 0.20.1 (`ccec0727`) and 0.21.3 (`78ce8ef3`) SDKs used
`registerPushToken` and `unregisterPushToken` against a disposable Rust
host. Both pinned schemas accepted mobile feature flags and the three
push wire discriminators. The fixture checked preference persistence and
renewal, browser denial, and idempotent unregister. A different mobile
client gets the same acknowledgement without changing the original
registration. The supplied tokens were synthetic, delivery was disabled,
and no notification was sent.

Push request failures now use `rpc_error`, with the request type and the
correlation ID when supplied. Both pinned SDKs reject a denied browser
unregister immediately. The previous `error` frame was not a recognized
session message.

Both pinned codecs also decoded actual Rust live voice traffic. The
synthetic PCM journey exercised authentication, socket ownership, voice
and dictation capability flags, true and false voice mode and speaking
states, both `isLast` values, silence filtering, transcript and agent
delivery, and cancellation. No voice service or provider account was used.

`assistant_chunk` remains unverified: neither frozen server nor Rust
has an observed producer for this separate voice message. The pinned
server only tests its absence outside voice mode. Rust assistant turns
use timeline items, and text-to-speech uses `audio_output`.

Logs: `/srv/meshify/.meshify-work/build/pilsner/evidence/push-wire-156.log`
and `/srv/meshify/.meshify-work/build/pilsner/evidence/voice-wire-156.log`.
