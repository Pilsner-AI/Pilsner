# Pilsner mobile

iOS and Android share the Expo app in `apps/workspace/packages/app`. Configure
the workspace dependencies first. Use `npm --prefix apps/workspace run build:app-deps`
then run Expo prebuild for the chosen platform from the app directory. Android
and iOS projects are generated with `app.pilsner.mobile`; the development
variant adds `.debug`. App links use the `pilsner` scheme.

Use the host connection UI to add a reachable Pilsner daemon. The loopback
default is for the machine running the browser or app. This checkout has no
Expo account, release credentials, update service, or App Store submission ID.
Native generation and device qualification are separate checks.
