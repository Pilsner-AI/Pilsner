use crate::model::EventRule;
use chrono::{
    DateTime, Datelike, Days, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone,
    Timelike, Utc, Weekday,
};
use chrono_tz::Tz;
use rrule::{Frequency, RRule, RRuleSet};
use serde::Serialize;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Schedule {
    Interval(i64),
    Recurrence(Box<Recurrence>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Recurrence {
    zone: Tz,
    anchor: NaiveDateTime,
    rule: RRule,
    count: Option<u32>,
    until_ms: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct SavedSchedule {
    pub(crate) revision: i64,
    status: &'static str,
    timezone: Option<&'static str>,
    occurrences: Vec<SavedOccurrence>,
}

#[derive(Serialize)]
struct SavedOccurrence {
    local: String,
    utc: String,
    overdue: bool,
}

impl SavedSchedule {
    pub(crate) fn inspect(
        revision: i64,
        schedule: Option<&Schedule>,
        enabled: bool,
        due: Option<i64>,
        now: i64,
    ) -> Self {
        let status = match (schedule, enabled, due) {
            (None, _, _) => "none",
            (_, false, _) => "disabled",
            (_, true, None) => "exhausted",
            (_, true, Some(_)) => "scheduled",
        };
        let mut occurrences = Vec::new();
        if let (Some(schedule), true, Some(mut due)) = (schedule, enabled, due) {
            for _ in 0..3 {
                let Some(utc) = DateTime::from_timestamp_millis(due) else {
                    break;
                };
                occurrences.push(SavedOccurrence {
                    local: utc
                        .with_timezone(&schedule.zone())
                        .to_rfc3339_opts(SecondsFormat::Millis, false),
                    utc: utc.to_rfc3339_opts(SecondsFormat::Millis, true),
                    overdue: due <= now,
                });
                // After a catch-up tick, Hub skips the rest of the missed slots.
                let Some(next) = schedule.next(due.max(now), Some(due)) else {
                    break;
                };
                due = next;
            }
        }
        Self {
            revision,
            status,
            timezone: schedule.map(|schedule| schedule.zone().name()),
            occurrences,
        }
    }
}

const DATE_FORMAT: &str = "%Y%m%dT%H%M%S";
const ISO_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";
const CANDIDATE_LIMIT: usize = 100_000;
const PARTS: &[&str] = &[
    "FREQ",
    "INTERVAL",
    "COUNT",
    "UNTIL",
    "BYSECOND",
    "BYMINUTE",
    "BYHOUR",
    "BYDAY",
    "BYMONTHDAY",
    "BYYEARDAY",
    "BYWEEKNO",
    "BYMONTH",
    "BYSETPOS",
    "WKST",
];

impl Schedule {
    pub(crate) fn parse(rule: &EventRule) -> Result<Self, String> {
        match (rule.every_seconds, &rule.rrule, &rule.timezone, &rule.start, &rule.recurrence) {
            (Some(seconds @ 60..=604_800), None, None, None, None) => {
                Ok(Self::Interval(i64::from(seconds) * 1_000))
            }
            (None, Some(rrule), Some(zone), Some(start), None) => Ok(Self::Recurrence(Box::new(
                Recurrence::parse(rrule, zone, parse_wall_time(start, false)?, true)?,
            ))),
            (None, None, None, None, Some(recurrence)) => Ok(Self::Recurrence(Box::new(
                Recurrence::parse(
                    &recurrence.rule, &recurrence.timezone, parse_wall_time(&recurrence.start, true)?, false,
                )?,
            ))),
            _ => Err("schedule.tick requires one schedule: recurrence, every_seconds (60 to 604800), or the legacy rrule/timezone/start fields".into()),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if let Self::Recurrence(calendar) = self
            && calendar.next(None).is_none()
        {
            return Err(
                "recurrence has no reachable occurrence within its evaluation limit".into(),
            );
        }
        Ok(())
    }

    pub(crate) fn next(&self, now: i64, previous: Option<i64>) -> Option<i64> {
        match self {
            Self::Interval(n) => {
                let due = previous.unwrap_or(now);
                now.checked_add(n - now.checked_sub(due)?.rem_euclid(*n))
            }
            Self::Recurrence(recurrence) => recurrence.next(Some(now)),
        }
    }

    fn zone(&self) -> Tz {
        match self {
            Self::Interval(_) => chrono_tz::UTC,
            Self::Recurrence(calendar) => calendar.zone,
        }
    }

    pub(crate) fn context(&self, trigger: &str, due: i64) -> Value {
        let timezone = self.zone().name();
        let timestamp = DateTime::from_timestamp_millis(due)
            .map(|timestamp| timestamp.to_rfc3339_opts(SecondsFormat::Millis, true));
        json!({"schedule": {
            "trigger_id": trigger, "scheduled_at": timestamp,
            "scheduled_at_ms": due, "timezone": timezone
        }})
    }
}

impl Recurrence {
    fn parse(rule: &str, zone: &str, anchor: NaiveDateTime, legacy: bool) -> Result<Self, String> {
        if rule.is_empty()
            || rule.len() > if legacy { 512 } else { 2_048 }
            || zone.len() > 64
            || !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        {
            return Err("invalid RRULE or IANA time zone".into());
        }
        let zone: Tz = zone.parse().map_err(|_| "invalid IANA time zone")?;
        if legacy && zone.from_local_datetime(&anchor).earliest().is_none() {
            return Err("schedule.start does not exist in this time zone".into());
        }
        // Older documents passed rule names and values through rrule's
        // case-insensitive parser.
        let rule = if legacy {
            Cow::Owned(rule.to_ascii_uppercase())
        } else {
            Cow::Borrowed(rule)
        };
        let mut parts = BTreeMap::new();
        for term in rule.split(';') {
            let (key, value) = term.split_once('=').ok_or("invalid RRULE term")?;
            if !PARTS.contains(&key)
                || value.is_empty()
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b",+-".contains(&b))
                || parts.insert(key, value).is_some()
            {
                return Err("use one RRULE with distinct, supported RFC 5545 fields".into());
            }
        }
        if !parts.contains_key("FREQ") {
            return Err("RRULE requires FREQ".into());
        }
        let count = parts
            .remove("COUNT")
            .map(|count| {
                count
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0 && (legacy || *n <= 10_000))
                    .ok_or("RRULE COUNT must be between 1 and 10000")
            })
            .transpose()?;
        let until_ms = parts
            .remove("UNTIL")
            .map(|until| {
                let stamp = until
                    .strip_suffix('Z')
                    .ok_or("RRULE UNTIL requires a UTC timestamp")?;
                Ok::<_, String>(parse_wall_time(stamp, false)?.and_utc().timestamp_millis())
            })
            .transpose()?;
        if count.is_some() && until_ms.is_some() {
            return Err("RRULE must not specify both COUNT and UNTIL".into());
        }
        let max_interval = if legacy { u16::MAX } else { 10_000 };
        if let Some(interval) = parts.get("INTERVAL")
            && !interval
                .parse::<u16>()
                .is_ok_and(|n| (1..=max_interval).contains(&n))
        {
            return Err(format!(
                "RRULE INTERVAL must be between 1 and {max_interval}"
            ));
        }
        match parts.get("FREQ").copied() {
            Some("SECONDLY") => return Err("RRULE does not support secondly schedules".into()),
            Some(freq @ ("HOURLY" | "MINUTELY"))
                if parts.keys().any(|key| {
                    !matches!(
                        *key,
                        "FREQ" | "INTERVAL" | "BYMINUTE" | "BYSECOND" | "BYSETPOS"
                    )
                }) || (freq == "MINUTELY" && parts.contains_key("BYMINUTE")) =>
            {
                return Err(
                    "subdaily schedules support intervals, finer time fields, and BYSETPOS".into(),
                );
            }
            _ => {}
        }
        if parts.get("BYSECOND").is_some_and(|seconds| {
            seconds
                .split(',')
                .any(|s| s.parse::<u8>().is_ok_and(|s| s > 59))
        }) {
            return Err("RRULE BYSECOND is limited to 0 through 59".into());
        }
        // Expand the wall-clock calendar in UTC, then apply the requested time zone.
        // This allows gaps to be skipped before counting occurrences, and folds to
        // deterministically choose the first occurrence.
        let terms = parts
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(";");
        let calendar: RRuleSet = format!("DTSTART:{}Z\nRRULE:{terms}", anchor.format(DATE_FORMAT))
            .parse()
            .map_err(|e| format!("invalid recurrence: {e}"))?;
        let rule = calendar.get_rrule().first().ok_or("missing RRULE")?.clone();
        let frequency = rule.get_freq();
        let times = rule.get_by_hour().len().max(1)
            * rule.get_by_minute().len().max(1)
            * rule.get_by_second().len().max(1);
        let days = match frequency {
            Frequency::Yearly => 373,
            Frequency::Monthly => 31,
            Frequency::Weekly => 7,
            _ => 1,
        };
        if (legacy
            && (!matches!(
                frequency,
                Frequency::Daily | Frequency::Weekly | Frequency::Monthly | Frequency::Yearly
            ) || times > 1))
            || times * days > CANDIDATE_LIMIT
        {
            return Err("RRULE produces too many times in a recurrence period".into());
        }
        Ok(Self {
            zone,
            anchor,
            rule,
            count,
            until_ms,
        })
    }

    fn next(&self, after: Option<i64>) -> Option<i64> {
        let after_ms = after.unwrap_or(i64::MIN);
        if self.until_ms.is_some_and(|until| after_ms >= until) {
            return None;
        }
        let origin = period_start(
            self.anchor,
            self.rule.get_freq(),
            self.rule.get_week_start(),
        )?;
        let cursor = if self.count.is_none()
            && let Some(after) = after
        {
            let after = DateTime::<Utc>::from_timestamp_millis(after)?
                .with_timezone(&self.zone)
                .naive_local();
            self.seek(
                origin,
                after.min(NaiveDate::from_ymd_opt(9999, 12, 31)?.and_hms_opt(23, 59, 59)?),
            )?
        } else {
            origin
        };
        RRuleSet::new(cursor.and_utc().with_timezone(&rrule::Tz::UTC))
            .rrule(self.rule.clone())
            .limit()
            .into_iter()
            .take(CANDIDATE_LIMIT)
            .map(|date| date.naive_utc())
            .filter(|date| *date >= self.anchor)
            .filter_map(|date| self.zone.from_local_datetime(&date).earliest())
            .take(self.count.unwrap_or(u32::MAX) as usize)
            .map(|date| date.timestamp_millis())
            .take_while(|date| self.until_ms.is_none_or(|until| *date <= until))
            .find(|date| *date > after_ms)
    }

    fn seek(&self, origin: NaiveDateTime, after: NaiveDateTime) -> Option<NaiveDateTime> {
        if after <= origin {
            return Some(origin);
        }
        // Skip whole recurrence periods, keeping the anchor's phase and the rule's
        // compiled defaults. Starting at a period boundary keeps BYSETPOS intact.
        let interval = i64::from(self.rule.get_interval());
        let elapsed = after - origin;
        let advance = |units: i64| units / interval * interval;
        let offset = match self.rule.get_freq() {
            Frequency::Yearly | Frequency::Monthly => {
                let year = i64::from(after.year() - origin.year());
                let months = if self.rule.get_freq() == Frequency::Yearly {
                    12 * advance(year)
                } else {
                    advance(12 * year + i64::from(after.month0()) - i64::from(origin.month0()))
                };
                return origin.checked_add_months(chrono::Months::new(months.try_into().ok()?));
            }
            Frequency::Weekly => TimeDelta::try_weeks(advance(elapsed.num_weeks()))?,
            Frequency::Daily => TimeDelta::try_days(advance(elapsed.num_days()))?,
            Frequency::Hourly => TimeDelta::try_hours(advance(elapsed.num_hours()))?,
            Frequency::Minutely => TimeDelta::try_minutes(advance(elapsed.num_minutes()))?,
            Frequency::Secondly => return None,
        };
        origin.checked_add_signed(offset)
    }
}

fn period_start(
    anchor: NaiveDateTime,
    frequency: Frequency,
    week_start: Weekday,
) -> Option<NaiveDateTime> {
    let date = anchor.date();
    let (date, hour, minute) = match frequency {
        Frequency::Yearly => (date.with_ordinal(1)?, 0, 0),
        Frequency::Monthly => (date.with_day(1)?, 0, 0),
        Frequency::Weekly => (
            date.checked_sub_days(Days::new(u64::from(
                anchor.weekday().days_since(week_start),
            )))?,
            0,
            0,
        ),
        Frequency::Daily => (date, 0, 0),
        Frequency::Hourly => (date, anchor.hour(), 0),
        Frequency::Minutely => (date, anchor.hour(), anchor.minute()),
        Frequency::Secondly => return None,
    };
    date.and_hms_opt(hour, minute, 0)
}

fn parse_wall_time(date: &str, iso: bool) -> Result<NaiveDateTime, String> {
    let (format, shape, message) = if iso {
        (
            ISO_FORMAT,
            "0000-00-00T00:00:00",
            "schedule.start must use YYYY-MM-DDTHH:MM:SS without an offset",
        )
    } else {
        (
            DATE_FORMAT,
            "00000000T000000",
            "schedule timestamps must use YYYYMMDDTHHMMSS",
        )
    };
    if date.len() != shape.len()
        || !date.bytes().zip(shape.bytes()).all(|(b, expected)| {
            if expected == b'0' {
                b.is_ascii_digit()
            } else {
                b == expected
            }
        })
    {
        return Err(message.into());
    }
    NaiveDateTime::parse_from_str(date, format)
        .ok()
        .filter(|dt| dt.year() >= 1 && dt.nanosecond() == 0)
        .ok_or_else(|| "invalid schedule date".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ScheduleRecurrence;

    fn ms(iso: &str) -> i64 {
        DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp_millis()
    }

    fn calendar(rule: &str, start: &str, zone: &str) -> Result<Schedule, String> {
        let plan = Schedule::parse(&EventRule {
            recurrence: Some(ScheduleRecurrence {
                rule: rule.into(),
                start: start.into(),
                timezone: zone.into(),
            }),
            ..Default::default()
        })?;
        plan.validate()?;
        Ok(plan)
    }

    #[test]
    fn saved_review_keeps_interval_phase_after_an_overdue_tick() {
        let schedule = Schedule::Interval(60_000);
        let now = ms("2026-09-09T10:03:00Z");
        let due = ms("2026-09-09T10:00:09Z");
        let preview = SavedSchedule::inspect(5, Some(&schedule), true, Some(due), now);
        assert_eq!(preview.revision, 5);
        assert_eq!(preview.status, "scheduled");
        let stamps: Vec<_> = preview
            .occurrences
            .iter()
            .map(|occurrence| (occurrence.utc.as_str(), occurrence.overdue))
            .collect();
        assert_eq!(
            stamps,
            [
                ("2026-09-09T10:00:09.000Z", true),
                ("2026-09-09T10:03:09.000Z", false),
                ("2026-09-09T10:04:09.000Z", false),
            ]
        );
    }

    #[test]
    fn saved_review_reports_final_local_tick_and_inactive_states() {
        let schedule = calendar(
            "FREQ=DAILY;COUNT=1",
            "2026-09-09T16:00:00",
            "Asia/Kathmandu",
        )
        .unwrap();
        let due = ms("2026-09-09T10:15:00Z");
        let remaining = SavedSchedule::inspect(5, Some(&schedule), true, Some(due), due - 1);
        assert_eq!(remaining.timezone, Some("Asia/Kathmandu"));
        assert_eq!(remaining.occurrences.len(), 1);
        assert_eq!(
            remaining.occurrences[0].local,
            "2026-09-09T16:00:00.000+05:45"
        );

        for (schedule, enabled, due, status) in [
            (Some(&schedule), false, Some(due), "disabled"),
            (Some(&schedule), true, None, "exhausted"),
            (None, true, None, "none"),
        ] {
            let preview = SavedSchedule::inspect(5, schedule, enabled, due, 0);
            assert_eq!(preview.status, status);
            assert!(preview.occurrences.is_empty());
        }
    }

    #[test]
    fn follows_local_time_and_skips_a_nonexistent_occurrence() {
        let schedule = Schedule::parse(&EventRule {
            rrule: Some("freq=daily;COUNT=3".into()),
            timezone: Some("America/New_York".into()),
            start: Some("20260307T023000".into()),
            ..Default::default()
        })
        .unwrap();
        let first = ms("2026-03-07T07:30:00Z");
        let second = ms("2026-03-09T06:30:00Z");
        let third = ms("2026-03-10T06:30:00Z");
        assert_eq!(schedule.next(first - 1, None), Some(first));
        assert_eq!(schedule.next(first, Some(first)), Some(second));
        assert_eq!(schedule.next(second, Some(second)), Some(third));
        assert_eq!(schedule.next(third, Some(third)), None);
    }

    #[test]
    fn aligns_old_minute_anchors_without_scanning_from_the_start() {
        let minutely = calendar("FREQ=MINUTELY;INTERVAL=90", "1970-01-01T00:07:19", "UTC").unwrap();
        assert_eq!(
            minutely.next(ms("2026-12-15T12:07:19Z"), None),
            Some(ms("2026-12-15T13:37:19Z"))
        );
        let hourly = calendar("FREQ=HOURLY;BYMINUTE=15,45", "1970-01-01T00:17:05", "UTC").unwrap();
        assert_eq!(
            hourly.next(ms("2026-12-15T12:15:04Z"), None),
            Some(ms("2026-12-15T12:15:05Z"))
        );
    }

    #[test]
    fn preserves_time_pairs_and_chooses_the_earlier_fold() {
        let daily = calendar(
            "FREQ=DAILY;BYHOUR=8,16;BYMINUTE=15,45;BYSETPOS=1,4",
            "1970-01-01T00:00:00",
            "Europe/Berlin",
        )
        .unwrap();
        assert_eq!(
            daily.next(ms("2026-12-15T07:15:00Z"), None),
            Some(ms("2026-12-15T15:45:00Z"))
        );
        let fold = calendar(
            "FREQ=HOURLY;COUNT=4",
            "2026-11-01T00:30:00",
            "America/New_York",
        )
        .unwrap();
        assert_eq!(
            fold.next(ms("2026-11-01T04:30:00Z"), None),
            Some(ms("2026-11-01T05:30:00Z"))
        );
        assert_eq!(
            fold.next(ms("2026-11-01T06:00:00Z"), None),
            Some(ms("2026-11-01T07:30:00Z"))
        );
        assert_eq!(fold.next(ms("2026-11-01T08:30:00Z"), None), None);
        let gap = calendar(
            "FREQ=MINUTELY;INTERVAL=30;COUNT=1",
            "2026-03-08T02:30:00",
            "America/New_York",
        )
        .unwrap();
        assert_eq!(
            gap.next(ms("2026-03-08T06:59:59Z"), None),
            Some(ms("2026-03-08T07:00:00Z"))
        );
    }

    #[test]
    fn skips_missing_dates_and_applies_inclusive_utc_end() {
        let month_end = calendar(
            "FREQ=MONTHLY;UNTIL=20260531T070000Z",
            "2026-01-31T09:00:00",
            "Europe/Berlin",
        )
        .unwrap();
        assert_eq!(
            month_end.next(ms("2026-01-31T08:00:00Z"), None),
            Some(ms("2026-03-31T07:00:00Z"))
        );
        assert_eq!(
            month_end.next(ms("2026-05-31T06:59:59Z"), None),
            Some(ms("2026-05-31T07:00:00Z"))
        );
        assert_eq!(month_end.next(ms("2026-05-31T07:00:00Z"), None), None);
        let leap = calendar("FREQ=YEARLY", "2024-02-29T09:00:00", "UTC").unwrap();
        assert_eq!(
            leap.next(ms("2024-02-29T09:00:00Z"), None),
            Some(ms("2028-02-29T09:00:00Z"))
        );
    }

    #[test]
    fn rejects_unreachable_rules_and_ambiguous_input() {
        for rule in [
            "FREQ=DAILY;COUNT=10001",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;INTERVAL=10001",
            "FREQ=DAILY;FREQ=HOURLY",
            "FREQ=DAILY;COUNT=1;UNTIL=20270301T000000Z",
            "FREQ=DAILY;UNTIL=20270101T000000",
            "FREQ=DAILY;UNTIL=20000101T000000Z",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
            "FREQ=DAILY;BYSECOND=60",
        ] {
            assert!(
                calendar(rule, "2026-01-01T00:00:00", "UTC").is_err(),
                "{rule}"
            );
        }
        assert!(calendar("FREQ=DAILY", "2026-01-01T00:00:00Z", "UTC").is_err());
        assert!(calendar("FREQ=DAILY", "2026-01-01T00:00:00", "+01:00").is_err());
    }
}
