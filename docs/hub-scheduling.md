# Hub scheduling

## Queue a saved Swarm from Hub

Use a registered worker on a Unix host. Give it access to the Swarm's
workspace, then [schedule a saved local Swarm](swarms.md#schedule-a-saved-swarm).
One limit covers the local timer, **Run now**, and all Hub requests. The
earliest of the schedule expiry and the last allowed start ends pickup.

1. On the host, open the Swarm in **Schedules**. Select **Refresh Hub
   status**, check the worker and origin, and choose **Copy Swarm Hub
   target**. The address identifies the fixed workflow. It contains no
   worker key and grants no access.
2. In that Hub's console, open **New Swarm trigger**, paste the address,
   select **Fill Swarm target fields**, and give the trigger a name.
   Manual requests are available by default. Optionally select a recurring
   interval (60 seconds to seven days) or an authenticated webhook.
   **Review Swarm trigger** shows the sources and the exact host, worker,
   workspace, schedule, policy revision and workflow digest. Publish it.
3. On the host, refresh Hub status. Select **Review enable pickup** and
   confirm the trigger name and revision shown in Hub. **Enable Hub Swarm
   pickup** permits pending requests for that exact revision to start
   immediately. On managed hosts, this also requires a signed
   `swarm_hub_dispatch` grant.
4. For a manual request, select the trigger in **Existing Swarm triggers**,
   review one request and choose **Queue Swarm request**. If the reply
   is lost, retry that same request. For a webhook, review and rotate the
   selected revision's key, then configure the caller with the displayed
   path and bearer key. The webhook is a signal: its body cannot supply
   instructions or change the saved workflow.
5. Check **Activity** for host admission and the Swarm run ID. The same
   ID appears in the host's invocation log. Follow the actual run and
   pending decisions in **Swarms**. Admission does not send a prompt,
   dispatch a child or grant an approval.

Disable pickup from the same detail screen to stop accepting Hub requests
while leaving the local timer running. Pause or remove the timer to stop
both. A host restart clears pickup consent. If Hub loses a final report,
the host can reconcile the existing receipt without a new start, even
after the final slot has been used. A changed trigger needs a new review,
and changing a Swarm trigger revision retires its old webhook key.

## Request a Research measurement from Hub

Use a registered worker with access to the measurement workspace. On the
owning host, create a built-in source-size experiment in **Research**.
Choose **Schedule experiment** and set a cadence, a run limit (1 to 32)
and an expiry. Hub requests and timed runs share those limits.

1. In **Schedules**, open the saved experiment, choose **Refresh Hub
   status**, verify the worker and Hub, and select **Copy Hub target**.
   This copies routing IDs and the Hub origin. It does not grant access.
2. On that Hub, open your organization and **New Research trigger**.
   Paste into **Saved Hub target**, choose **Fill target fields**, and
   enter a unique name. Choose **Manual dispatch**, a daily time and time
   zone, or an [approved direct message](../crates/hub/README.md#private-command-inboxes).
   Review the target and any upcoming occurrences, then choose
   **Publish Research trigger**. This creates a new trigger without
   overwriting an existing one.
3. To request a manual run, select the saved trigger, choose **Review
   measurement request**, check the saved revision and target, then
   **Queue measurement**. If the response is lost, retry that same
   confirmation to recover its receipt. Refresh and review again if the
   trigger changed.
4. On the owning host, refresh Hub status and choose **Review enable
   pickup**. Verify the schedule, worker and limits. **Enable Hub pickup**
   allows queued requests to start immediately. Check the invocation log
   for the experiment run, then review its measurement in **Research**.

This control is for local owners on supported Unix hosts. Each change needs
a fresh review on the same connection. Refresh and review again to disable
pickup. Disabling pickup leaves the local timer and accepted work alone.
Pausing the schedule or restarting the host turns off this pickup; resuming
the timer alone does not enable it. An independently configured connector
has its own allowlist. A Hub receipt confirms admission, not a successful
evaluation or a decision to keep the result.

For a [one-use Swarm transfer](swarms.md#use-a-hub-research-transfer),
use a manual-only trigger and an unused, expiring schedule limited to one
run. Ordinary worker polling cannot claim these reservations.
If the Swarm runs on a paired source, enable **Allow paired Hub transfers**
on the destination during pickup review. This requires an Interact pairing,
workspace Editor or Admin access, and a fixed commit. It is off by default.
The timer, ordinary Hub deliveries and the paired transfer share the same
one-run limit. A host restart clears pickup permission for new work.

## Calendar rules

Put `recurrence` under `on.schedule.tick` in a Hub trigger. The local start
anchors the interval and supplies omitted calendar and clock fields. It does
not add an occurrence if it does not match the rule.

```yaml
  schedule.tick:
    recurrence:
      start: "1970-01-01T00:00:00"
      timezone: America/New_York
      rule: "FREQ=DAILY;BYHOUR=9,17"
```

Use an IANA timezone and a quoted local timestamp with seconds and no offset.
`rule` contains one RFC 5545 rule value without the `RRULE:` prefix.

| Desired calendar | Rule |
| --- | --- |
| Every minute | `FREQ=MINUTELY` |
| Every 90 minutes | `FREQ=MINUTELY;INTERVAL=90` |
| Each hour at :15 and :45 | `FREQ=HOURLY;BYMINUTE=15,45` |
| Daily at 08:15 and 16:45 only | `FREQ=DAILY;BYHOUR=8,16;BYMINUTE=15,45;BYSETPOS=1,4` |
| Every other week on Monday and Friday | `FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,FR` |
| Last Friday each month | `FREQ=MONTHLY;BYDAY=-1FR` |
| Last day of each month | `FREQ=MONTHLY;BYMONTHDAY=-1` |
| Leap day | `FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29` |

Minute and hour rules support intervals, finer units of time (`BYSECOND` and
also `BYMINUTE` for hourly rules), and `BYSETPOS`. Use daily through yearly
rules for calendar filters or selected hours of the day. Secondly frequency,
exception dates and multiple rules are unsupported. Nested rules are limited
to 2,048 characters and `INTERVAL` and `COUNT` to 1 through 10,000. The
scheduler examines at most 100,000 generated candidates per lookup and
rejects a rule that has no reachable occurrence from its anchor within the
evaluation limits. A finite rule whose valid occurrences are all in the past
can still be saved; it is exhausted. Old `every_seconds` triggers retain
elapsed-time scheduling. The earlier flat `rrule`/`timezone`/`start` form
with compact dates also remains valid.

Local times skipped by a clock change do not occur. An ambiguous local time
runs once at its earlier UTC instant. Missing calendar dates are skipped.
`COUNT` counts valid occurrences from the anchor, even if a trigger was
disabled, the service was offline, or an active run prevented dispatch.
`UNTIL` is inclusive, uses compact UTC form (for example,
`20271231T235959Z`), and cannot be combined with `COUNT`.

Creation, re-enabling and schedule changes select the next future occurrence.
An edit that keeps the same schedule preserves its stored next occurrence.
After downtime, Hub accepts one run for the earliest stored overdue
occurrence, then advances beyond the clock time. It skips an occurrence when
an earlier scheduled run is still queued, leased or running. Manual runs do
not block scheduled admission. Disabling leaves previously accepted runs
intact, including their trigger revision. A scheduled trigger can share a
document with other sources, but a schedule does not take a connection or
filters and cannot supply required invocation inputs. Optional inputs use
their defaults.

`${{ paseo.context }}` and `${{ pilsner.context }}` expose
`schedule.trigger_id`, the intended UTC `schedule.scheduled_at` in RFC 3339
format, `schedule.timezone` and the existing `schedule.scheduled_at_ms` field.
Both databases commit the occurrence receipt, run and next occurrence
together. Separate Hub connections cannot accept the same occurrence twice.

The recurrence document and timing behavior follow the pinned Hub v0.12.0
reference. The Hub trigger editor can preview daily, weekdays, weekly,
monthly and yearly schedules in an IANA time zone. Daily and weekly
presets accept up to 24 distinct local times. Monthly and yearly presets
use one local time on a specific date or the last day of the month.
Monthly rules can also select the first through fifth or last instance
of a weekday. A missing date is skipped, so February 29 runs only in
leap years. Preview shows three local and UTC times from
the same scheduler used to dispatch runs. Insert adds a schedule only to a
compatible draft with no existing schedule. It retains comments, does not
save the trigger and refuses to overwrite custom rules. For advanced YAML,
use the generated fragment and edit the trigger by hand.
