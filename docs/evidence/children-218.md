# Chromium child and workspace status scenarios

Browser fixtures: d36e0577 and ef9fc1cb on local/wire-180.
The combined run used the binaries built from a75fb8f1 (copied together to
host-a75fb8f1) and the prebuilt transport-recovery-wire180/web export.
Playwright used offline loopback hosts and the bundled Mock provider.

| Row | Supported browser evidence | Legacy behavior not qualified |
| --- | --- | --- |
| WEB-56F78308CB75 | A real background child runs without appearing in the track, tabs, or sidebar running status; its completion is read and the child archived. | None in the test. |
| WEB-21B3BEFEEA57 | Five local cases: parent-pane placement, split preference, tab deduplication, returning to parent and adjacent chat file link. | Three cross-host MCP creation, archive and reconnect cases. |
| WEB-2453CD78E6C5 | Model, thinking and mode labels are final from first paint, with a steady row and panel size. | The other project's metadata and independent catalog path. |
| WEB-B44F8A478955 | A same-workspace child has no branch or metadata line and opens in a tab. | Child navigation and metadata for another workspace in the same project. |
| WEB-2CEA30E036AE | Live same-workspace completion waits update tab, grouping and sidebar count (0→1→2→3→2→1→0); the count toggle preserves row height. The parent track distinguishes a working child from a child waiting for a worker. | The original background shell fixtures (including background-work pill and unread transition) and completion callbacks across workspaces. |

Use qualification-a75fb8f1.log for the combined run; children.log and
metadata.log are earlier isolated reports. waiting-verified.log has the
standalone lead scenario. In waiting-integrated.log, the passing pill
scenario preceded the corrected accessible Waiting badge selector.

The combined run had nine passing scenarios, 11 intentional legacy skips,
and one teardown failure after the subagent pill assertions passed. The
fixture now waits explicitly for hidden workers to stop before removing
their project. Three concurrent reruns passed in waiting-pill-clean.log,
with the project ownership checks enabled.

Logs and captures: `/srv/meshify/.meshify-work/build/pilsner/evidence/children-wire180/`.
