# Physical device checks for direct push

Run once per provider, with one physical phone and a disposable, owner-controlled
Unix daemon profile. This is a live delivery check for an authorized operator.
Simulated pushes, provider acceptance alone, and store upload acceptance do
not pass it.

1. Confirm the installed build, package or bundle ID, and provider profile.
   For iOS, inspect the signing entitlements: the bundle ID must match the
   adapter topic and `aps-environment` must match its endpoint
   (`development` entitlement means `sandbox`; TestFlight uses
   `production`). The operator's APNs key must authorize that app and
   environment. For Android, use a Google Play capable device, a non-F-Droid
   build compiled with the Firebase Android configuration for the installed
   package, and the matching Firebase project's authorized FCM sender.
   A build without the Firebase configuration cannot qualify FCM.
   Before installing a Play build, require FCM packaging verification on
   the signed AAB. The `--no-push` option is only for releases that do
   not claim push support and cannot be used for this check:

   ```sh
   python3 -B scripts/android_release.py --inspect "$ANDROID_AAB" \
     --bundletool "$ANDROID_BUNDLETOOL" \
     --bundletool-sha256 "$ANDROID_BUNDLETOOL_SHA256" \
     --certificate-sha256 "$ANDROID_UPLOAD_CERT_SHA256" \
     --require-fcm "$FIREBASE_ANDROID_CONFIG" \
     --fcm-project "$EXPECTED_FIREBASE_PROJECT" \
     --fcm-sender "$EXPECTED_FIREBASE_SENDER"
   ```

   Supply the project and numeric sender independently from the intended
   Firebase project. Use the same FCM arguments with the local `--output`
   build to embed that configuration and verify the result after signing.
   For a signed production base or standalone APK, replace the AAB and
   bundletool arguments with `--inspect-apk "$ANDROID_APK"` and use the
   APK signer's fingerprint (the Play distribution certificate can
   differ from the upload certificate). APK inspection uses SDK Build
   Tools 36.0.0. Run these locally through the workstation launcher.
   Require `fcm_preflight: verified_packaging` and
   `fcm_packaging_verified: true`. The tool reports
   `push_delivery_tested: false`; the device steps below are still
   required. Keep the Firebase JSON outside Git.
2. Start the adapter for only that provider, following the [adapter
   setup](README.md), and select **Local adapter with receipts** in the
   disposable host's settings from an owner connection. Keep the phone as
   the only registered device. Record the aggregate registration, accepted
   and failed counts shown by **Host delivery: last 24 hours** after
   refreshing. A fresh host should have zero registrations and outcomes.
3. On the phone, use **Add host > Direct connection** with the fixture's
   approved TLS address. An already authenticated connection to this
   fixture needs no new password. Otherwise the operator can set a
   temporary password in the local owner's **Devices > Access** and enter
   it on the phone themselves. Do not share the password or the daemon's
   local credential. A read-only pairing invitation cannot register for
   push. Keep the primary host listener on loopback for the owner controls.
   In **Settings > Notifications**, allow system alerts, enable Pilsner
   notifications, and turn on **Terminal finished**. Refresh the host's delivery
   status and require exactly one registration. A permission prompt by
   itself does not establish registration.
4. In the disposable profile, start a terminal in a synthetic workspace
   from the owner client. Arrange a delayed `exit 0`, then fully quit or
   disconnect the owner GUI and any other desktop or browser client before
   the terminal finishes. A connected GUI can subscribe to terminal
   alerts even on its Settings screen, suppressing the push.
   Background the phone app and leave any monitored terminal view.
   Reopen the owner GUI to refresh counters after the handset observation.
   Require one accepted receipt and a phone alert containing only the
   generic Pilsner text. Tap the alert. Require the app to open **Needs
   you** on its current authorized connection. Repeat with a fresh event
   after ordinary process reclamation for a cold launch. On Android, do not
   use the OS Force stop action; it suppresses background delivery until
   the user opens the app again.
5. With the phone connected, disable its master notification setting.
   Refresh the host status and require zero registrations on a client
   that supports acknowledged mute revocation. Clear the old alert from
   the tray and repeat the same terminal finish. Require no new accepted
   receipt or displayed alert. Enable notifications again, refresh the
   host status and require one registration. Remove the host connection
   while the phone is connected to verify that removal independently
   revokes the registration. Refresh the host status and require zero
   registered devices. For both negative trials, repeat the terminal
   finish with the adapter still running and the owner GUI disconnected.
   Wait at least as long as the passing delivery before reopening the GUI.
   Require no new accepted receipt or displayed alert and an empty queue
   on the owner refresh. A final refresh alone cannot rule out work that
   appeared and cleared between observations.
   Do not treat an alert already handed off before revocation as a new
   send. Stop the disposable services and remove the test profile.

Record only platform and OS version, package or bundle ID, installed build
version, endpoint type, before-and-after aggregate counts, and pass/fail
for registration, provider acceptance, foreground recovery from a warm
tap, cold navigation and revocation. If the build lacks the required
configuration or the real phone cannot be exercised, record it as
unqualified. Do not collect tokens, token fingerprints, raw database or
provider records, credentials, screenshots with identifiers, or customer
data.
