#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py
if [[ -n "${PILSNER_CONTAINER_TMP:-}" ]]; then export TMPDIR="$PILSNER_CONTAINER_TMP"; fi
work=$(mktemp -d)
cache=
image="pilsner-ci-community:${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$$"
cleanup() {
    if [[ -n "$cache" ]]; then docker volume rm "$cache" >/dev/null; fi
    docker image rm "$image" >/dev/null 2>&1 || true
    python3 -B -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work"
}
trap cleanup EXIT
python3 -B scripts/community.py "$work/community" --ref HEAD
(
    cd "$work/community"
    sha256sum --quiet -c SOURCE.sha256
    test ! -e enterprise && test ! -e enterprise-host && test ! -e commercial && test ! -e .git
)
if ! docker buildx version >/dev/null 2>&1; then export DOCKER_BUILDKIT=0; fi
docker build --force-rm --network none -f scripts/ci/Dockerfile.community -t "$image" scripts/ci
cache=$(docker volume create)
mounts=(-v "$work/community:/source:ro" -v "$cache:/usr/local/cargo/registry" -w /work)
docker run --rm --network host "${mounts[@]}" "$image" bash -euc '
    cp -R /source/{Cargo.toml,Cargo.lock,LICENSE,crates} .
    cargo +1.97.1 fetch --locked
'
docker run --rm --network none "${mounts[@]}" \
    -e CARGO_BUILD_JOBS=4 -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
    -e CARGO_TARGET_DIR=/work/target -e RUSTUP_TOOLCHAIN=1.97.1 \
    "$image" python3 -B /source/tests/community_check.py
