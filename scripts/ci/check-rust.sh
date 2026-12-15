#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py

workspace=${1:?expected Rust workspace}
cache=
work=
source_volume=
image="pilsner-ci-rust:${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$$"
cleanup() {
    local result=$? volume
    for volume in "$source_volume" "$cache" "$work"; do
        if [[ -n "$volume" ]]; then docker volume rm "$volume" >/dev/null || result=1; fi
    done
    docker image rm "$image" >/dev/null 2>&1 || true
    exit "$result"
}
trap cleanup EXIT
if ! docker buildx version >/dev/null 2>&1; then export DOCKER_BUILDKIT=0; fi
docker build --network host --target rust-checks -f scripts/ci/Dockerfile -t "$image" scripts/ci
cache=$(docker volume create)
work=$(docker volume create)
source_volume=$(docker volume create)
bash scripts/ci/source-volume.sh "$image" "$source_volume" "$workspace"
options=(--rm --mount "type=volume,source=$source_volume,target=/source,readonly,volume-nocopy"
         -v "$work:/work" -v "$cache:/usr/local/cargo/registry" -w /work)
docker run "${options[@]}" --network host "$image" bash /source/scripts/ci/rust.sh "$workspace" prepare
docker run "${options[@]}" --network none "$image" bash /source/scripts/ci/rust.sh "$workspace" check
