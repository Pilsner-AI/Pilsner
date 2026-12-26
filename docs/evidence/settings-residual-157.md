# Host, voice, and device settings verification

The isolated Chromium run passed 24 selected cases in 2.4 minutes: both host appearance cases, the remote-workspace host selection case, 14 host page cases, all five device relay and Tailscale cases, and both original Voice settings cases. A separate eight-case run passed all seven lifecycle cases and the usage reorder test, including the explicitly narrowed sidebar that must render Weekly shorthand. The legacy-host shorthand assertion remains in the spec.

The Rust host now publishes speech settings only to an authorized local owner. The original browser workflow saves and redacts the key, keeps it when clearing the endpoint, preserves unsaved input after a filesystem failure, and retries successfully. A local synthetic OpenAI-compatible endpoint verified the actual WAV upload, text response, and WAV playback path. No live provider or real key was used.

The live socket policy test verifies that a password-authenticated visitor cannot write the settings, and that even the owner only reads a saved-key flag. The origin tests verify that the environment credential is limited to the canonical OpenAI HTTPS origin, and that an existing saved key is never sent across origins unless the user explicitly re-enters it. See `speech-policy.log` and `speech-origins.log`.

The legacy published-host updater was not qualified: its npm release fixture was unavailable offline. Automatic resume after restart remains unimplemented. Pilsner records interrupted work and holds the queue rather than replaying under authority from the stopped daemon. Neither case was removed or weakened.

Logs and traces are on the Meshify SSD under `build/pilsner/evidence/settings-residual-157`: `final.log`, `lifecycle.log`, `voice.log`, and `speech-runtime.log`.
