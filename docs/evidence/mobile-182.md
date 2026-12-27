# Android emulator qualification

The guarded `mob182` slot launched a new KVM AVD, `Pilsner182`, with
Android 16 x86_64 Google APIs at 1080 x 2400, density 420. The SDK was
read-only input; all AVD state and outputs stayed on the Meshify SSD.
The development APK was `app.pilsner.mobile.debug`, SHA-256
`a18f258cecdac639faf2fe31995ff801eb61dd32c0bc92cb72260263b9bf2aad`.
It connected by password through ADB reverse to an isolated Rust host with
real providers disabled. This was the existing APK, not a new native build
from the current source tip.

- Image preview: opened a generated 4000 x 3000 resolution chart through
  native Files and enlarged it with the viewer's Zoom in controls. The
  magnified capture passed the contrast sampler (150 dark and 151 light
  pixels). A generated 6000 x 5000 chart also rendered at fit and passed
  (214 dark and 182 light). A physical pinch and decoded bitmap dimensions
  were not measured. The agent-device runner refused its state directory
  under the guarded root; the SDK and UiAutomator drove these checks.
- File autocomplete: typed `@resolution` into the native composer. The
  helper measured the whole matching row, then tapped it. The popover ended
  at pixel 1170, before the composer at 1202 and the IME at 1517. The
  insertion put `resolution-chart.png` in the editor, closed the popover,
  and left the Android keyboard shown.
- Composer: the editor stayed inside the viewport and its lower edge was
  at 1475, above the visible keyboard at 1517. The same unsent draft appeared
  after a force-stop and native deep link back to its agent. This exercises
  the XML containment assertion; it does not qualify the shared helper's
  remaining image comparison and cross-platform scenarios.

Captures, JSON snapshots, and logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-182`.
See `image-contrast.log`, `12-resolution-zoom.png`, `13-large-fit.png`,
`autocomplete.log`, `autocomplete-{before,after}.{json,png}`,
`composer-contained.log`, and `draft-preserved.log`.
No physical device, iOS, QR scan, fold posture, usage drag, native Markdown
measurement, toast animation, production signing, or live relay was qualified.
