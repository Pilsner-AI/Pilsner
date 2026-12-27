# OpenCode model switching and session import, candidate 227

Both pinned Chromium paths passed the Playwright `real-provider` project on the
Rust host: 2 passed, no retries or skips. The browser used the production static
export in `evidence/web-209/web` and the host binary built from this worktree.

| Path | Observation |
| --- | --- |
| `WEB-D0EB901C3037` | The reasoning model accepted `medium`. After switching to the plain model, the selector disappeared, the host cleared the saved variant, and the next request retained the first prompt in the same conversation. |
| `WEB-099A4D8630D6` | The native CLI created and exported a saved session in the disposable checkout. The browser import sheet attached it, displayed both messages, and removed the attached session from the picker without another inference request. |

The vendor executable came from the public npm `opencode-linux-x64@1.19.6`
package. The tarball matched the registry's SHA-512 integrity value (hex):
`494412d36deee3afb6fb03147a3d429bc5521691d477673a70ee26dabeecb9168282b7488d1d625ebede6e5df5c5bfe01f36984bae719e3d5fc51a87a73854d4`.
The fixture used the offline launcher, independent XDG directories and checkout,
and a deterministic loopback model. No developer provider home, credentials, or
external inference were used. This qualifies the native CLI integration, not
networked OpenCode providers.

The saved import is limited to completed text turns from the exact registered
checkout. The Rust storage suite passed all 13 existing Codex history tests;
both OpenCode provider stream tests and the app typecheck also passed.

Evidence: `opencode-current.log` and `opencode-current.json`,
`opencode-streams-confirm.log`, `opencode-typecheck-confirm.log`, and
`storage-regression.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-227`.
