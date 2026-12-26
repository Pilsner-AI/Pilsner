# Browser settings and host lifecycle

The Chromium cases used isolated homes, the packaged web export, loopback
hosts, temporary passwords and synthetic provider commands. Paths below
are under the Meshify Pilsner evidence directory.

| Run | Complete files and passing cases |
| --- | --- |
| browser-157-settings | agent-profiles-settings (7), appearance-theme-picker (4), saved-host-registry (1), schedules-relative-time (1), settings-i18n (2), settings-shortcut-capture (1), usage-settings (4) |
| browser-157-heartbeat | agent-heartbeats-pill (1) |
| browser-157-skills-heartbeat | workspace-heartbeat-count (3) |
| browser-157-metadata-final | metadata-generation-settings (3) |
| browser-157-profiles | agent-profiles-picker (8) |
| browser-157-provider-refresh | provider-settings-refresh (4) |
| browser-157-lifecycle/run-pinned.log | daemon-lifecycle (7) |

The broad settings run passed 46 of 96. The table credits complete files.
The lifecycle rerun pinned the actual binary so a rebuild could not
invalidate process ownership. A timed-out probe identifies the selected
provider and actual time budget. The prior catalog remains available.
All 12 catalog tests passed.

Metadata preferences survived restart, clear, partial modification and
concurrent-edit rejection (metadata-157-settings.log). Disabling usage
cancelled a manual probe via a second connection (usage-157-cancel.log).
See also [usage](usage-residual-157.md), [schedules](schedule-parity-157.md)
and [voice and pairing](settings-residual-157.md).

The Tailscale socket, CLI and pairing cases used loopback and a controlled
executable or browser adapter. The listener refuses the local owner token,
requires a password and closes the secondary socket on disable without
stopping the primary listener. See tailscale-157/, tailscale-host-158.log
and terminal-158-integration.log. The legacy UI fallback simulates an
absent capability. No live tailnet or legacy npm package was used.
