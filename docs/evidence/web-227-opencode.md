# OpenCode model switching, session import, and rewind, candidate 227

All three pinned Chromium paths passed the Playwright `real-provider` project on the
Rust host: 3 passed, no retries or skips. The browser used the production static
export in `evidence/web-209/web` and the host binary built from this worktree.

| Path | Observation |
| --- | --- |
| `WEB-D0EB901C3037` | The reasoning model accepted `medium`. After switching to the plain model, the selector disappeared, the host cleared the saved variant, and the next request retained the first prompt in the same conversation. |
| `WEB-099A4D8630D6` | The native CLI created and exported a saved session in the disposable checkout. The browser import sheet attached it, displayed both messages, and removed the attached session from the picker without another inference request. |
| `WEB-1498814E078D` | Rewind after the first turn created an empty native fork. A real Write tool call then created a file. Rewind refused to overwrite a newer manual edit; after that edit was removed, rewind retired the selected turn and removed the file. The next model request included the retained prompt and excluded the rewound prompt. |

The vendor executable came from the public npm `opencode-linux-x64@1.19.6`
package. The tarball matched the registry's SHA-512 integrity value (hex):
`494412d36deee3afb6fb03147a3d429bc5521691d477673a70ee26dabeecb9168282b7488d1d625ebede6e5df5c5bfe01f36984bae719e3d5fc51a87a73854d4`.
The fixture used the offline launcher, independent XDG directories and checkout,
and a deterministic loopback model. No developer provider home, credentials, or
external inference were used. This qualifies the native CLI integration, not
networked OpenCode providers.

The integrated app and Rust CLI also passed `native-rewind-233.log`.
The native write and rewind case refused a newer manual edit, then
restored the original snapshot. A second real CLI case created another
registered checkout underneath the first. The host refused both the
implicit conversation mode and explicit file restoration across that
boundary. The file and session ID remained unchanged, with no uncertain
operation. The signed-in local owner must have current write and deletion
permissions. Native restoration shares the editor and branch edit lock.

The saved import is limited to completed text turns from the exact registered
checkout. The Rust storage suite passed all 13 existing Codex history tests;
both OpenCode provider stream tests and the app typecheck also passed.
Both existing storage tests for rewind interruption and cursor retirement passed.
The native rewind requires a registered local Git root, matching saved history,
and a verifiable snapshot cache for that checkout. It refuses ambiguous caches,
changed working files, and concurrent active agents in that checkout. The
vendor's unrevert endpoint restored the file in an isolated native experiment;
the browser run did not inject an interruption during the host's native revert.

Evidence: `opencode-all-final.log` and `opencode-all-final.json`,
`opencode-streams-confirm.log`, `opencode-typecheck-confirm.log`, and
`storage-regression.log`, `rewind-storage.log`, and `native-rewind-snapshots.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-227`.
