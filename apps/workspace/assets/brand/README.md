# Brand assets

The approved Pilsner masters are in `pilsner/`: a brown glass on a gold tile for the app icon, the standalone glass, and two horizontal lockups. The lockups use outlines of Plus Jakarta Sans ExtraBold (SIL Open Font License 1.1); no font is needed to render them. See `pilsner/README.txt` for the kit attribution.

For iOS and macOS, run `node assets/brand/build-app-icons.mjs --apple-only`
from the workspace to regenerate both Icon Composer documents. The glass uses
the original brown on gold by default, gold on espresso in dark mode, and
high-contrast grayscale for user-selected tints. All three share one SVG mask.

The remaining marks, lockups, font, and preview assets preserve the original **Paseo** and **Paseo Hub** artwork.

## Brand architecture

- **Paseo** (butterfly mark): the local client, daemon, CLI, SDK, and small account features (sign-in, share links, tunnels).
- **Paseo Hub** (flower mark): the software factory, team features, hosted service, and paid plans (`Hub Free`, `Hub Solo`, `Hub Team`).
- **Hub** (flower mark + `Hub`): used only where Paseo is already on screen, such as inside the Hub dashboard header.

## Specifications

### Marks

Both marks are single-line stroked paths on a `700 × 700` viewBox with `stroke-width="50"`, `stroke-linecap="round"`, and `stroke-linejoin="round"`. Both are optically centered to a `527`-unit ink footprint:

- **Paseo (`marks/paseo-*.svg`)**: refit of the hand-drawn butterfly (redraw B) with smooth curvature on the large wing and lower loop and a uniform `50` stroke width.
- **Paseo Hub (`marks/paseo-hub-*.svg`)**: five-petal looped flower (variant A) with a `12°` clockwise petal lean, sized up to match the butterfly's `527` footprint with the same `50` stroke.

Colors:

- `white` (`#FFFFFF`) for dark surfaces (`#101615`, `#101010`, `#000000`)
- `black` (`#000000`) for light surfaces
- `green` (`#20744A`) brand accent

### Lockups

All lockups (`lockups/*.svg`) share a `144`-unit height (`140`-unit flower ink height with a `2`-unit margin on all sides) so stacked lockups align cleanly:

- **Font**: Plus Jakarta Sans SemiBold (`600`), bundled in `fonts/PlusJakartaSans-SemiBold.ttf` under the SIL Open Font License 1.1 (`fonts/OFL.txt`).
- **Outlined text**: lockup SVGs outline the wordmark to `<path>` elements so they render identically everywhere without the font installed.
- **Proportions**: marks are `15%` larger against text and `20%` closer than the original website header baseline (`24 px` box, `12 px` gap, `18 px` text).
- **Optical balance**: in the `paseo` lockup, the butterfly is scaled to `94%` (`stroke-width` proportional) so `Paseo`, `Paseo Hub`, and `Hub` sit at equal visual weight when shown together.

## Files

```text
assets/brand/
  build.mjs                     Regenerates all marks and lockups
  build-app-icons.mjs           Regenerates the desktop and mobile app icons
  app-icons/
    paseo-lit.png
    paseo-dev-lit.png
  fonts/
    PlusJakartaSans-SemiBold.ttf
    OFL.txt
  marks/
    paseo-white.svg
    paseo-black.svg
    paseo-green.svg
    paseo-hub-white.svg
    paseo-hub-black.svg
    paseo-hub-green.svg
  lockups/
    paseo-white.svg
    paseo-black.svg
    paseo-hub-white.svg
    paseo-hub-black.svg
    hub-white.svg
    hub-black.svg
```

## Regenerate

```sh
node assets/brand/build.mjs
```

## Pilsner app icons

The generator reads the approved masters and writes the app logo paths, launcher icons, PWA assets, and tab icons, including the running and attention badges. From `apps/workspace`, use the workspace's installed Playwright and Chromium:

```sh
node assets/brand/build-app-icons.mjs
```

Set `PILSNER_BRAND_CHROMIUM` to the absolute path of an installed Chrome or Chromium executable to render offline without a Playwright browser download. The same browser build is required for byte-identical PNGs.

Android uses a brown foreground layer over a gold adaptive background, with a separate alpha silhouette for themed icons. The notification icon is also an alpha silhouette. PWA icons with `purpose: "maskable"` keep an opaque gold background and the glass inside the central safe area.

The iOS and inherited macOS builds use the Icon Composer documents in `packages/app/assets/images/Pilsner.icon` and `packages/desktop/assets/icon.icon`. Xcode 26 or later compiles them into live Liquid Glass layers and fallback assets. The Pilsner Electron package uses the generated ICNS on macOS, ICO on Windows, and PNG on Linux. The development Mac Dock icon uses the same glass silhouette on a blueprint tile.

To see what Apple renders from either Icon Composer document without packaging the app, export it with Icon Composer's command line tool on a Mac:

```sh
"/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool" \
  packages/app/assets/images/Pilsner.icon --export-image --output-file icon.png \
  --platform iOS --rendition Default --width 1024 --height 1024 --scale 1
```

`--rendition` also takes `Dark`, `TintedLight`, `TintedDark`, `ClearLight`, and `ClearDark`.
