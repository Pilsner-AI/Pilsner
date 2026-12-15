#!/bin/bash
set -euo pipefail
if [[ $# -ne 1 ]]; then
    echo "usage: $0 NEW_FIXTURE_DIRECTORY" >&2
    exit 64
fi
if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
    echo "the locked benchmark fixtures require Linux x86-64" >&2
    exit 64
fi
source=$(cd "$(dirname "$0")" && pwd)
destination=$(realpath -m -- "$1")
mkdir -m 0700 -- "$destination"
for version in 0.21.3 0.20.1; do
    fixture="$destination/$version"
    mkdir -m 0700 "$fixture" "$fixture/home" "$fixture/tmp"
    # npm 10 rejects the same path for both layers, even /dev/null.
    touch "$fixture/user.npmrc" "$fixture/global.npmrc"
    cp "$source/fixtures/$version/"{package.json,package-lock.json} "$fixture/"
    (
        cd "$fixture"
        env -i PATH=/usr/bin:/bin HOME="$fixture/home" TMPDIR="$fixture/tmp" \
            LC_ALL=C npm ci --ignore-scripts --no-audit --no-fund \
            --userconfig="$fixture/user.npmrc" --globalconfig="$fixture/global.npmrc" \
            --registry=https://registry.npmjs.org --cache="$fixture/npm-cache"
    )
    cmp "$fixture/package-lock.json" "$source/fixtures/$version/package-lock.json"
    test -f "$fixture/node_modules/node-pty/prebuilds/linux-x64/pty.node"
    touch "$fixture/.benchmark-fixture"
done
