# Android Markdown measurement

The guarded Android 16 x86_64 emulator ran the native Markdown fixture
using the production renderer from the current worktree. The APK reused
the fully rebuilt native Android app from [mobile-184](mobile-184.md),
with only its packaged Hermes entry bundle replaced by the existing
`markdown-formatting/native.tsx` fixture. Fixture APK SHA-256:
`d80aae640484448e527958dd3cd6794a9e424d3022e7d9a5d676afb2db41c5b5`.

The guarded SDK runner switched to the 300 dp wrapping fixture, used
compact text, then restored regular text. Android UI Automator reported
the whole fixture and its footer inside the viewport for all three
checks. The Markdown host and its last native child had no difference
in bottom edges in any mode. The measured heights were 678 px, 645 px,
and 678 px respectively. The contrast between the two text modes and
the restored height confirm that both transitions took effect.

Raw output:
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-184/markdown-measurement.log`.
This verifies the Android measurement assertion. It does not verify iOS,
screen-by-screen web parity, or the glyph appearance of every formatting case.
