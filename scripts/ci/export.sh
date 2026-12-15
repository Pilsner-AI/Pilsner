#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py
if [[ -n "${PILSNER_CONTAINER_TMP:-}" ]]; then export TMPDIR="$PILSNER_CONTAINER_TMP"; fi
work=$(mktemp -d)
cache=
trap 'if [[ -n "$cache" ]]; then docker volume rm "$cache" >/dev/null; fi; python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work"' EXIT
python3 scripts/community.py "$work/community" --ref HEAD
(
    cd "$work/community"
    sha256sum --quiet -c SOURCE.sha256
    test ! -e enterprise && test ! -e enterprise-host && test ! -e commercial && test ! -e .git
)
cache=$(docker volume create)
image=rust:1.97.1-bookworm
mounts=(-v "$work/community:/source:ro" -v "$cache:/usr/local/cargo/registry" -w /work)
docker run --rm --network host "${mounts[@]}" "$image" bash -euc '
    cp -R /source/{Cargo.toml,Cargo.lock,LICENSE,crates} .
    cargo +1.97.1 fetch --locked
'
docker run --rm --network none "${mounts[@]}" -e CARGO_BUILD_JOBS=4 -e CARGO_PROFILE_DEV_DEBUG=0 "$image" bash -euc '
    cp -R /source/{Cargo.toml,Cargo.lock,LICENSE,LICENSE-APACHE,NOTICE,rust-toolchain.toml,crates} .
    cargo +1.97.1 build --locked --offline --workspace
    target/debug/pilsner --version
'
