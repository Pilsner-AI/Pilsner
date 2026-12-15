FROM rust:1.97.1-bookworm AS rust-base
FROM rust-base AS rust-checks
RUN rustup component add --toolchain 1.97.1 rustfmt clippy

FROM node:22.23.3-bookworm AS node
FROM rust-base AS community-checks
COPY --from=node /usr/local/bin/node /usr/local/bin/node
RUN python3 --version && git --version && node --version

FROM rust-base AS web
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && apt-get update \
    && apt-get install --yes --no-install-recommends chromium \
    && rm -rf /var/lib/apt/lists/* \
    && install -d /opt/google/chrome \
    && ln -s /usr/bin/chromium /opt/google/chrome/chrome \
    && rustup target add --toolchain 1.97.1 wasm32-unknown-unknown
