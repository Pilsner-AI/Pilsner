# Workspace controls in Chromium

A production web export at the settings worktree and the release Rust host
were run offline on Linux. The logs and Playwright artifacts are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/settings-browser-213/`.

| Behavior observed | Rows covered | Evidence |
| --- | --- | --- |
| Compact headers keep workspace and project names, host identity, and tab controls within bounds at 320 and 390 px. The workspace menu runs and stops a fixture script and preserves a pending restart across a layout change. | UI-205BC2EE7179, UI-2C88EE0A7EF8, UI-3E5DADCE22D2, UI-567CFDB0D303 | `workspace-ui.log`, compact header cases |
| Wide tab rails scroll to the active tab, previous and next bindings switch tabs, and middle-click does not leak back into the terminal. Compact switching renames an agent, adds tabs, and returns to chat. | UI-7DC4D4129109, UI-8976BD04EE7C, UI-B255BE85927B, UI-EDCA28579273, UI-F9B70F5A819E | `workspace-ui.log`, relative navigation, wheel scroll and switcher cases |
| Existing workspaces show their agent rather than a transient launcher. Navigation keeps the composer and terminal mounted; compact Settings keeps the draft mounted. Reopen works on desktop and compact, and archived entries do not shift launcher controls. | UI-54686887433E, UI-6571046DF943, UI-7624513BB64B, UI-A10B1D5DF1DA | `workspace-ui.log`, `workspace-recovery.log` |
| A file from search opens in a sheet above the sidebar. File and subagent sheets keep their own content, work through Back and Open as tab, and close without leaving an orphaned tab. File actions reveal the selected entry in Explorer. | UI-1FDB916FB46C, UI-2A9E61798DCA, UI-2E76B5CACE85, UI-C62905988650, UI-CDB82B373297 | `workspace-sheet.log`, passed compact sheet and file search cases |
| A wide workspace menu copies the exact workspace path. The Explorer toggle opens and closes the dock; its file tab menu reveals and selects the original file, then dock resizing survives reload. Closing Explorer leaves the source tab available. | UI-185EF12977C9, UI-2E76B5CACE85, UI-76BC5331BD71, UI-79F16E580F6B, UI-FE60B174421C | `workspace-controls-v2.log`, `workspace-controls.spec.ts` |

| Moving agent or file tabs between panes preserves the other pane and its previous tab, even with Explorer hidden. Resizing previews and commits without pane rerenders or shared stylesheet changes. | UI-76BC5331BD71, UI-B255BE85927B, UI-FE60B174421C | `workspace-fixed.log`, 7/7 on the profiling export |

Before the fix, a tab drag never showed its ghost and all four drag journeys
failed. The rebuilt export contains one dnd-kit context instead of two and
passes all four journeys without adding any delay to the pointer fixture.

The narrow desktop menu test emulates the Desktop bridge in Chromium; it does
not verify OS-level file opening. The web drag test does not qualify the native
gesture adapter (UI-29AB5A7F72CF).
