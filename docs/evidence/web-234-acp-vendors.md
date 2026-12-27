# ACP vendor qualification, candidate 234

Chromium ran both provider scenarios against the locked Rust host: two passed,
without retries or skips.

| Path | Observation |
| --- | --- |
| `WEB-BEC46C0FD2C6` | Kimi Code 2.11.0 sent its real `AskUserQuestion` ACP callback. The browser displayed Alpha, Beta, and Gamma, submitted Beta, and the native tool returned that answer to the model, which responded `SELECTED_BETA`. The model was a deterministic local endpoint. |
| `WEB-CDF869E456C2` | The real Hoplite 3.5.2 CLI relayed ACP over its documented HTTP endpoint override. The synthetic endpoint returned its model only for the registered checkout, and the picker showed that model. A global refresh neither contacted the relay nor acquired the workspace's models. This verifies the real relay and workspace boundary; the cloud catalog and account link were not exercised. |

Both cases ran in the offline launcher with disposable homes and checkouts.
No provider account, real credential, or external inference was used.
The app typecheck and all six existing provider permission tests also passed.

- Kimi came from public npm `@moonshot-ai/kimi-code@2.11.0`, integrity
  `sha512-iN2AVIKnSGhXGNMXM4KxAK65THA7dOoYxeX6lzoXOGdZlNLqXztQkEI+fys54z/PMjS2RDEq2YOv3jlHBi2Nqg==`.
- The official `hoplite_3.5.2_linux_amd64.tar.gz` matched the vendor's
  `checksums.txt`: `36b88254101b36d2b842f508eb25fe5e716b26dd3dca2a954b25726398c3677b`.

Artifacts: `acp-final.log`, `acp-final.json`, `acp-final-artifacts`,
`acp-typecheck.log`, `acp-permissions-rust.log`, and `kimi-code-pack.json` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-234`.
