#!/usr/bin/env bash
# Exercise the C ABI and Android JNI glue on Linux without a mobile SDK.
set -euo pipefail
cd "$(dirname "$0")/../../.."
jni=apps/workspace/packages/app/modules/pilsner-projection/android/src/main/c/projection.c
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT
target_dir=$(cargo metadata --no-deps --format-version 1 | node -pe 'JSON.parse(require("node:fs").readFileSync(0)).target_directory')
cargo build --locked -p pilsner-client-mobile
archive="$target_dir/debug/libpilsner_client_mobile.a"
cc -std=c11 -Wall -Wextra -Werror -I crates/client-mobile/include \
  crates/client-mobile/tests/acceptance.c "$archive" -ldl -lm -lpthread -o "$output/acceptance"
"$output/acceptance"

if command -v javac >/dev/null; then
  jdk=$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")
  cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -Wl,--exclude-libs,ALL \
    -I crates/client-mobile/include -I "$jdk/include" -I "$jdk/include/linux" \
    "$jni" "$archive" -ldl -lm -lpthread -o "$output/libpilsner_mobile_jni.so"
  javac -d "$output" crates/client-mobile/tests/NativeProjection.java
  java -Djava.library.path="$output" -cp "$output" app.pilsner.projection.NativeProjection "$output"
else
  echo "SKIP: JNI acceptance requires a JDK"
fi
