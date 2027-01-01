# Pilsner Enterprise setup

Use the full [Pilsner Desktop app](../apps/desktop/README.md#enterprise-setup)
to enroll a local managed host. The desktop distribution includes
`pilsner-enterprise` for setup and license verification and
`pilsner-managed-host` for enforcing policy. Both sit beside `pilsner` and
its workers in `resources/bin` (with `.exe` on Windows). The Linux CLI
distribution puts the helpers beside `pilsner`. The issuer and its signing
keys are separate. Local Pilsner use does not require enrollment.

Use an official distribution for the licensed helpers and the management
console. The standalone source export builds the workspace and clients
without those helpers. A workspace login cannot open an administrator session.

## Find the console on Linux

Both **0.2.0-beta.6 Linux downloads** include the management and
enrollment helpers. The management console opens at
<http://127.0.0.1:8890/console> by default. The workspace on port 7878
is a separate service. You can use the helpers without starting it.

In web and desktop builds with **Settings > General > Enterprise setup**,
choose **Manage an organization** or **Enroll this computer**. The guide
can open the default local console or copy a Linux command template. It
does not start a service or grant access. The beta 6 download predates
this Settings entry. Follow the steps below for that release.

### Manage an organization

If an operator already runs management, use the HTTPS console address and
administrator credential they supplied. To start a local console yourself,
first obtain the organization's ID and independently verified public keys
from the issuer. The service operator must provision an administrator
credential for that exact ID. A workspace password or signed license does
not create one.

The operator's private `credentials.json` is a JSON array. Each administrator
entry has `organization_id`, `role` set to `"administrator"`, and
`token_sha256`. Generate a separate random token (at least 32 random bytes,
encoded as unpadded Base64URL). Store the hex SHA-256 digest of the encoded
token, without a newline, in `token_sha256`; give the token itself only to
that administrator through a private channel. To serve another organization,
add its own entry and restart the management service. Entering a new ID in
the console cannot authorize it.

From the extracted `pilsner-0.2.0-beta.6` directory, replace the example
paths. Use a private state directory (mode `0700`) and keep the process running:

```sh
./pilsner-enterprise --db /path/to/private/management.sqlite \
  --trust-file /path/to/trusted/trust.json serve \
  --credentials-file /path/to/private/credentials.json
```

1. On that computer, open <http://127.0.0.1:8890/console>. Enter
   **Organization** and **Management token**, leave **Machine** blank,
   and choose **Connect**. Keep the token out of addresses and commands.
2. Under **License and machine setup**, choose **License revision**, select
   the signed license and choose **Install document**. If the machine is
   missing, have the issuer assign its ID and install the updated license.
3. Choose **Policy lease**, enter **Policy machine ID** and install its
   matching signed policy. Under **Machine inventory**, choose
   **Invite machine**, then **Create setup link**. Share the one-use link
   privately. For another computer, use the operator's HTTPS console when
   creating the invitation: a loopback address points back to the recipient's
   own computer. Keep the management listener on loopback.

### Enroll from the Linux archive

Get the assigned IDs, HTTPS management origin and public verifier file from
your administrator separately from the invitation. Prepare a private state
directory (mode `0700`). Use the policy database configured for this machine
in its [deployment](#headless-example). Replace every example value:

```sh
./pilsner-enterprise --db /path/to/private/host-policy.sqlite \
  --trust-file /path/to/trusted/trust.json setup ORG MACHINE \
  --management-origin https://management.example \
  --key-file /path/to/private/machine.key
```

Open the local address printed in the terminal on that machine. The page
closes after 15 minutes or Ctrl-C. Paste the invitation into the page and
choose **Activate machine**. Keep the machine key private and reuse it if
you need to retry. If policy is pending, contact the administrator. Once the
signed license and policy are installed, follow the
[managed startup instructions](cli.md#license-and-managed-startup). Arrange
for the operator to run `refresh-policy` under a supervisor using the same
machine key, trust file and policy database. Enrollment does not switch an ordinary
workspace to managed mode.

## Verify directory provisioning

In management consoles with **Directory > Connect and verify a directory**,
connect as an administrator through the organization's HTTPS address. The
beta 6 Linux downloads predate this discovery panel.

1. Copy the **Organization SCIM URL** into your directory provider's
   provisioning settings. If the URL is blank, reopen the console through
   its public HTTPS address. A loopback address points to the wrong machine.
2. Choose **Check SCIM discovery**. This checks the server's description
   of users and groups using your administrator session. It cannot verify
   your directory provider's credentials or delivery.
3. Give the directory provider a separate **provisioner** token for this
   organization. Use the provider's connection test, then provision one
   test user and one group containing that user. In the console, choose
   **Load users** and **Load groups** and compare the names and IDs with
   the provider's records. Verify group membership in the provider's
   provisioning log. Set up single sign-on separately.

## Enroll a machine

Use these steps in the full desktop app. The Mac App Store, iOS and
Android test clients connect to hosts that have already been enrolled. If
you downloaded the public Linux archive, [use the Linux enrollment steps](#enroll-from-the-linux-archive).

1. **Administrator:** Assign the machine ID through your issuer. In the
   management console's **License and machine setup** panel, install the
   updated signed license and the signed policy for that machine. Prepare the
   device with independent trust and a deployment binding as described
   below. In **Machine inventory**, choose **Invite machine**, then
   **Create setup link** when the recipient is ready.
2. **Administrator:** In **Send the desktop configuration**, check the
   organization, machine and HTTPS management address. Choose the same
   public `trust.json` you installed on the receiving machine, then click
   **Download recipient configuration**. The console reads the file in your
   browser. Send `pilsner-desktop-setup.json` to the recipient and share
   the one-use link separately through a private channel. Never send the
   host's `deployment.json`.
3. **Recipient:** Choose **File > Enterprise Setup...**. If prompted, select
   the configuration JSON from your administrator. Confirm the organization,
   machine and management address, then choose **Import Configuration**.
   Paste the separate invitation into the setup page and choose
   **Activate machine**. Pilsner generates and keeps the machine key locally.
4. **Recipient:** Close the setup window and choose **Restart Pilsner** when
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

The export is available to administrators on the HTTPS console while the
invitation is active. Each public key map must contain at least one key ID
mapped to a 32-byte Ed25519 public key in hex. If present,
`max_lease_seconds` must be an integer from 1 to 86400. Both the verifier
file and the download must fit in 64 KiB. The download contains only
`version` (the number `1`), `organization`, `machine`, `managementOrigin`
(the console's HTTPS origin) and `trust`. It contains no invitation,
management token, signing key, local identity or filesystem path.

### Administrator-only desktop binding

Install a separate `deployment.json` on the receiving host. For example, if
the signed policy grants workspace access to `operator` on `build-01`:

```json
{
  "organization": "example",
  "machine": "build-01",
  "local_subject": "operator"
}
```

Use the licensed organization and machine IDs and the policy subject
assigned to the local user. Add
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
