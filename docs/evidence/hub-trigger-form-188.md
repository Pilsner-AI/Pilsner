# Hub trigger Form and audience

The dashboard offers Form and YAML views. Form edits a single event, its
audience, connection and common filters, a workspace or exact daemon/path
target, provider settings, continuation, prompt and runtime limits. Schedules
use the existing recurrence editor. Named agent configurations, multi-event
triggers and commented drafts remain editable in YAML.

Selecting a new external event defaults the audience to Everyone where
applicable. GitHub, Slack and Discord accept the wildcard; Linear comments
and assignments with Everyone match no users. Specific people requires
Linear UUIDs for those Linear events. The local admission test checks
these effective matching rules, not just the rendered Form.

Form edits stay in a draft until Save. Save and Validate parse the generated
definition and run the existing target and provider checks. An unavailable
model cannot activate a revision. Browser tests at 390 and 1440 pixels
verified saving a specific GitHub audience, rejecting unavailable models,
Linear UUID validation, returning to YAML and layout fit. The existing
provider picker still labels unavailable choices and preserves offline
drafts.

Evidence: `hub-188-trigger-form-browser.log` and
`hub-188-trigger-form-rust.log`. The Hub library regression passed 90
tests before the added focused admission test, which also passed.
