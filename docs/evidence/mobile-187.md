# Android clipboard persistence, sidebar toast and tool sheet

The guarded Android 16 SDK slot used the full x86_64 development APK
from [mobile-184](mobile-184.md). A real sidebar Copy path action on
the app at 2560 x 1600 (density 240) produced a native toast. GStreamer
decoded the recorded frames at the real presentation timestamps.
Eleven visible frames put the toast centre at y=1303, with 0 px of
vertical movement and a subsequent disappearance. The GStreamer path
was tested because FFmpeg was unavailable.

Two small fixture bundles exercised production components in the same
native APK container:

- The attachment service persisted the packaged 40,192-byte PNG as a
  native file, preserved its name and byte size, returned a local
  preview URI, and encoded the exact PNG bytes for send. The fixture
  deleted the attachment after testing. A separate Expo system
  clipboard image check did not complete; this verifies the native
  persistence scenario in `clipboard-image.mjs`, not an OS clipboard
  image round trip.
- The production ToolCallSheetProvider opened a synthetic failed shell
  call with 65 lines of error output. After scrolling to the bottom,
  its native error box ended at y=2274, exactly where Android's
  three-button navigation bar began. The ERROR heading had scrolled
  out of view, so the checker found the native scroll box by walking
  up from the visible fixture error text.

Evidence is in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-187`:
`clipboard-service.log`, `toast-dismissal.mp4`,
`toast-analysis.log`, and `tool-clear.xml`.
The tool and clipboard fixtures were local, development-signed APKs.
No iOS or physical device was used.
