#!/bin/sh
set -eu

if [ -n "${PILSNER_HUB_BOOTSTRAP_TOKEN_FILE:-}" ]; then
    PILSNER_HUB_BOOTSTRAP_TOKEN=$(cat "$PILSNER_HUB_BOOTSTRAP_TOKEN_FILE")
    export PILSNER_HUB_BOOTSTRAP_TOKEN
fi
: "${PILSNER_HUB_BOOTSTRAP_TOKEN:?provide the Hub bootstrap token}"

case "${PILSNER_HUB_STORAGE:-sqlite}" in
  sqlite)
    unset PILSNER_HUB_POSTGRES_URL
    export PILSNER_HUB_DATABASE="${PILSNER_HUB_DATABASE:-/var/lib/pilsner/hub.sqlite}"
    ;;
  postgres)
    unset PILSNER_HUB_DATABASE
    if [ -n "${PILSNER_HUB_POSTGRES_URL_FILE:-}" ]; then
        PILSNER_HUB_POSTGRES_URL=$(cat "$PILSNER_HUB_POSTGRES_URL_FILE")
        export PILSNER_HUB_POSTGRES_URL
    fi
    : "${PILSNER_HUB_POSTGRES_URL:?provide the PostgreSQL connection string}"
    ;;
  *) echo 'PILSNER_HUB_STORAGE must be sqlite or postgres' >&2; exit 64 ;;
esac

exec pilsner-hub "$@"
