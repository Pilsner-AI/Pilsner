#!/bin/bash
set -euo pipefail

if (( $# > 0 )); then
    exec pilsner-enterprise "$@"
fi
umask 077
db=${PILSNER_MANAGEMENT_DB:-/var/lib/pilsner/management.sqlite}
trust=${PILSNER_MANAGEMENT_TRUST_FILE:-/run/pilsner/trust.json}
credentials=${PILSNER_MANAGEMENT_CREDENTIALS_FILE:-/run/pilsner/credentials.json}
args=(--db "$db" --trust-file "$trust" serve --listen 127.0.0.1:8890 --credentials-file "$credentials")

sso_tmp=
# shellcheck disable=SC2329
cleanup() {
    if [[ -n "$sso_tmp" ]]; then unlink -- "$sso_tmp"; fi
}
trap cleanup EXIT
if [[ -n "${PILSNER_MANAGEMENT_SSO_FILE:-}" ]]; then
    sso_tmp=$(mktemp "${TMPDIR:-/tmp}/pilsner-sso.XXXXXXXX")
    cat "$PILSNER_MANAGEMENT_SSO_FILE" > "$sso_tmp"
    args+=(--sso-file "$sso_tmp")
fi
if [[ -n "${PILSNER_MANAGEMENT_HOOK_TRUST_FILE:-}" ]]; then
    args+=(--hook-trust-file "$PILSNER_MANAGEMENT_HOOK_TRUST_FILE")
fi

pilsner-enterprise "${args[@]}" &
server=$!
socat TCP4-LISTEN:8891,bind=0.0.0.0,fork,reuseaddr,max-children=64 TCP4:127.0.0.1:8890 &
proxy=$!
stop() {
    kill -INT "$server" 2>/dev/null || true
    kill -TERM "$proxy" 2>/dev/null || true
    wait "$proxy" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
}
trap 'stop; exit 0' TERM INT
status=0
wait -n "$server" "$proxy" || status=$?
stop
# An unexpected stop in either process should restart the deployment.
exit "$(( status == 0 ? 1 : status ))"
