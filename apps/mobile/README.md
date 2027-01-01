# Pilsner mobile

The iOS and Android apps are in testing. Both connect to a Pilsner host
running on another machine.

Open **Add host** and choose **Direct connection**, or use a pairing link
or QR code provided by your host. Use an address the phone can reach.
On a phone, `localhost` points to the phone itself.
For optional background alerts, see [Mobile push adapter](../../docs/mobile-push-adapter.md#enable-the-local-adapter).

## Build locally

iOS and Android share the Expo app in `apps/workspace/packages/app`. Configure
the workspace dependencies first. Use `npm --prefix apps/workspace run build:app-deps`
then run Expo prebuild for the chosen platform from the app directory. Android
and iOS projects are generated with `app.pilsner.mobile`; the development
variant adds `.debug`. App links use the `pilsner` scheme.

The Expo app discovers the Pilsner projection module on Android and iOS. A
build with its Rust library installed uses the shared client engine for
timeline, sidebar, and workspace search. Builds without the library, including
Expo Go, use the existing projection fallback.

Build and stage the library before prebuild or native compilation:

- Android: install the Rust targets
  `aarch64-linux-android`, `armv7-linux-androideabi`, `i686-linux-android`, and
  `x86_64-linux-android`. With `ANDROID_NDK_HOME` pointing at an NDK, run
  `apps/mobile/scripts/build-engine.sh android`. Gradle packages the staged
  JNI libraries for the app's enabled architectures.
- iOS: on a Mac with Xcode and CocoaPods, install the Rust targets
  `aarch64-apple-ios`, `aarch64-apple-ios-sim`, and `x86_64-apple-ios`, then
  run `apps/mobile/scripts/build-engine.sh ios` before Expo prebuild or
  `pod install`. CocoaPods uses the staged XCFramework for device and simulator.
  Re-run `pod install` after adding or removing the framework.

`apps/mobile/scripts/test-engine-host.sh` checks the C ABI on Linux and also
tests the Android JNI glue when a JDK is available. These tests do not qualify a
device build, simulator build, or release package.

For standalone Android qualification, use a disposable Pilsner-named AVD,
the development application ID and an isolated host. Set `ANDROID_SERIAL`
and `PILSNER_ANDROID_DRIVER=adb`. Use the SDK platform tools from the same
namespace as the emulator. The driver refuses a physical device or another
app. The terminal rendering tests require a dedicated empty, idle shell
in the foreground, and a fixture directory shared with its host. Launch
the rendering, overhang and reattach checks separately. The appearance
and timeline status checks use the bundled app without a Metro server.
