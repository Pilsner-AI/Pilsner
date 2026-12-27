# Standalone deployment credentials

Reference: Paseo 0.21.3 public configuration, Password and Common env
vars. Pilsner maps the server use to `PILSNER_DAEMON_PASSWORD` and the
client use to `PILSNER_PASSWORD`. An explicit target is required for direct
password login, and no secret in a URL is required. Existing operator files
and owner-managed verifiers remain available after a fresh start without the
override. A legacy environment cannot implicitly enable remote access.

The Meshify offline runs used synthetic secrets in private loopback homes:

- `auth-integration-185.log`: foreground and background launch, negative
  login, continued local owner access, external management refusal,
  reload without revocation, explicit destination, invalid restart refusal,
  supervisor replacement, ordinary rotation, return to the saved verifier,
  graphical management and terminal lifecycle. All 137 daemon unit tests and
  strict CLI, daemon, Hub and connector Clippy passed.
- `isolation-184.log`: a real PTY and synthetic Codex process each checked
  the absence of all three server, client and legacy password variables.
- `launch-184.log`: listener, hostname and alias precedence, independent web
  directory and enablement, forwarded TLS, relay, authenticated lifecycle,
  explicit host, status and reload. See also [host logging](host-logging-157.md)
  and [deployment settings](web-bind-deployment-157.md) for the other
  environment settings. The older deployment note predates both the proxy and
  credential overrides.

No public listener, provider subscription or real user home was used.
