#!/bin/bash
set -euo pipefail
python3 -B scripts/ci/check_storage.py
if [[ -n "${PILSNER_CONTAINER_TMP:-}" ]]; then export TMPDIR="$PILSNER_CONTAINER_TMP"; fi
work=$(mktemp -d)
tag="pilsner-ci-community-${work##*/}"
image="pilsner-ci-community:${work##*/}"
source_volume=
cache_volume=
container=
cleanup() {
    local status=$? failed=0
    if [[ -n "$container" ]]; then docker container rm -f "$container" >/dev/null 2>&1 || true; fi
    if [[ -n "$cache_volume" ]]; then docker volume rm -f "$cache_volume" >/dev/null || failed=1; fi
    if [[ -n "$source_volume" ]]; then docker volume rm -f "$source_volume" >/dev/null || failed=1; fi
    docker image rm "$image" >/dev/null 2>&1 || true
    python3 -B -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work" || failed=1
    if (( status == 0 && failed )); then exit 1; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
python3 -B scripts/community.py "$work/community" --ref HEAD
(
    cd "$work/community"
    sha256sum --quiet -c SOURCE.sha256
    test ! -e enterprise && test ! -e enterprise-host && test ! -e commercial && test ! -e .git
)
builder_flags=()
if ! docker buildx version >/dev/null 2>&1; then
    export DOCKER_BUILDKIT=0
    # The legacy builder can reuse an intermediate Node copy that another
    # job removes during the build. Only two cheap offline layers follow FROM.
    builder_flags+=(--no-cache)
fi
docker build "${builder_flags[@]}" --force-rm --network none -f scripts/ci/Dockerfile.community -t "$image" scripts/ci
source_volume="$tag-source"
docker volume create "$source_volume" >/dev/null
source_mount="type=volume,source=$source_volume,target=/source,volume-nocopy"
# The Docker daemon may not share the runner's filesystem.
container="$tag-import"
tar -C "$work/community" -cf - . |
    docker run --rm -i --name "$container" --network none --mount "$source_mount" \
        "$image" tar -xf - -C /source
cache_volume="$tag-cache"
docker volume create "$cache_volume" >/dev/null
mounts=(--mount "$source_mount,readonly"
        --mount "type=volume,source=$cache_volume,target=/usr/local/cargo/registry" -w /work)
container="$tag-fetch"
docker run --rm --name "$container" --network host "${mounts[@]}" "$image" bash -euc '
    cp -R /source/{Cargo.toml,Cargo.lock,LICENSE,crates} .
    cargo +1.100.1 fetch --locked
'
container="$tag-check"
docker run --rm --name "$container" --network none "${mounts[@]}" \
    -e PILSNER_OFFLINE=1 \
    -e CARGO_BUILD_JOBS=4 -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
    -e CARGO_TARGET_DIR=/work/target -e RUSTUP_TOOLCHAIN=1.100.1 \
    "$image" python3 -B /source/tests/community_check.py
