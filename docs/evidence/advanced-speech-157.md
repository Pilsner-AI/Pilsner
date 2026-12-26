# Speech settings for the Rust host

The host resolves advanced speech preferences for each configured command adapter. Dictation and voice input use separate STT models even when they share an executable. Voice language follows `PILSNER_VOICE_LANGUAGE`, `PILSNER_DICTATION_LANGUAGE`, the saved voice language, then the saved dictation language. If none is set the adapter chooses a language. Blank overrides are ignored.

| Target | Environment | Ledger row |
| --- | --- | --- |
| Dictation STT language | `PILSNER_DICTATION_LANGUAGE` | CONFIG-1714BDBC6E47 |
| Voice STT language | `PILSNER_VOICE_LANGUAGE` | CONFIG-1C1D5ECDB132 |
| Dictation local STT model | `PILSNER_DICTATION_LOCAL_STT_MODEL` | CONFIG-375EF3A077C0 |
| Voice local STT model | `PILSNER_VOICE_LOCAL_STT_MODEL` | CONFIG-F90439DB2BA9 |
| Local speech model directory | `PILSNER_LOCAL_MODELS_DIR` | CONFIG-6011618CD645 |
| Voice local TTS model | `PILSNER_VOICE_LOCAL_TTS_MODEL` | CONFIG-B771A6DD996E |
| Voice local TTS speaker | `PILSNER_VOICE_LOCAL_TTS_SPEAKER_ID` | CONFIG-618CC752F10E |
| Voice local TTS speed | `PILSNER_VOICE_LOCAL_TTS_SPEED` | CONFIG-5F31F4457E1A |

Save per-site settings under `features.dictation.stt`, `features.voiceMode.stt`, or `features.voiceMode.tts`. The corresponding environment value wins over disk. Local synthesis also accepts a saved `voice` or `PILSNER_VOICE_LOCAL_TTS_VOICE`; speaker IDs are nonnegative integers and speed is between 0.25 and 4. The optional model directory on disk is `features.localModelsDir`; the default is `models/local-speech` under the selected Pilsner home. The daemon passes the directory to the adapter without creating it or downloading anything.

Local adapters receive `PILSNER_SPEECH_MODELS_DIR`, `PILSNER_SPEECH_MODEL`, `PILSNER_SPEECH_LANGUAGE`, `PILSNER_SPEECH_VOICE`, `PILSNER_SPEECH_SPEAKER_ID`, and `PILSNER_SPEECH_SPEED` as applicable. To use a value as an argument, put its whole token in the configured argument array: `{modelsDir}`, `{model}`, `{language}`, `{voice}`, `{speakerId}`, or `{speed}`. Each value remains one argument, even if it contains spaces. A template that references a missing value is unavailable. Existing literal arguments remain literal; the daemon does not add engine-specific flags.

For an explicitly configured OpenAI speech site, `PILSNER_STT_MODEL`, `PILSNER_TTS_MODEL`, and `PILSNER_TTS_VOICE` override saved values. Credentials use the saved key, then `OPENAI_STT_API_KEY` or `OPENAI_TTS_API_KEY` for that site, then `OPENAI_API_KEY`. Environment credentials can only go to the canonical OpenAI HTTPS origin. A saved endpoint takes precedence over `OPENAI_STT_BASE_URL`, `OPENAI_TTS_BASE_URL`, or `OPENAI_BASE_URL`. An environment endpoint cannot reroute a saved credential. Use an explicitly saved endpoint and key for compatible noncanonical services.

Only the authenticated owner sees speech settings. The view exposes saved editable values and names of active environment variables; it excludes all credential values, environment override contents, the model directory, and local command details. Live settings ignore `PASEO_*`.

The reference is Paseo `78ce8ef31e010c3aaa8045b946b644d2a57e6db1`, specifically its `speech/providers/local/config.ts` and `speech/providers/openai/config.ts`. This qualifies Pilsner's command adapters rather than the upstream bundled speech engines. `CONFIG-D20661875CBC` (voice LLM provider) remains open: the pinned upstream resolves it in `config.ts` but no consumer was found in the voice runtime, and Pilsner sends recognized utterances to the already bound, authorized agent.

The following passed on the isolated Meshify SSD with loopback-only networking:

- `cargo test --locked -p pilsner-daemon --lib advanced_speech` (two tests). Fixture transcribers and a synthesizer executed with the resolved arguments and environment, including a directory containing spaces. The fallback test verified that a site-specific key wins over the shared key and neither follows an alternate endpoint.
- `cargo test --locked -p pilsner-daemon --test voice_policy` (two tests). Authenticated owner and viewer sockets verified settings visibility and model path redaction; scoped voice input and interruption remained authorized correctly.

No live speech provider was called and no models were downloaded.
