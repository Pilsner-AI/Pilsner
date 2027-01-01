#!/bin/bash
# The Docker daemon may be on a different filesystem from the Actions runner.
set -euo pipefail
image=${1:?expected job image}
volume=${2:?expected empty source volume}
job=${3:?expected job name}
root=(Cargo.toml Cargo.lock LICENSE LICENSE-APACHE NOTICE rust-toolchain.toml crates)
inputs=(scripts/ci/rust.sh)
case "$job" in
    dependencies)
        inputs=("${root[@]}" enterprise enterprise-host commercial/billing commercial/issuer scripts/cargo_snapshot.py)
        ;;
    core) inputs+=("${root[@]}" tests tools/mobile-push-adapter apps/workspace/scripts/test-support/options-provider.py) ;;
    managed-host) inputs+=("${root[@]}" enterprise enterprise-host) ;;
    enterprise) inputs+=(enterprise) ;;
    issuer) inputs+=(enterprise commercial/issuer) ;;
    billing) inputs+=(enterprise commercial/billing commercial/issuer commercial/site scripts/fulfillment_worker.py) ;;
    web)
        inputs=(scripts/ci/web.sh apps/workspace CHANGELOG.md CHANGELOG.zh-CN.md)
        if [[ "${CHECK_WEB:-false}" == true ]]; then inputs+=("${root[@]}" apps/desktop tests); fi
        if [[ "${CHECK_ENTERPRISE_WEB:-false}" == true || "${CHECK_BILLING_WEB:-false}" == true ]]; then inputs+=(enterprise); fi
        if [[ "${CHECK_BILLING_WEB:-false}" == true ]]; then
            inputs+=(commercial/billing commercial/site scripts/public_downloads.py
                    scripts/public_downloads_test.py scripts/release_rehearsal.py)
        fi
        ;;
    *) echo "Unknown CI workspace: $job" >&2; exit 64 ;;
esac
revision=$(git rev-parse --verify 'HEAD^{commit}')
if [[ "${PILSNER_DIRECT_CHECKOUT:-}" == 1 ]]; then
    export GIT_NO_LAZY_FETCH=1
    tar -cf - "${inputs[@]}" |
        docker run --rm -i --network none --mount "type=volume,source=$volume,target=/source,volume-nocopy" \
            "$image" tar -xf - -C /source
    exit 0
fi
if [[ -n "${GITHUB_SHA:-}" && "$revision" != "$GITHUB_SHA" ]]; then
    echo 'Checkout does not match the requested CI revision' >&2
    exit 1
fi
# git archive can prefetch excluded blobs in a partial clone. The runner has
# already discarded its fetch credential. Stage only tracked, clean job files.
export GIT_NO_LAZY_FETCH=1
git diff --quiet "$revision" -- "${inputs[@]}" || {
    echo 'CI inputs differ from the requested revision' >&2
    exit 1
}
git ls-files -z --error-unmatch -- "${inputs[@]}" |
    tar -cf - --null --verbatim-files-from --no-recursion -T - |
    docker run --rm -i --network none --mount "type=volume,source=$volume,target=/source,volume-nocopy" \
        "$image" tar -xf - -C /source
