# Hub calendar scheduling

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
