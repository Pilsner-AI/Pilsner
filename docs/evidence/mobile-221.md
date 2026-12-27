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
