# Usage browser verification

The offline Chromium run passed all 40 selected cases across the Usage modal, Usage settings, host usage switches, and the sidebar. It used the isolated Rust host built from `fec9f77f` and the packaged `web-156-a5c2a64f` export. The fixture changes are in `85b1848c`.

Both secondary-host cases use a separate temporary host and authenticate through the normal browser password flow. They confirm that the selected host stays selected after reload, and that the phone Usage sheet remains open with the correct host's reports. Usage reports are scripted; no real provider credentials are used.

The push cases advertise the fixture's scripted push support and qualify the browser subscriptions and update handling. They show that pushing one report does not change the five-minute polling deadline for the others. The poll test separately verifies that the overdue request runs when the page becomes visible again. The legacy-logo case checks the released-host conversion against the client compatibility artwork. The card order case also verifies that the disabled card and dragged order survive reload.

The 13 directory-plugin cases from the original report were outside this run. No exclusions were changed in source. Raw logs and traces are on the Meshify SSD under `build/pilsner/evidence/usage-residual-157`; `final.log` records the clean 40-case run.
