# Upstream provenance

The first parity target is fixed. Compare against the peeled commit, not the tag object.

| GitHub repository | Release | Commit |
| --- | --- | --- |
| getpaseo/paseo | v0.21.3 | 78ce8ef31e010c3aaa8045b946b644d2a57e6db1 |
| getpaseo/paseo | v0.20.1 (migration) | ccec0727196aa4790a681349656ac01bdd51100e |
| getpaseo/hub | v0.12.0 | 8f090525dd0337d8de7155708d8340fd9be2c529 |
| getpaseo/paseo-relay | 2026-11-25 | 74de39d0498525436fababc49868ddebac6f8d2e |

The application, Hub and relay are Apache-2.0 subject to their third-party notices.
The separate Conductor importer is AGPL and is not part of this fork.
The optional registry and downloadable plugin artifacts are outside the baseline;
all 20 bundled registrations represent first-party capabilities to preserve.
Later updates require a recorded revision, rationale, files affected and regression evidence.

The changelog parser uses the unmodified Apache-2.0 structure fixture from
`scripts/test-support/changelog-structure.json` at the frozen v0.21.3
revision. It lives alongside the app parser under `src/changelog/internal`.
Release notes and support destinations are Pilsner's own.

The independent Rust project bundle reader follows the pinned Paseo CLI
`packages/cli/src/commands/hub/deploy-bundle.ts` and Hub's
`src/config/prompt-partials.ts`, `prompt-partial-limits.ts`, `compiler.ts`
and `src/workflows/engine.ts` for reference discovery, ordering and joining.
See the project run contract in protocol.md for the stricter path and byte limits.

Project cloning uses the behavior in the pinned Paseo
`packages/cli/src/commands/clone.ts`, `packages/protocol/src/messages.ts`
and `packages/server/src/server/session.ts` as references. The Rust host
adds durable operation keys, an explicit GitHub host allowlist, no-follow
directory traversal and a no-replace publication step.

The Rust Claude transport uses the stream JSON contract from
`@anthropic-ai/claude-agent-sdk` 0.3.326, verified against the
v0.21.3 Paseo npm lockfile's SHA-512 digest. The pinned Claude provider's
`question-response.test.ts` and `agent.progress-updates.real.e2e.test.ts`
are behavioral references. The SDK archive is not part of the Rust build.
