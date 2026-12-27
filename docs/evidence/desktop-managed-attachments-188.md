# Desktop managed attachment storage

Packaged Desktop now routes attachment commands from its trusted main
renderer to storage under the selected Pilsner home. The manager writes and
reads bounded files, copies between managed names, and collects unused files
after all open windows report their references. File picks and drops use
renderer-provided bytes. Desktop does not accept strings as authorization
to copy arbitrary local paths, including old file URIs outside storage.

The Linux Xvfb smoke repacked the active launcher and its feature bundle and
ran `apps/workspace/scripts/smoke-desktop-managed-attachments.mjs`. In two
packaged windows it wrote typed bytes and Base64, copied and looked up a
managed attachment, confirmed collection waited for both windows, and
reclaimed only the unused attachment. The smoke also rejected direct
outside paths, symlink reads and malformed collection reports, and checked
that writing a managed name did not overwrite an outside destination.
See `desktop-188-managed-attachments.log`.

The inherited attachment, stamp, chrome and watchdog gate suites passed
27 tests with an Electron stub for the watchdog predicate. See
`desktop-188-host-features-unit.log`. This does not qualify a provider
upload, native drag events, existing drafts that refer to outside paths,
or a non-Linux Electron package.
