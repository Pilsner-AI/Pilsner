#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/../../.." && pwd)
cd "$root"
module=apps/workspace/packages/app/modules/pilsner-projection
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT
target_dir=$(cargo metadata --no-deps --format-version 1 | node -pe 'JSON.parse(require("node:fs").readFileSync(0)).target_directory')

archive() {
  printf '%s/%s/release/libpilsner_client_mobile.a' "$target_dir" "$1"
}

case "${1:-}" in
  android)
    : "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Android NDK path}"
    case "$(uname -s)" in
      Linux) host_tag=linux-x86_64 ;;
      Darwin) host_tag=darwin-x86_64 ;;
      *) echo 'Android engine builds require a Linux or macOS NDK host' >&2; exit 2 ;;
    esac
    tools="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host_tag/bin"
    while read -r abi target compiler; do
      mkdir -p "$output/$abi"
      # The shared engine also builds a cdylib. Link it with this ABI's NDK,
      # never the host compiler that Cargo would otherwise select.
      linker_var=$(printf '%s' "$target" | tr '[:lower:]-' '[:upper:]_')
      cc_target=${target//-/_}
      env "CARGO_TARGET_${linker_var}_LINKER=$tools/$compiler" \
        "CC_${cc_target}=$tools/$compiler" "AR_${cc_target}=$tools/llvm-ar" \
        cargo build --locked --release -p pilsner-client-mobile --target "$target"
      "$tools/$compiler" -shared -O2 -fPIC -fvisibility=hidden \
        -Wl,--exclude-libs,ALL -Wl,-z,defs -Wl,-z,max-page-size=16384 \
        -I crates/client-mobile/include "$module/android/src/main/c/projection.c" \
        "$(archive "$target")" -ldl -lm -llog -o "$output/$abi/libpilsner_mobile_jni.so"
    done <<'ABIS'
arm64-v8a aarch64-linux-android aarch64-linux-android29-clang
armeabi-v7a armv7-linux-androideabi armv7a-linux-androideabi29-clang
x86 i686-linux-android i686-linux-android29-clang
x86_64 x86_64-linux-android x86_64-linux-android29-clang
ABIS
    destination="$module/android/src/main/jniLibs"
    mkdir -p "$destination"
    cp -R "$output/." "$destination/"
    ;;
  ios)
    : "${IPHONEOS_DEPLOYMENT_TARGET:=15.1}"
    export IPHONEOS_DEPLOYMENT_TARGET
    for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
      cargo build --locked --release -p pilsner-client-mobile --target "$target"
    done
    mkdir "$output/headers"
    cp crates/client-mobile/include/pilsner_mobile.h "$output/headers/"
    cat > "$output/headers/module.modulemap" <<'MODULE'
module PilsnerClientEngine {
  header "pilsner_mobile.h"
  export *
}
MODULE
    xcrun lipo -create "$(archive aarch64-apple-ios-sim)" "$(archive x86_64-apple-ios)" \
      -output "$output/libpilsner_client_mobile.a"
    xcodebuild -create-xcframework \
      -library "$(archive aarch64-apple-ios)" -headers "$output/headers" \
      -library "$output/libpilsner_client_mobile.a" -headers "$output/headers" \
      -output "$output/PilsnerClientEngine.xcframework"
    destination="$module/ios/PilsnerClientEngine.xcframework"
    if [ -d "$destination" ]; then
      mv "$destination" "$output/previous.xcframework"
    fi
    mv "$output/PilsnerClientEngine.xcframework" "$destination"
    ;;
  *) echo 'Usage: apps/mobile/scripts/build-engine.sh android|ios' >&2; exit 2 ;;
esac
