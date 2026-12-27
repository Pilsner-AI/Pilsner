# Restart recovery (UI-DCE90894C391)

Commit 80a373a3 on fcbb7d57. The frozen Paseo 0.21.3 server bootstrap and
daemon restart tests confirm that recovery defaults off and issues a fresh
configurable prompt, defaulting to "Resume working." Pilsner narrows the
runtime behavior to owner-authorized sessions with a confirmed graceful Codex
interrupt in a trusted workspace on a Unix Community loopback host. Crashes
and unconfirmed provider cancellations stay paused.

The real synthetic Codex provider received exactly one configured prompt in
the same native thread across restart. No original request was resent. A
second restart did not duplicate the continuation. Queued work remained held,
and tool activity, an untrusted workspace, and an unconfirmed cancellation
each blocked recovery. Restoring the database with the previous preference
and token present cleared the opt-in and prompt. See host-verified.log.

Chromium passed default off, opt-in persistence, and prompt editing
(browser.log), plus hidden controls when the capability is absent at desktop
and compact widths (downgrade.log). The browser used the existing web-218
export; the narrower help text was not part of that export. No real provider
or account was used.

To roll back, turn off recovery in host settings before switching versions.
The preference is in the private restart-recovery.json file and is not
required by old binaries; config.json and the SQLite schema are unchanged.
An old daemon rotates the local runtime token and does not dispatch recovery.
If the old daemon is already installed, stop it before removing the private
preference file. Review held prompts and earlier results before resubmitting.

Artifacts: `/srv/meshify/.meshify-work/build/pilsner/evidence/recovery-219/`.
