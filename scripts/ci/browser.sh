#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py
cache=
work=
source_volume=
image="pilsner-ci-web:${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$$"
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
docker build --network host --target web -f scripts/ci/Dockerfile -t "$image" scripts/ci
cache=$(docker volume create)
work=$(docker volume create)
source_volume=$(docker volume create)
bash scripts/ci/source-volume.sh "$image" "$source_volume" web
options=(--rm --mount "type=volume,source=$source_volume,target=/source,readonly,volume-nocopy"
         -v "$work:/work" -v "$cache:/usr/local/cargo/registry"
         -w /work --shm-size 256m -e CHECK_WEB -e CHECK_BILLING_WEB -e CHECK_ENTERPRISE_WEB)
docker run "${options[@]}" --network host "$image" bash /source/scripts/ci/web.sh prepare
docker run "${options[@]}" --network none "$image" bash /source/scripts/ci/web.sh check
