#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py

workspace=${1:?expected Rust workspace}
cache=
work=
image="pilsner-ci-rust:${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$$"
cleanup() {
    if [[ -n "$cache" ]]; then docker volume rm "$cache" >/dev/null; fi
    if [[ -n "$work" ]]; then docker volume rm "$work" >/dev/null; fi
    docker image rm "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT
if ! docker buildx version >/dev/null 2>&1; then export DOCKER_BUILDKIT=0; fi
docker build --network host --target rust-checks -f scripts/ci/Dockerfile -t "$image" scripts/ci
cache=$(docker volume create)
work=$(docker volume create)
options=(--rm -v "$PWD:/source:ro" -v "$work:/work" -v "$cache:/usr/local/cargo/registry" -w /work)
docker run "${options[@]}" --network host "$image" bash /source/scripts/ci/rust.sh "$workspace" prepare
docker run "${options[@]}" --network none "$image" bash /source/scripts/ci/rust.sh "$workspace" check
