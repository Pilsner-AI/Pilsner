use crate::model::EventRule;
use chrono::{NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use rrule::{Frequency, RRuleSet};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Schedule {
    Interval(i64),
    Recurrence(Box<Recurrence>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Recurrence {
    zone: Tz,
    local_calendar: RRuleSet,
    count: Option<u32>,
    until_ms: Option<i64>,
}

const DATE_FORMAT: &str = "%Y%m%dT%H%M%S";

impl Schedule {
    pub(crate) fn parse(rule: &EventRule) -> Result<Self, String> {
        match (rule.every_seconds, &rule.rrule, &rule.timezone, &rule.start) {
            (Some(seconds @ 60..=604_800), None, None, None) => {
                Ok(Self::Interval(i64::from(seconds) * 1_000))
            }
            (None, Some(rrule), Some(zone), Some(start)) => Ok(Self::Recurrence(Box::new(
                Recurrence::parse(rrule, zone, start)?,
            ))),
            _ => Err(
                "schedule.tick requires every_seconds (60 to 604800), or rrule, timezone and start"
                    .into(),
            ),
        }
    }

    pub(crate) fn next(&self, now: i64, previous: Option<i64>) -> Option<i64> {
        match self {
            Self::Interval(n) => {
                let due = previous.unwrap_or(now);
                Some(due + (((now - due) / n) + 1) * n)
            }
            Self::Recurrence(recurrence) => recurrence.next(now),
        }
    }
}

impl Recurrence {
    fn parse(rule: &str, zone: &str, start: &str) -> Result<Self, String> {
        if !rule.bytes().all(|b| b.is_ascii_graphic())
            || rule.len() > 512
            || zone.len() > 64
            || !zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        {
            return Err("invalid RRULE or IANA time zone".into());
        }
        let zone: Tz = zone.parse().map_err(|_| "invalid IANA time zone")?;
        let local = parse_wall_time(start)?;
        if zone.from_local_datetime(&local).earliest().is_none() {
            return Err("schedule.start does not exist in this time zone".into());
        }
        let mut calendar_terms = Vec::new();
        let mut count = None;
        let mut until_ms = None;
        for term in rule.split(';') {
            let (key, value) = term.split_once('=').ok_or("invalid RRULE term")?;
            match key {
                "COUNT" if count.is_none() => {
                    count = Some(
                        value
                            .parse::<u32>()
                            .ok()
                            .filter(|n| *n > 0)
                            .ok_or("RRULE COUNT must be a positive integer")?,
                    );
                }
                "UNTIL" if until_ms.is_none() => {
                    let utc = value
                        .strip_suffix('Z')
                        .ok_or("RRULE UNTIL requires a UTC timestamp")?;
                    until_ms = Some(parse_wall_time(utc)?.and_utc().timestamp_millis());
                }
                "COUNT" | "UNTIL" => return Err("duplicate RRULE bound".into()),
                _ => calendar_terms.push(term),
            }
        }
        if count.is_some() && until_ms.is_some() {
            return Err("RRULE must not specify both COUNT and UNTIL".into());
        }
        // Expand the wall-clock calendar in UTC, then apply the requested time zone.
        // This allows gaps to be skipped before counting occurrences, and folds to
        // deterministically choose the first occurrence.
        let local_calendar: RRuleSet =
            format!("DTSTART:{start}Z\nRRULE:{}", calendar_terms.join(";"))
                .parse()
                .map_err(|e| format!("invalid recurrence: {e}"))?;
        let r = local_calendar.get_rrule().first().ok_or("missing RRULE")?;
        if !matches!(
            r.get_freq(),
            Frequency::Daily | Frequency::Weekly | Frequency::Monthly | Frequency::Yearly
        ) || r.get_by_hour().len() > 1
            || r.get_by_minute().len() > 1
            || r.get_by_second().len() > 1
        {
            return Err(
                "RRULE supports daily through yearly frequencies with at most one time per day"
                    .into(),
            );
        }
        Ok(Self {
            zone,
            local_calendar,
            count,
            until_ms,
        })
    }

    fn next(&self, now: i64) -> Option<i64> {
        self.local_calendar
            .clone()
            .limit()
            .into_iter()
            .take(60_000)
            .filter_map(|date| self.zone.from_local_datetime(&date.naive_utc()).earliest())
            .take(self.count.unwrap_or(u32::MAX) as usize)
            .map(|date| date.timestamp_millis())
            .take_while(|date| self.until_ms.is_none_or(|until| *date <= until))
            .find(|date| *date > now)
    }
}

fn parse_wall_time(date: &str) -> Result<NaiveDateTime, String> {
    if date.len() != 15
        || date.as_bytes()[8] != b'T'
        || !date
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 8 || b.is_ascii_digit())
    {
        return Err("schedule timestamps must use YYYYMMDDTHHMMSS".into());
    }
    NaiveDateTime::parse_from_str(date, DATE_FORMAT).map_err(|_| "invalid schedule date".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    fn ms(iso: &str) -> i64 {
        DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn follows_local_time_and_skips_a_nonexistent_occurrence() {
        let schedule = Schedule::parse(&EventRule {
            rrule: Some("FREQ=DAILY;COUNT=3".into()),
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
}
