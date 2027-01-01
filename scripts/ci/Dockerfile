FROM rust:1.100.1-bookworm AS rust-base
FROM node:26.15.1-bookworm AS node
FROM rust-base AS rust-checks
RUN rustup component add --toolchain 1.100.1 rustfmt clippy
COPY --from=node /usr/local/bin/node /usr/local/bin/node

FROM rust-base AS web
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && rm -rf /var/lib/apt/lists/* \
    && apt-get -o Acquire::Retries=3 update \
    && apt-get install --yes --no-install-recommends chromium \
    && rm -rf /var/lib/apt/lists/* \
    && install -d /opt/google/chrome \
    && ln -s /usr/bin/chromium /opt/google/chrome/chrome \
    && rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
