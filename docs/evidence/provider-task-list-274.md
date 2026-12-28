# Provider task list: Codex Plan mode (WEB-31C214469EF0)

The focused Chromium case in `provider-task-list.real.spec.ts` passed on the
release candidate host and the workspace static export. It ran Codex 0.172.0
against the isolated loopback Responses service. The existing app-server
wrapper advertises plan/default for catalog discovery; the CLI handled the
actual turn and its proposed-plan event. No hosted model was called.

The browser opened the agent in Plan mode, submitted the prompt, and showed
its pending plan in the permission card without creating a timeline plan card.

- Passing run: `/srv/meshify/.meshify-work/build/pilsner/evidence/web-274/plan-release-final.log`
- Screenshot: `codex-genuine-plan.png` under `web-274/plan-release-final-artifacts`
- Earlier debug run: `web-274/tasks-and-plan.log` timed out in the Claude task
  case and the Codex Plan case. The isolated release retry passed only the
  Codex Plan case.

This checks one case. The rest of the browser file, including native task
progress and background work, is not qualified by this run. The parity row
remains open.

The same release candidate passed the isolated Claude 2.1.312 native task
case after the loopback fixture learned to match the exact browser prompt
independently of Claude's surrounding system reminders. Chromium showed two
completed tasks above the composer and their completion rows. The combined
Claude run `web-274/claude-final.log` reports one pass and one failure.

The permission-steering retry (trial setup in
`web-274/claude-permission-loopback.patch`) reached native `ExitPlanMode` and
rendered the collapsible pending plan. Sending the follow-up left the review
pending after 30 seconds. That retry does not qualify Claude plan steering.
The trial setup was not merged into the existing permission-steering spec.
