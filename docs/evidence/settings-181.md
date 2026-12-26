# Browser settings qualification

Chromium loaded the packaged Expo app with isolated Rust hosts in the
loopback-only `wire180` slot. The host was
`build/pilsner/cargo/host180/debug/pilsner`; Settings-specific browser runs
used fresh temporary homes. No real provider account or speech key was used.

The fresh web export passed **6/6** cases on the settings persistence and
metadata files. Terminal scrollback now restores the stored value in the
input when an empty edit is blurred. Previously, the preference stayed
saved but the editing control showed a blank field. The metadata test now
waits for the daemon to commit Automatic mode before reloading the page.

| Settings surface | Direct Chromium observation |
| --- | --- |
| Chat and terminal preferences | Changed the chat detail mode and reasoning switch; both remained selected after reload. Edited the terminal scrollback value, reloaded, and verified that clearing the field then leaving it restores the saved value. |
| Terminal profile editor | Filled and saved a profile with a command and quoted argument, reopened it, renamed it, and verified that its saved command and arguments survived reload. The test never launched the command. |
| Agent Tools row | Enabled, reloaded, disabled and reloaded the host master switch. The row expanded to show Browser and the explanation for unavailable individual groups. This host does not advertise per-group settings to this client; the test did not qualify their editing. |
| Metadata generation | Selected a model, switched back to Automatic, changed the first of two stored model entries, and saved and cleared host instructions without changing the providers. All three cases passed against the fresh export. |
| Appearance section | Four cases verified defaults, selected workspace colors, applied interface and chat font sizes, and readable tab labels at the largest interface size. |
| Host appearance and host selection | Changed and reloaded the host name, icon and color across two isolated hosts. Opening Settings from a remote workspace selected its host. |
| Settings shell and host details | Returned to the same workspace after leaving Settings. Host route redirect, saved-host label editor, add-host paths, reconnect after rejected password and provider cold-visit cases passed. |
| Idle release | An injected save failure stayed visible. Retrying saved the setting live, without restart. The separate two-host case failed and is not credited here. |
| Voice page and speech sheet | The Speaking row opened the provider sheet. A failed save kept the input, and retry saved the loopback endpoint. The separate env-key override case stalled and is not credited. |
| Sending behavior | The browser verified actual Steer, Interrupt, and Queue behavior while an agent was running. The separate send-shortcut persistence scenario failed and is not credited. |
| Sidebar navigation settings | Moving Search and New workspace to the top bar and Schedules to the footer worked. Retired header keys were ignored without empty header chrome. Plugin-specific cases were skipped; the standalone browser-spec inventory row stays open. |

The wider retry reported **23 passes and 7 failures**, with the initial
batch also showing fixture setup errors before the compiled client
dependency was staged. Other unresolved cases are actual restart
recovery, the remote updater fixture, notifications depending on plugin
examples, the appearance preview itself, and desktop-only open locations.
Keyboard and explorer rows were outside this pass.

Reproduce through the absolute Meshify launcher, with `PILSNER_OFFLINE=1`
and slot `wire180`. From the app directory, using the SSD dependency build:

```bash
base=/srv/meshify/.meshify-work/build/pilsner
deps=/srv/meshify/.meshify-work/projects/pilsner/apps/workspace
evidence="$base/evidence/settings-181"
export EXPO_NO_TELEMETRY=1 EXPO_OFFLINE=1
export PILSNER_E2E_BINARY="$base/cargo/host180/debug/pilsner"
export PLAYWRIGHT_BROWSERS_PATH="$base/playwright-browsers"
export E2E_WEB_DIST_DIR="$evidence/web"
export E2E_WORKERS=2
node "$deps/node_modules/expo/bin/cli" export --platform web --max-workers 3 --output-dir "$E2E_WEB_DIST_DIR"
node "$deps/node_modules/playwright/cli.js" test --project browser \
  --output "$evidence/final-output" e2e/browser/{settings-persistence,metadata-generation-settings}.spec.ts
```

Raw results and browser traces are under
`build/pilsner/evidence/settings-181`. The focused fresh result is
`final.log`. The supplemental runs are `host-focus.log`,
`settings-retry.log`, and `baseline.log`.
