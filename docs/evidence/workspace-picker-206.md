# Workspace creation, host selection and sidebar settings

The production Chromium export and optimized Rust host passed all four
composer draft and six new-workspace preselection cases, without retries
(`workspace-206.log`). Both entry points carried project context, including
with three earlier offline registrations. The saved offline selection healed
after visiting a connected workspace. Changing projects or hosts retained a
draft; a submitted draft cleared without reviving after deferred publication.
Pending fullscreen submission stayed locked after reopening, with one agent
request. Teardown included all the new workspaces of each temporary project.

The first run (`workspace-204.log`) passed all four built-in sidebar
navigation tests, covering wide and compact Usage, settings placement,
old header keys and developer toast behavior. Two third-party plugin
installation scenarios were skipped, outside the product scope.
The chat and terminal launch suites in that run also passed on both layouts.
The failures from that run in other suites are tracked separately.

All five empty-project scenarios passed across `workspace-206.log` and
`folder-browser-207.log`, including fuzzy discovery in a clean home,
archiving the last workspace, and adding a retired project again. Pilsner
keeps the project ID on re-add so its archived work remains recoverable.
The workspace list stays empty until the owner chooses to restore work.
The Rust folder suite also checked rooted searches, hidden paths, private
daemon data, symlinks and attempts to leave the home directory.

The final combined run (`project-picker-209.log`) passed all 22 Add project
and empty-project Chromium cases. These include slash-separated relative
prefixes, keyboard selection and wrapping, focus changes during requests,
stale search rejection, multi-host creation, and compact navigation.
