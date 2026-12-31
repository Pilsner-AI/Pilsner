# Pilsner Enterprise setup

Use the full [Pilsner Desktop app](../apps/desktop/README.md#enterprise-setup)
to enroll a local managed host. The desktop distribution includes
`pilsner-enterprise` for setup and license verification and
`pilsner-managed-host` for enforcing policy. Both sit beside `pilsner` and
its workers in `resources/bin` (with `.exe` on Windows). The Linux CLI
distribution puts the helpers beside `pilsner`. The issuer and its signing
keys are separate. Local Pilsner use does not require enrollment.

## Enroll a machine

1. **Administrator:** Assign the machine ID through your issuer. In the
   management console's **License and machine setup** panel, install the
   updated signed license and the signed policy for that machine. Prepare the
   device with independent trust and a deployment binding as described
   below. In **Machine inventory**, choose **Invite machine**, then
   **Create setup link**. Send the one-use invitation privately and separately
   from the configuration JSON.
2. **Recipient:** Choose **File > Enterprise Setup...**. If prompted, select
   the configuration JSON from your administrator. Confirm the organization,
   machine and management address, then choose **Import Configuration**.
   Paste the separate invitation into the setup page and choose
   **Activate machine**. Pilsner generates and keeps the machine key locally.
3. **Recipient:** Close the setup window and choose **Restart Pilsner** when
   prompted. Pilsner checks that the signed license and policy grant workspace
   access before it starts the managed host. If policy is pending, ask your
   administrator to install it; the invitation alone grants no workspace access.

Administrators can cancel an unused link or send a replacement. If activation
was interrupted, retry with the same local machine key. Ask the administrator
to cancel and replace an unused invitation, or refresh an expired policy.

## Deployment requirements

Install `trust.json` and `deployment.json` separately from the recipient's
configuration and invitation. Use `/etc/pilsner/enterprise` on Linux,
`/Library/Application Support/Pilsner/enterprise` on macOS or
`%ProgramData%\Pilsner\enterprise` on Windows. An administrator can also
select a protected absolute directory with
`PILSNER_DESKTOP_ENTERPRISE_SETUP_DIR`. The desktop also checks
`resources/enterprise` when no system directory or override is present.
Use regular files under administrator control, without links or group/other
write access; use equivalent access controls on Windows. The trust file
contains the public `license_keys` and `policy_keys` maps and can include
`max_lease_seconds`. A recipient's configuration cannot introduce new trust
keys: its `trust` object must match the independently installed verifier keys.

For desktop enrollment through the file picker, send a version 1 JSON object
with exactly these fields: `version` (the number `1`), `organization`,
`machine`, `managementOrigin`, and `trust`. Use the management service's
HTTPS origin without a path, query, or fragment. The portable file contains
no private key, invitation, signing key, credential or local path.

The private desktop `deployment.json` must bind the same `organization`
and `machine` and supply an administrator-chosen `local_subject`. Add
`local_groups`, `repository`, or other supported policy fields as needed.
The desktop takes the database path and verification keys from setup and
independent trust; omit those fields from its deployment unless they match
exactly. If the administrator installs a local `setup.json` instead of using
the file picker, it supplies `version`, `organization`, `machine`,
`managementOrigin`, and absolute, separate `database` and `keyFile` paths.
Keep machine state, including the database, its sidecars and the key, in a
private directory (mode `0700` on Unix or owner-only access on Windows).

The desktop profile owns the choice of local host. A configured profile
starts the managed host in its private `enterprise-host` directory on a
dynamic loopback port, separate from the ordinary home. When using the
configuration picker, the profile stores its license and policy database
and machine key under its private `enterprise` directory. If provisioning or
managed authorization fails, the profile offers Enterprise Setup and does
not start an ordinary host in place of the managed host.

For a headless host, see the [CLI examples](cli.md#license-and-managed-startup)
and the [deployment example](#headless-example).
In that case include the absolute path to the existing management database
and the public verifier keys in the private deployment JSON, alongside the
organization, machine, subject and other policy bindings. The deployment
specifies the authenticated local user's subject; importing a license alone
does not select an owner or authorize actions.

## Headless example

This example is for the CLI. On a desktop, use the smaller administrator
binding described above. Replace the sample values with the machine's
assigned identifiers, a private database path and the organization's
independently verified public keys.

```json
{
  "organization": "YOUR_ORGANIZATION_ID",
  "machine": "YOUR_LICENSED_MACHINE_ID",
  "database": "/var/lib/pilsner-management/management.sqlite",
  "local_subject": "YOUR_LOCAL_OWNER_SUBJECT",
  "repository": "YOUR_POLICY_REPOSITORY_ID",
  "local_groups": [],
  "license_keys": { "YOUR_LICENSE_KEY_ID": "REPLACE_WITH_32_BYTE_ED25519_PUBLIC_KEY_HEX" },
  "policy_keys": { "YOUR_POLICY_KEY_ID": "REPLACE_WITH_32_BYTE_ED25519_PUBLIC_KEY_HEX" },
  "hook_keys": {},
  "required_hooks": {}
}
```

A relay device, an organization session and an independently authenticated
local owner are separate identities. Policy governs Pilsner-mediated actions.

A policy must authorize the managed action and every applicable narrower scope.
The daemon checks the bound principal when admitting a request and again before
claiming a queued provider turn, including its effective provider and model.
Invalid or expired policy while paid never grants Enterprise access. If payment
coverage expires, a managed session cannot gain local recovery authority in place.
The owner must reconnect using the local credential. Resuming managed operations
after renewal requires fresh authorization. Active provider cancellation is
asynchronous and cannot undo an external action.

Each enrolled execution identity consumes a machine slot. Viewer-only clients,
agent count and individual users do not consume slots. The default policy lease
is 24 hours, clipped to the license end. The installation receives verification
keys, never the commercial signing key.
