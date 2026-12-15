#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py
repository=$PWD
cache=
work=
image="pilsner-ci-web:${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$$"
cleanup() {
    if [[ -n "$cache" ]]; then docker volume rm "$cache" >/dev/null; fi
    if [[ -n "$work" ]]; then docker volume rm "$work" >/dev/null; fi
    docker image rm "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT
if ! docker buildx version >/dev/null 2>&1; then export DOCKER_BUILDKIT=0; fi
docker build --network host --target web -f scripts/ci/Dockerfile -t "$image" scripts/ci
cache=$(docker volume create)
work=$(docker volume create)
options=(--rm -v "$repository:/source:ro" -v "$work:/work" -v "$cache:/usr/local/cargo/registry"
         -w /work --shm-size 256m -e CHECK_WEB -e CHECK_BILLING_WEB)
docker run "${options[@]}" --network host "$image" bash /source/scripts/ci/web.sh prepare
docker run "${options[@]}" --network none "$image" bash /source/scripts/ci/web.sh check
