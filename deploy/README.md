# Self-host Pilsner

These artifacts build and run the Rust host, Hub, relay, and Enterprise management service on Linux. Use dedicated deployment accounts and a separate directory for each service. The examples bind published Compose ports to the host's loopback interface. Use a trusted TLS reverse proxy or VPN for remote access. The Hub and relay expose HTTP inside their containers; the host and relay use WebSockets and need an upgrade-capable proxy. Do not expose the Enterprise management service directly to an untrusted network.

The images use the repository's Rust 1.100.1 toolchain and checked-in lockfiles. Runtime containers run as numeric UID/GID 10001, with no capabilities and a read-only root filesystem in Compose and Helm. The Dockerfiles accept `RUST_IMAGE`, `DEBIAN_IMAGE`, and `CARGO_BUILD_JOBS`; pin base images by digest for repeatable deployment and rebuild them for security updates.

## Compose: self-hosted Pilsner

Run the following commands from the project root. The self-hosting Dockerfile copies only the root Rust workspace, license and notices, and the Hub entrypoint. It works in a source checkout that has no `enterprise/`, `enterprise-host/`, or `commercial/`. Use BuildKit with the Dockerfile-specific context allowlist; if using a legacy builder, assemble a filtered context containing only those public inputs.

```sh
docker compose -f deploy/community/compose.yaml build
docker compose -f deploy/community/compose.yaml up -d hub relay
```

Before starting Hub, create a private, writable data directory and provide a high-entropy bootstrap token file readable by UID 10001. The defaults are `deploy/community/private/hub` and `deploy/community/private/bootstrap-token`; set `PILSNER_HUB_STATE` and `PILSNER_HUB_TOKEN_FILE` to absolute paths to keep private files outside the checkout. Give state directories mode 0700 and secret files mode 0600. With rootless Docker or user namespace remapping, set ownership for the corresponding mapped UID, not the unmapped host UID. The Hub wrapper reads operator credentials at launch and exports them only inside its process. Rotate the tokens through the service's supported control and restart procedure. Keep bootstrap, worker, integration, and signing credentials separate.

The host is an opt-in Compose profile. Provide a fresh state directory, a dedicated workspace mount, a unique private host password, and a `config.json` inside that state directory. Use [the host example](community/host-config.example.json) and adjust its trust scope to the repositories the service account may operate. Set `PILSNER_HOST_STATE`, `PILSNER_WORKSPACES`, and `PILSNER_HOST_PASSWORD_FILE` to absolute host paths.

```sh
docker compose -f deploy/community/compose.yaml --profile host up -d host
```

For the browser build, build the web assets separately using the root README and set `PILSNER_WEB_DIST` to the resulting directory. Add `-f deploy/community/compose.web.yaml` to mount the assets read-only. Core runtime images do not contain browser bundles, provider executables, credentials, or a Docker socket. To run a provider, extend the host image with a verified provider executable and give the service account a dedicated authentication location. The provider and the host can read and write the workspaces you mount. Keep unrelated repositories, system files, SSH keys, and the operator's home outside the container. Use `docker compose exec host pilsner ...` for owner CLI actions inside this isolated host.

## PostgreSQL for Hub

Hub supports SQLite by default and external PostgreSQL as an alternative. Enterprise management remains SQLite. Provision a dedicated PostgreSQL database and a non-superuser login role with ownership of its schema or permission to create the initial Hub tables. Keep the database on a private network; grant no access to other databases. For networked connections use `sslmode=require`, a matching DNS name, and a CA trusted inside the runtime. Extend the image's CA bundle if your database uses a private CA. Use PostgreSQL backup tooling; choosing another backend does not migrate data.

Put the DSN in an operator-owned file, set `PILSNER_HUB_POSTGRES_DSN_FILE` to its absolute path, and supply the overlay:

```sh
docker compose -f deploy/community/compose.yaml \
  -f deploy/community/compose.postgres.yaml up -d hub
```

For example, a DSN file contains a single PostgreSQL URI of the form `postgresql://ROLE:URL_ENCODED_PASSWORD@DB_HOST/DATABASE?sslmode=require`. Do not pass the DSN on the command line or commit it to Git. No PostgreSQL server, users, CA, or firewall rule are provisioned by this deployment.

## Compose: Enterprise

Build management from an Enterprise checkout with `enterprise/` present. Provision a state directory and a private config directory containing `trust.json` (public verifier maps) and `credentials.json` (organization-scoped bearer token digests). See the [Enterprise management guide](../enterprise/README.md) for their formats. Set `PILSNER_MANAGEMENT_STATE` and `PILSNER_MANAGEMENT_CONFIG` to absolute paths readable by UID 10001.

```sh
docker compose -f deploy/enterprise/compose.yaml up -d --build
```

The container runs management on its enforced loopback port 8890. A bounded TCP forwarder exposes only that application on container port 8891, published by Compose on host loopback port 8890. Both processes run without privileges. Add the SSO overlay if the config directory contains `sso.json`; use TLS on the endpoint registered with the identity provider. A private temporary copy meets the permission check for the SSO config. For signed hooks set `PILSNER_MANAGEMENT_HOOK_TRUST_FILE` to the mounted trust map in an operator Compose override. Keep all signing keys outside these deployments.

To build the separate managed host when the integration checkout includes `enterprise-host/` and its Cargo lockfile:

```sh
docker build --target managed-host -f deploy/enterprise/Dockerfile.managed-host \
  -t pilsner-managed-host:local .
```

This image places `pilsner-managed-host`, `pilsner-terminal-worker`, and the owner CLI `pilsner` together in `/usr/local/bin`. The optional `deploy/enterprise/compose.managed-host.yaml` overlay starts this image from the `managed-host` profile. Prepare a separate managed state directory, workspace directory, and config directory with the usual host password file and a `deployment.json` based on [the managed deployment example](enterprise/deployment.example.json). Replace its identifiers and public keys with the deployment's actual values. With the overlay, set its absolute `database` path to `/var/lib/pilsner-management/management.sqlite`. Mounts share this database only on the same Docker host so both processes see the SQLite WAL. Keep it off NFS or other remote filesystems. The managed host needs the daemon policy interface and a current `enterprise-host/Cargo.lock` from the same integrated revision. Use the matching licensed runtime in the official host archive.

When combining Compose files, paths are relative to the first Compose file. Use absolute private paths for combined stacks. Each service defaults to one instance and uses the local networking, persistence, and recovery capabilities of the underlying binaries.

## Native Linux with systemd

The example units in `community/systemd/` and `enterprise/systemd/` use dedicated non-login service users and loopback listeners. Place installed release binaries under `/usr/local/bin/`, including the host's terminal worker and the Hub entrypoint under the name `pilsner-hub-start`. Prepare the host's dedicated `/srv/pilsner/workspaces` and adjust the path allowlist and writable paths for your deployment. Keep any provider-specific directories and executables outside personal home directories, because the host unit protects them by default. The units use `LoadCredential=` where supported so secret sources can remain root-readable. The optional PostgreSQL and SSO files are drop-ins for the corresponding services. Inspect effective units with `systemd-analyze verify` before enabling them. Release operators own reverse proxy and TLS configuration.

## Kubernetes with Helm

The chart in `helm/pilsner/` deploys Hub and Enterprise management; disable either with its `enabled` option. It uses single-replica deployments and retained PVCs for SQLite. Provision storage that honors `fsGroup`, or pre-create a private writable PVC with the correct ownership and set the component's `persistence.existingClaim`. Kubernetes restrictions and volume permissions must permit UID 10001. For a private registry, set an existing `imagePullSecrets` entry and the actual built image repository and tag. The chart does not create or publish images.

Create the Secrets in the deployment namespace with your operator tooling. The default Hub Secret is `pilsner-hub` with key `bootstrap-token`; for PostgreSQL set `hub.storage.mode=postgres` and add the key `postgres-dsn`. This avoids the Hub SQLite PVC. The default Enterprise Secret is `pilsner-management` with keys `trust.json` and `credentials.json`; optionally supply the keys selected by `management.ssoKey` and `management.hookTrustKey`. Secrets are referenced rather than templated or embedded. Restart the relevant deployment after changing credentials. Use in-transit encryption to PostgreSQL, trusted TLS ingress, and an appropriate Secret management backend.

Both Services default to `ClusterIP`. The chart limits ingress to the release namespace by default. Configure `networkPolicy.ingressFrom` to allow only callers you intend, including the namespace of your ingress controller if applicable. This relies on network policy support from the cluster networking provider. Optional per-service Ingress requires a hostname and an existing TLS Secret; configure an ingress controller to redirect plaintext to TLS. No certificate controller, cluster Postgres, or third-party service is installed.

Validate the chart offline with `helm lint deploy/helm/pilsner --strict` and `helm template fixture deploy/helm/pilsner` (also render with `--set hub.storage.mode=postgres`). The deployment artifacts do not configure paid subscriptions, host providers, or cloud services. Back up each SQLite database with a SQLite-aware tool while retaining its required state and credentials. Hub's liveness endpoint checks the service HTTP process; monitor its scheduler and database separately.
