# Current pairing QR geometry

The current source head passed the owner invitation geometry journey on Linux
with the Rust daemon and relay binaries from the Meshify build volume.

```text
PILSNER_E2E_BINARY=/srv/meshify-work/build/pilsner/target/release/pilsner \
PLAYWRIGHT_BROWSERS_PATH=/srv/meshify/.meshify-work/build/pilsner/playwright-browsers \
npx playwright test e2e/browser/pair-device-relay.spec.ts \
  --grep 'lists authenticated devices' --project=browser
1 passed (16.0s)
```

The journey generated an owner invitation, opened the QR view, and verified the
QR image stays within its tile at the default and 320px compact viewport. This
is current browser/responsive evidence; native Android/iOS package geometry
remains a separate qualification item.
