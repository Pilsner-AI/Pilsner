# Android new-workspace composer

The current development APK from [mobile-184](mobile-184.md) opened
the New workspace composer on the isolated Android 16 phone
emulator. With the system keyboard visible, the native containment
assertion passed: composer top y=1202, bottom y=1475, keyboard top
y=1517, viewport top y=296. The attachment button opened its native
menu and dismissed the keyboard. Choosing Add issue or PR opened
the forge search UI; no account or external service was configured.
After selecting the local fixture project, tapping Select model
opened the agent controls sheet.

After starting the matching Rust terminal worker alongside the fixture
daemon, the existing agent conversation loaded. In that live chat,
the composer again ended at y=1475 with the keyboard beginning at
y=1517. Typing a long wrapping draft increased the input height by
341 px, and the chat content boundary moved up exactly 341 px.

The [original keyboard harness](../../apps/workspace/packages/app/e2e/mobile/composer-keyboard/android.sh)
also covers other composer hosts, streaming, blocked JavaScript,
and scroll interactions. Those paths were not qualified by this run.
The late plugin pill, its footer clearance, and keyboard open/closed
combinations across every host remain open.

Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-187`,
including `chat-composer-contained.log`, `chat-grow.log`,
`new-composer-contained.log`, `new-composer-open.xml`,
`new-composer-attachment.xml`, `new-composer-forge.xml`, and
`new-composer-selected-model.xml`. No inventory rows are proposed
for the partial composer result.
