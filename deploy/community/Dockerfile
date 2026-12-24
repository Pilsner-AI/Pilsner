ARG RUST_IMAGE=rust:1.100.1-bookworm
ARG DEBIAN_IMAGE=debian:bookworm-slim

FROM ${RUST_IMAGE} AS build
ARG CARGO_BUILD_JOBS=4
# Use the installed compiler without fetching developer components during packaging.
ENV RUSTUP_TOOLCHAIN=1.100.1 RUSTUP_AUTO_INSTALL=0
WORKDIR /src
RUN if [ -f /etc/apt/sources.list.d/debian.sources ]; then sed -i -e 's|https://deb.debian.org|http://deb.debian.org|g' -e 's|http://deb.debian.org|http://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources; fi \
    && rm -rf /var/lib/apt/lists/* \
    && apt-get -o Acquire::Retries=3 update \
    && apt-get install --yes --no-install-recommends ca-certificates \
    && if [ -f /etc/apt/sources.list.d/debian.sources ]; then sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources; fi \
    && apt-get -o Acquire::Retries=3 update && apt-get install --yes --no-install-recommends build-essential pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock rust-toolchain.toml LICENSE LICENSE-APACHE NOTICE ./
COPY crates/ crates/
RUN CARGO_NET_RETRY=5 cargo build --locked --release -p pilsner-cli -p pilsner-terminal-worker -p pilsner-hub -p pilsner-relay

FROM ${DEBIAN_IMAGE} AS common
RUN if [ -f /etc/apt/sources.list.d/debian.sources ]; then sed -i -e 's|https://deb.debian.org|http://deb.debian.org|g' -e 's|http://deb.debian.org|http://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources; fi \
    && rm -rf /var/lib/apt/lists/* \
    && apt-get -o Acquire::Retries=3 update \
    && apt-get install --yes --no-install-recommends ca-certificates \
    && if [ -f /etc/apt/sources.list.d/debian.sources ]; then sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources; fi \
    && apt-get -o Acquire::Retries=3 update && apt-get install --yes --no-install-recommends curl libssl3 tini \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 pilsner && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin pilsner \
    && install -d -m 0700 -o 10001 -g 10001 /var/lib/pilsner
COPY --from=build /src/LICENSE /src/LICENSE-APACHE /src/NOTICE /usr/share/doc/pilsner/
ENV HOME=/var/lib/pilsner
USER 10001:10001
ENTRYPOINT ["/usr/bin/tini", "-g", "--"]

FROM common AS host
USER root
RUN if [ -f /etc/apt/sources.list.d/debian.sources ]; then sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources; fi \
    && rm -rf /var/lib/apt/lists/* \
    && apt-get -o Acquire::Retries=3 update && apt-get install --yes --no-install-recommends git openssh-client \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/pilsner /src/target/release/pilsner-terminal-worker /usr/local/bin/
USER 10001:10001
ENV PILSNER_HOME=/var/lib/pilsner
EXPOSE 7878
CMD ["pilsner", "daemon", "run"]

FROM common AS hub
COPY --from=build /src/target/release/pilsner-hub /usr/local/bin/
COPY deploy/community/hub-entrypoint.sh /usr/local/bin/pilsner-hub-start
EXPOSE 7880
CMD ["/usr/local/bin/pilsner-hub-start"]

FROM common AS relay
COPY --from=build /src/target/release/pilsner-relay /usr/local/bin/
EXPOSE 4000
CMD ["pilsner-relay", "--listen", "0.0.0.0:4000"]
