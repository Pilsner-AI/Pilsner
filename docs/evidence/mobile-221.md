# Android draft composer follow-up

The disposable KVM `Pilsner221` AVD ran Android 16 x86_64 at
2076 x 2152 px and connected to a separate Rust mock host by password
over ADB reverse. The release-mode development package was the exact
[mobile-184](mobile-184.md) APK, SHA-256
`754c10f90bf659de21533e56b085f4e69f092450037660b4a2a4ef17de13ee6e`.

Using real taps and Gboard, the new-agent and new-workspace composers
passed the Android containment check. The new-agent editor ended at
y=1333 and the new-workspace editor at y=1226; IME started at y=1372
in both. In both draft hosts, tapping the attachment control with the
keyboard open opened the attachment menu, including Add issue or PR.

The fixture entered the file query in both editors but did not see a
suggestion; the selected model was unresolved in these draft captures.
It does not repeat or displace the successful existing-chat
autocomplete and pairing permission checks in [mobile-214](mobile-214.md).
Still-image QR decoding and invitation redemption are separately
documented in [mobile-190](mobile-190.md). No camera or owner capability
was enabled for this fixture.

Captures and build logs are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-221/`:
`release-apk.sha256`, `new-agent-ime.xml`, `new-agent-attach.xml`,
`new-workspace-ime.xml`, `new-workspace-attach.xml`, and
`new-workspace-contained.log`.

The offline x86_64 `assembleDebug` run used a disposable copy of the
mobile-184 native project. It reached Android debug-classpath resolution
but could not find cached artifacts for
`androidx.lifecycle:lifecycle-extensions:2.2.0`,
`androidx.browser:browser:1.9.0`, or
`io.github.lukmccall:radix-ui-colors:1.0.1`. See
`debug-gradle-fast.log`. In the emulator namespace, Metro returned
`packager-status:running` but `/json/list` returned `[]`.
Android also reported that the installed release APK was not debuggable
(`release-run-as.log`). No actual Hermes stall was run.

## Debug build and Hermes stall

After an authorized fetch of missing Android build dependencies, an
x86_64 `assembleDebug` completed offline in 6m 44s. The build used the
isolated mobile-184 native project and served its JavaScript from local
Metro. This was not an APK or JavaScript bundle of the mobile-221
commit. The installed APK SHA-256 was
`c3950c89febbb29b90d00e5dcb245ff3d51d73ffb1207d3e0b6de4aa8091c357`.
Metro's `/json/list` exposed `app.pilsner.mobile.debug`. Its inspector
rejected a WebSocket connection with no Origin (HTTP 401); the test
helper now sends the loopback Metro origin and checks that Hermes
reports the requested elapsed time.

In the existing chat on the folded 1080 x 2424 Android 16 display,
Gboard was opened, dismissed with Back for the focused baseline, then
opened again. While Hermes evaluated a 3000 ms busy loop, a second Back
press hid Gboard. Android reported the IME hidden 479 ms after the
press; the in-stall capture finished 1678 ms before the helper reported
completion. On a 1080 x 430 crop spanning the full composer width,
0.000% of RGB channels changed during the stall and 0.051% changed
afterward, compared with 60.238% while Gboard was open. Comparisons used
the repository's per-channel tolerance and 2% threshold via Pillow
because the evidence worktree lacked `sharp`.

See `debug-gradle-tooling-offline.log`, `inspector-apk.sha256`,
`hermes-targets.json`, `hermes-native-dismissal.log`,
`hermes-pixel-comparison.log`, and `hermes-{baseline,ime-open,during,after}.png`
in the evidence directory. This verifies existing-chat dismissal during
an actual stall; the two draft surfaces were tested only as described
above.
