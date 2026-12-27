# Responsive pairing QR check

The legacy pairing QR tile now uses the available sheet width with a 224px
maximum instead of a fixed width. The Metro warmup also tolerates a 404 for an
optional inline-require chunk while keeping the entry bundle strict.

Focused browser qualification passed against the Rust release host and relay
fixtures at the 320px by 568px viewport:

```text
PILSNER_E2E_BINARY=/srv/meshify-work/build/pilsner/target/release/pilsner \
PLAYWRIGHT_BROWSERS_PATH=/srv/meshify-work/build/pilsner/playwright-browsers \
npm --prefix apps/workspace/packages/app run test:e2e -- \
  e2e/browser/pair-device-relay.spec.ts --grep 'lists authenticated devices'
1 passed (19.3s)
```

The native Android QR journey still requires a device qualification run; this
record covers the responsive web layout and the shared pairing component.
