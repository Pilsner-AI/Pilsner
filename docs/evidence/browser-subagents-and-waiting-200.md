# Subagent navigation, metadata, and waiting on Rust

Chromium used a production web export, an isolated Rust host, a deterministic
Mock provider, and temporary Git repositories. There were no retries, live
accounts, or live provider sessions. The rerun had 13 passes, three skips,
and no failures. App type checking also passed.

| Ledger item | Browser spec | Scope of qualification |
| --- | --- | --- |
| WEB-21B3BEFEEA57 | `subagent-origin-pane.spec.ts` | Five local cases: left and right placement, reuse of an existing tab, the parent pill, and file links alongside the originating conversation. |
| WEB-2453CD78E6C5 | `subagent-track-open-frames.spec.ts` | The actual child-directory catalog loads before opening. Every painted row has the final model, thinking option, mode, project, and dimensions. |
| WEB-B44F8A478955 | `subagent-workspace-meta.spec.ts` | A child in a second workspace of the same project adds neither branch nor duplicate metadata. Clicking opens the child's actual workspace and tab. |
| WEB-2CEA30E036AE | `workspace-waiting-status.spec.ts` | Tab and sidebar status, unread and grouping transitions, stable row height, count preferences and child pill. Three children of a lead in the same workspace report completion and the real count falls from 3 to 2 to 1 to 0. |

The two metadata cases use real Rust project, workspace and Mock agent
records. The browser fixture adds one parent relation to replies about the
specific child; it leaves its workspace, provider catalog, and navigation
requests intact. The same-workspace sibling and waiting workers are actual
MCP-created children. No production grants, launch rules, or parent labels
were changed.

Three upstream A/B scenarios require remote child creation, which Rust MCP
does not offer. They skip explicitly on Rust and remain enabled on the
legacy host. The full fleet scenarios, including remote completion, route
selection, archival, and reconnecting, are outside this qualification. The
lead waiting test qualifies completion within its launch workspace on Rust;
the legacy run still uses separate workspaces.

Artifacts are in `/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`scoped-child-qualified.json` and `scoped-child-qualified.log` contain the
four-spec rerun. `scoped-child-baseline.json` records ten initial passes and
six fixture failures. `scoped-child-iteration.json` records four focused
passes including the related workspace-model case.
