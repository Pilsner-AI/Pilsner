use crate::{
    model::{EventRule, ScheduleRecurrence},
    schedule::Schedule,
};
use chrono::{DateTime, NaiveDate, NaiveTime, SecondsFormat, Timelike};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Preset {
    Custom,
    Minutely,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
    Yearly,
}

impl Preset {
    fn simple_frequency(&self) -> Option<&'static str> {
        match self {
            Self::Minutely => Some("FREQ=MINUTELY"),
            Self::Hourly => Some("FREQ=HOURLY"),
            _ => None,
        }
    }
}

#[derive(Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    fn code(&self) -> &'static str {
        match self {
            Self::Monday => "MO",
            Self::Tuesday => "TU",
            Self::Wednesday => "WE",
            Self::Thursday => "TH",
            Self::Friday => "FR",
            Self::Saturday => "SA",
            Self::Sunday => "SU",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum CalendarDay {
    Day { day: u8 },
    LastDay,
    Weekday { ordinal: i8, weekday: Weekday },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PresetInput {
    preset: Preset,
    time: Option<String>,
    timezone: String,
    start: Option<String>,
    rule: Option<String>,
    weekday: Option<Weekday>,
    weekdays: Option<Vec<Weekday>>,
    calendar: Option<CalendarDay>,
    month: Option<u8>,
    #[serde(default)]
    additional_times: Vec<String>,
    draft: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct PresetPreview {
    recurrence: ScheduleRecurrence,
    occurrences: Vec<Occurrence>,
    yaml: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_draft: Option<String>,
}

#[derive(Serialize)]
struct Occurrence {
    local: String,
    utc: String,
}

fn preset_times(time: &str, additional: &[String]) -> Result<Vec<NaiveTime>, String> {
    if additional.len() >= 24 {
        return Err("Choose no more than 24 local times.".into());
    }
    let mut times = std::iter::once(time)
        .chain(additional.iter().map(String::as_str))
        .map(|raw| {
            NaiveTime::parse_from_str(raw, "%H:%M")
                .ok()
                .filter(|time| time.format("%H:%M").to_string() == raw)
                .ok_or_else(|| "Enter a time in HH:MM format.".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    times.sort_unstable();
    if times.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Choose distinct local times.".into());
    }
    Ok(times)
}

fn selection_positions(
    positions: &[usize],
    size: usize,
    days: usize,
    limit: usize,
) -> Option<Vec<i32>> {
    let total = size * days;
    (0..days)
        .flat_map(|day| positions.iter().map(move |pos| day * size + pos))
        .map(|position| {
            if position <= limit {
                Some(position as i32)
            } else {
                let from_end = total - position + 1;
                (from_end <= limit).then_some(-(from_end as i32))
            }
        })
        .collect()
}

fn add_time_pairs(rule: &mut String, times: &[NaiveTime], days: usize) -> Result<(), String> {
    if times.len() == 1 {
        return Ok(());
    }
    let hours = times.iter().map(NaiveTime::hour).collect::<BTreeSet<_>>();
    let minutes = times.iter().map(NaiveTime::minute).collect::<BTreeSet<_>>();
    let list = |values: &BTreeSet<u32>| {
        values
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    rule.push_str(&format!(
        ";BYHOUR={};BYMINUTE={};BYSECOND=0",
        list(&hours),
        list(&minutes)
    ));
    let size = hours.len() * minutes.len();
    if size != times.len() {
        let positions = hours
            .iter()
            .flat_map(|hour| minutes.iter().map(move |minute| (*hour, *minute)))
            .enumerate()
            .filter_map(|(index, (hour, minute))| {
                let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
                times.binary_search(&time).is_ok().then_some(index + 1)
            })
            .collect::<Vec<_>>();
        let selected = if rule.starts_with("FREQ=WEEKLY;") {
            // The recurrence library accepts only +/-53 for weekly positions.
            // These presets repeat every week, so a daily rule with the same
            // BYDAY filter is equivalent and selects positions within each day.
            selection_positions(&positions, size, days, 53).or_else(|| {
                rule.replace_range(.."FREQ=WEEKLY".len(), "FREQ=DAILY");
                selection_positions(&positions, size, 1, 366)
            })
        } else {
            selection_positions(&positions, size, 1, 366)
        }
        .ok_or("These times cannot be represented in a single recurrence.")?;
        rule.push_str(";BYSETPOS=");
        rule.push_str(
            &selected
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    Ok(())
}

fn calendar_rule(input: &PresetInput) -> Result<Option<String>, String> {
    let yearly = match input.preset {
        Preset::Monthly => false,
        Preset::Yearly => true,
        _ if input.calendar.is_none() && input.month.is_none() => return Ok(None),
        _ => return Err("Calendar dates require a monthly or yearly preset.".into()),
    };
    if input.weekday.is_some() || input.weekdays.is_some() || !input.additional_times.is_empty() {
        return Err("Choose one local time and use the calendar date options.".into());
    }
    let month = match (yearly, input.month) {
        (true, Some(month @ 1..=12)) => Some(month),
        (true, _) => return Err("Choose a month for the yearly preset.".into()),
        (false, None) => None,
        (false, Some(_)) => return Err("Choose a month only for the yearly preset.".into()),
    };
    let day = match input.calendar.as_ref() {
        Some(CalendarDay::Day { day: day @ 1..=31 }) => {
            // A leap year allows February 29 while rejecting dates that never occur.
            if month.is_some_and(|month| {
                NaiveDate::from_ymd_opt(2000, u32::from(month), u32::from(*day)).is_none()
            }) {
                return Err("That day does not occur in the selected month.".into());
            }
            format!("BYMONTHDAY={day}")
        }
        Some(CalendarDay::LastDay) => "BYMONTHDAY=-1".into(),
        Some(CalendarDay::Weekday {
            ordinal: ordinal @ (-1 | 1..=5),
            weekday,
        }) if !yearly => {
            format!("BYDAY={ordinal}{}", weekday.code())
        }
        Some(CalendarDay::Weekday { .. }) => {
            return Err("Choose first through fifth or last weekday for a monthly preset.".into());
        }
        _ => return Err("Choose a day of the month from 1 to 31, or the last day.".into()),
    };
    Ok(Some(match month {
        Some(month) => format!("FREQ=YEARLY;BYMONTH={month};{day}"),
        None => format!("FREQ=MONTHLY;{day}"),
    }))
}

fn preset_recurrence(input: PresetInput, now: i64, zone: Tz) -> Result<ScheduleRecurrence, String> {
    if input.start.is_some() || input.rule.is_some() {
        return Err("Start and RRULE are only available for a custom schedule.".into());
    }
    let calendar = calendar_rule(&input)?;
    let simple = input.preset.simple_frequency();
    let times = if simple.is_some() {
        if input.time.is_some()
            || !input.additional_times.is_empty()
            || input.weekday.is_some()
            || input.weekdays.is_some()
        {
            return Err("Minute and hour presets do not take local times or weekdays.".into());
        }
        Vec::new()
    } else {
        preset_times(
            input
                .time
                .as_deref()
                .ok_or("Enter a time in HH:MM format.")?,
            &input.additional_times,
        )?
    };
    let now_utc = DateTime::from_timestamp_millis(now).ok_or("Invalid preview clock")?;
    // A stable midnight anchor keeps these two presets on local clock
    // boundaries, independent of when a draft was previewed.
    let start = times
        .first()
        .map(|time| now_utc.with_timezone(&zone).date_naive().and_time(*time))
        .unwrap_or_else(|| DateTime::UNIX_EPOCH.naive_utc());
    let (mut rule, days) = match (calendar, input.preset, input.weekday, input.weekdays) {
        (None, Preset::Minutely | Preset::Hourly, None, None) => {
            (simple.expect("subdaily rule").into(), 1)
        }
        (Some(rule), _, _, _) => (rule, 1),
        (None, Preset::Daily, None, None) => ("FREQ=DAILY".into(), 1),
        (None, Preset::Weekdays, None, None) => ("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".into(), 5),
        (None, Preset::Weekly, Some(day), None) => (format!("FREQ=WEEKLY;BYDAY={}", day.code()), 1),
        (None, Preset::Weekly, None, Some(mut days)) if !days.is_empty() => {
            days.sort_unstable();
            if days.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("Choose distinct days for the weekly preset.".into());
            }
            let codes = days.iter().map(Weekday::code).collect::<Vec<_>>().join(",");
            (format!("FREQ=WEEKLY;BYDAY={codes}"), days.len())
        }
        (None, Preset::Weekly, Some(_), Some(_)) => {
            return Err("Choose either weekday or weekdays.".into());
        }
        (None, Preset::Weekly, None, _) => return Err("Choose a day for the weekly preset.".into()),
        _ => return Err("Choose a day only for the weekly preset.".into()),
    };
    if times.len() > 1 {
        add_time_pairs(&mut rule, &times, days)?;
    }
    Ok(ScheduleRecurrence {
        start: start.format("%Y-%m-%dT%H:%M:%S").to_string(),
        timezone: zone.name().into(),
        rule,
    })
}

fn custom_recurrence(input: PresetInput, zone: Tz) -> Result<ScheduleRecurrence, String> {
    if input.time.is_some()
        || input.weekday.is_some()
        || input.weekdays.is_some()
        || input.calendar.is_some()
        || input.month.is_some()
        || !input.additional_times.is_empty()
    {
        return Err("Use only a start, time zone, and RRULE for a custom schedule.".into());
    }
    Ok(ScheduleRecurrence {
        start: input
            .start
            .ok_or("Enter a local start for the custom schedule.")?,
        timezone: zone.name().into(),
        rule: input
            .rule
            .ok_or("Enter an RRULE for the custom schedule.")?,
    })
}

pub(crate) fn preview(mut input: PresetInput, now: i64) -> Result<PresetPreview, String> {
    let zone = input
        .timezone
        .parse::<Tz>()
        .map_err(|_| "Enter a valid IANA time zone, such as America/New_York.")?;
    let draft = input.draft.take();
    let custom = matches!(input.preset, Preset::Custom);
    let recurrence = if custom {
        custom_recurrence(input, zone)?
    } else {
        preset_recurrence(input, now, zone)?
    };
    let schedule = Schedule::parse(&EventRule {
        recurrence: Some(recurrence.clone()),
        ..Default::default()
    })?;
    schedule.validate()?;
    let mut cursor = now;
    let mut occurrences = Vec::new();
    for _ in 0..3 {
        let Some(next) = schedule.next(cursor, None) else {
            if custom {
                break;
            }
            return Err("This schedule has no upcoming occurrence.".into());
        };
        cursor = next;
        let due = DateTime::from_timestamp_millis(cursor).ok_or("Invalid occurrence")?;
        occurrences.push(Occurrence {
            local: due
                .with_timezone(&zone)
                .to_rfc3339_opts(SecondsFormat::Secs, false),
            utc: due.to_rfc3339_opts(SecondsFormat::Secs, true),
        });
    }
    let yaml = format!(
        "  schedule.tick:\n    recurrence:\n      start: \"{}\"\n      timezone: \"{}\"\n      rule: \"{}\"\n",
        recurrence.start, recurrence.timezone, recurrence.rule
    );
    let updated_draft = draft.as_deref().and_then(|draft| insert(draft, &yaml));
    Ok(PresetPreview {
        recurrence,
        occurrences,
        yaml,
        updated_draft,
    })
}

fn insert(draft: &str, yaml: &str) -> Option<String> {
    const LIMIT: usize = 128 * 1024;
    if draft.len() + yaml.len() > LIMIT {
        return None;
    }
    let mut expected: Value = serde_yaml::from_str(draft).ok()?;
    let events = expected.get_mut("on")?.as_mapping_mut()?;
    let key = Value::String("schedule.tick".into());
    if events.contains_key(&key) {
        return None;
    }
    let snippet: Value = serde_yaml::from_str(yaml).ok()?;
    events.insert(key, snippet.get("schedule.tick")?.clone());
    // Keep all original bytes and accept the insertion only if it adds
    // precisely one event. Unsupported layouts can still use the snippet.
    let mut offset = 0;
    for line in draft.split_inclusive('\n') {
        offset += line.len();
        if let Some(rest) = line.strip_prefix("on:")
            && line.ends_with('\n')
            && (rest.trim().is_empty() || rest.trim_start().starts_with('#'))
        {
            let yaml = if line.ends_with("\r\n") {
                yaml.replace('\n', "\r\n")
            } else {
                yaml.to_owned()
            };
            let candidate = format!("{}{}{}", &draft[..offset], yaml, &draft[offset..]);
            if serde_yaml::from_str::<Value>(&candidate).ok() == Some(expected) {
                return Some(candidate);
            }
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(input: serde_json::Value, timestamp: &str) -> Result<serde_json::Value, String> {
        let now = DateTime::parse_from_rfc3339(timestamp)
            .unwrap()
            .timestamp_millis();
        preview(serde_json::from_value(input).unwrap(), now)
            .map(|result| serde_json::to_value(result).unwrap())
    }

    #[test]
    fn custom_schedule_preserves_interval_phase_and_allows_short_or_exhausted_previews() {
        let input = json!({
            "preset":"custom","start":"2026-09-09T09:00:00","timezone":"Europe/Berlin",
            "rule":"FREQ=MINUTELY;INTERVAL=90;COUNT=3"
        });
        let result = at(input.clone(), "2026-09-09T07:15:00Z").unwrap();
        assert_eq!(
            result["recurrence"],
            json!({
                "start":"2026-09-09T09:00:00","timezone":"Europe/Berlin",
                "rule":"FREQ=MINUTELY;INTERVAL=90;COUNT=3"
            })
        );
        assert_eq!(
            result["occurrences"],
            json!([
                {"local":"2026-09-09T10:30:00+02:00","utc":"2026-09-09T08:30:00Z"},
                {"local":"2026-09-09T12:00:00+02:00","utc":"2026-09-09T10:00:00Z"}
            ])
        );
        let exhausted = at(input, "2026-09-09T10:00:00Z").unwrap();
        assert_eq!(exhausted["occurrences"], json!([]));
        assert_eq!(exhausted["yaml"], result["yaml"]);
    }

    #[test]
    fn custom_schedule_uses_calendar_dst_and_inclusive_until() {
        let result = at(
            json!({"preset":"custom","start":"2025-03-08T02:30:00","timezone":"America/New_York",
                "rule":"FREQ=DAILY;UNTIL=20250311T063000Z"}),
            "2025-03-08T10:00:00Z",
        )
        .unwrap();
        assert_eq!(
            result["occurrences"],
            json!([
                {"local":"2025-03-10T02:30:00-04:00","utc":"2025-03-10T06:30:00Z"},
                {"local":"2025-03-11T02:30:00-04:00","utc":"2025-03-11T06:30:00Z"}
            ])
        );
    }

    #[test]
    fn custom_schedule_rejects_ambiguous_and_invalid_recurrences() {
        let base = json!({
            "preset":"custom","start":"2026-09-09T09:00:00","timezone":"UTC","rule":"FREQ=DAILY"
        });
        for change in [
            json!({"start":null}),
            json!({"start":"2026-09-09T09:00:00Z"}),
            json!({"start":"2026-02-30T09:00:00"}),
            json!({"timezone":"UTC-0400"}),
            json!({"rule":null}),
            json!({"rule":"RRULE:FREQ=DAILY"}),
            json!({"rule":"FREQ=DAILY\nFREQ=WEEKLY"}),
            json!({"rule":"FREQ=DAILY;COUNT=3;UNTIL=20261231T235959Z"}),
            json!({"rule":"FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=31"}),
            json!({"time":"09:00"}),
            json!({"additional_times":["16:45"]}),
            json!({"calendar":{"kind":"last_day"}}),
            json!({"preset":"daily","time":"09:00"}),
        ] {
            let mut invalid = base.clone();
            invalid
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            assert!(
                at(invalid.clone(), "2026-09-01T00:00:00Z").is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn subdaily_presets_use_stable_local_clock_boundaries() {
        let minute = at(
            json!({"preset":"minutely","timezone":"Asia/Kathmandu"}),
            "2026-09-09T09:17:38Z",
        )
        .unwrap();
        assert_eq!(
            minute["recurrence"],
            json!({"start":"1970-01-01T00:00:00","timezone":"Asia/Kathmandu","rule":"FREQ=MINUTELY"})
        );
        assert_eq!(
            minute["occurrences"][0],
            json!({"local":"2026-09-09T15:03:00+05:45","utc":"2026-09-09T09:18:00Z"})
        );
        assert_eq!(minute["occurrences"][2]["utc"], "2026-09-09T09:20:00Z");

        let hour = at(
            json!({"preset":"hourly","timezone":"Asia/Kathmandu"}),
            "2026-09-09T09:17:38Z",
        )
        .unwrap();
        assert_eq!(hour["recurrence"]["rule"], "FREQ=HOURLY");
        assert_eq!(
            hour["occurrences"][0],
            json!({"local":"2026-09-09T16:00:00+05:45","utc":"2026-09-09T10:15:00Z"})
        );
        let later = at(
            json!({"preset":"hourly","timezone":"Asia/Kathmandu"}),
            "2026-09-10T10:15:00Z",
        )
        .unwrap();
        assert_eq!(later["recurrence"], hour["recurrence"]);
        assert_eq!(later["occurrences"][0]["utc"], "2026-09-10T11:15:00Z");
    }

    #[test]
    fn subdaily_presets_skip_spring_gaps_and_use_the_earlier_fall_fold() {
        let hour = json!({"preset":"hourly","timezone":"America/New_York"});
        let spring = at(hour.clone(), "2026-03-08T06:00:00Z").unwrap();
        assert_eq!(
            spring["occurrences"][0]["local"],
            "2026-03-08T03:00:00-04:00"
        );
        let fold = at(hour, "2026-11-01T04:00:00Z").unwrap();
        assert_eq!(fold["occurrences"][0]["local"], "2026-11-01T01:00:00-04:00");
        assert_eq!(fold["occurrences"][1]["local"], "2026-11-01T02:00:00-05:00");
        let minute = at(
            json!({"preset":"minutely","timezone":"America/New_York"}),
            "2026-11-01T06:15:15Z",
        )
        .unwrap();
        assert_eq!(
            minute["occurrences"][0]["local"],
            "2026-11-01T02:00:00-05:00"
        );
    }

    #[test]
    fn daily_and_weekly_previews_use_the_scheduler_clock_rules() {
        let spring = at(
            json!({"preset":"daily","time":"02:30","timezone":"America/New_York"}),
            "2025-03-08T21:00:00Z",
        )
        .unwrap();
        assert_eq!(
            spring["occurrences"][0],
            json!({
                "local":"2025-03-10T02:30:00-04:00", "utc":"2025-03-10T06:30:00Z"
            })
        );
        let fall = at(
            json!({"preset":"daily","time":"01:30","timezone":"America/New_York"}),
            "2025-11-01T22:00:00Z",
        )
        .unwrap();
        assert_eq!(fall["occurrences"][0]["utc"], "2025-11-02T05:30:00Z");
        assert_eq!(fall["occurrences"][1]["utc"], "2025-11-03T06:30:00Z");
        let friday = at(
            json!({"preset":"weekly","weekday":"friday","time":"09:00","timezone":"America/New_York"}),
            "2025-03-08T21:00:00Z",
        ).unwrap();
        assert_eq!(friday["occurrences"][0]["utc"], "2025-03-14T13:00:00Z");
        assert_eq!(friday["occurrences"][1]["utc"], "2025-03-21T13:00:00Z");
    }

    #[test]
    fn weekdays_skip_the_weekend_and_insertion_preserves_original_text() {
        let draft = "name: demo\non: # event sources\n  manual.run: {}\n# Keep this comment\nrun:\n  prompt: fixture\n";
        let input = json!({
            "preset":"weekdays","time":"09:00","timezone":"UTC","draft":draft
        });
        let now = "2025-03-07T21:00:00Z";
        let result = at(input.clone(), now).unwrap();
        assert_eq!(result["occurrences"][0]["utc"], "2025-03-10T09:00:00Z");
        let yaml = result["yaml"].as_str().unwrap();
        let updated = result["updated_draft"].as_str().unwrap();
        assert_eq!(updated.replacen(yaml, "", 1), draft);
        for unavailable in [updated, "on: {manual.run: {}}", "on: [malformed"] {
            let mut request = input.clone();
            request["draft"] = json!(unavailable);
            assert!(at(request, now).unwrap().get("updated_draft").is_none());
        }
    }

    #[test]
    fn selected_weekdays_keep_exact_time_pairs_and_calendar_order() {
        let result = at(
            json!({"preset":"weekly","weekdays":["friday","monday"],"time":"16:45",
                "additional_times":["08:15"],"timezone":"Europe/Berlin"}),
            "2026-01-05T07:20:00Z",
        )
        .unwrap();
        assert_eq!(result["recurrence"]["start"], "2026-01-05T08:15:00");
        assert_eq!(
            result["recurrence"]["rule"],
            "FREQ=WEEKLY;BYDAY=MO,FR;BYHOUR=8,16;BYMINUTE=15,45;BYSECOND=0;BYSETPOS=1,4,5,8"
        );
        let times = result["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|occurrence| occurrence["utc"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            times,
            [
                "2026-01-05T15:45:00Z",
                "2026-01-09T07:15:00Z",
                "2026-01-09T15:45:00Z"
            ]
        );
    }

    #[test]
    fn extra_daily_time_does_not_fill_a_daylight_saving_gap() {
        let result = at(
            json!({"preset":"daily","time":"16:45","additional_times":["02:30"],"timezone":"America/New_York"}),
            "2025-03-09T05:00:00Z",
        )
        .unwrap();
        let times = result["occurrences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|occurrence| occurrence["local"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            times,
            [
                "2025-03-09T16:45:00-04:00",
                "2025-03-10T02:30:00-04:00",
                "2025-03-10T16:45:00-04:00"
            ]
        );
    }

    #[test]
    fn accepts_24_exact_times_without_crossing_pairs_or_weekday_filters() {
        let times: Vec<_> = (0..24).map(|n| format!("{n:02}:{n:02}")).collect();
        let result = at(
            json!({"preset":"weekly","weekdays":["friday","monday"],"time":times[0],
                "additional_times":times[1..],"timezone":"UTC"}),
            "2026-01-04T21:00:00Z",
        )
        .unwrap();
        let recurrence: ScheduleRecurrence =
            serde_json::from_value(result["recurrence"].clone()).unwrap();
        assert!(recurrence.rule.starts_with("FREQ=DAILY;BYDAY=MO,FR;"));
        assert!(recurrence.rule.contains(",-1"));
        let schedule = Schedule::parse(&EventRule {
            recurrence: Some(recurrence),
            ..Default::default()
        })
        .unwrap();
        let mut cursor = DateTime::parse_from_rfc3339("2026-01-04T21:00:00Z")
            .unwrap()
            .timestamp_millis();
        for date in ["2026-01-05", "2026-01-09", "2026-01-12"] {
            for time in &times {
                cursor = schedule.next(cursor, None).unwrap();
                assert_eq!(
                    DateTime::from_timestamp_millis(cursor)
                        .unwrap()
                        .to_rfc3339_opts(SecondsFormat::Secs, true),
                    format!("{date}T{time}:00Z"),
                );
            }
        }
    }

    #[test]
    fn wide_selections_keep_compact_native_rules_when_possible() {
        let hourly = at(
            json!({"preset":"weekdays","time":"00:00",
                "additional_times":(1..24).map(|h|format!("{h:02}:00")).collect::<Vec<_>>(),"timezone":"UTC"}),
            "2026-01-04T21:00:00Z",
        ).unwrap();
        let rule = hourly["recurrence"]["rule"].as_str().unwrap();
        assert!(rule.starts_with("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;"));
        assert!(!rule.contains("BYSETPOS"));

        let diagonal = at(
            json!({"preset":"weekly","weekday":"monday","time":"00:00",
                "additional_times":(1..8).map(|n|format!("{n:02}:{n:02}")).collect::<Vec<_>>(),"timezone":"UTC"}),
            "2026-01-04T21:00:00Z",
        ).unwrap();
        let rule = diagonal["recurrence"]["rule"].as_str().unwrap();
        assert!(rule.starts_with("FREQ=WEEKLY;BYDAY=MO;"));
        assert!(rule.ends_with("BYSETPOS=1,10,19,28,37,46,-10,-1"));
    }

    #[test]
    fn monthly_presets_skip_short_months_and_find_calendar_boundaries() {
        let fixed = at(
            json!({"preset":"monthly","calendar":{"kind":"day","day":31},
                "time":"09:00","timezone":"Europe/Berlin"}),
            "2026-02-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(fixed["recurrence"]["rule"], "FREQ=MONTHLY;BYMONTHDAY=31");
        assert_eq!(fixed["occurrences"][0]["utc"], "2026-03-31T07:00:00Z");
        assert_eq!(fixed["occurrences"][1]["utc"], "2026-05-31T07:00:00Z");

        let last = at(
            json!({"preset":"monthly","calendar":{"kind":"last_day"},"time":"09:00","timezone":"UTC"}),
            "2028-02-01T00:00:00Z",
        ).unwrap();
        assert_eq!(last["occurrences"][0]["utc"], "2028-02-29T09:00:00Z");
        let friday = at(
            json!({"preset":"monthly","calendar":{"kind":"weekday","ordinal":-1,"weekday":"friday"},
                "time":"09:00","timezone":"UTC"}),
            "2026-09-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(friday["recurrence"]["rule"], "FREQ=MONTHLY;BYDAY=-1FR");
        assert_eq!(friday["occurrences"][0]["utc"], "2026-09-25T09:00:00Z");
    }

    #[test]
    fn yearly_presets_preview_leap_dates_without_substitution() {
        let february = at(
            json!({"preset":"yearly","month":2,"calendar":{"kind":"day","day":29},
                "time":"09:00","timezone":"UTC"}),
            "2026-02-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(
            february["recurrence"]["rule"],
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29"
        );
        assert_eq!(february["occurrences"][0]["utc"], "2028-02-29T09:00:00Z");
        assert_eq!(february["occurrences"][1]["utc"], "2032-02-29T09:00:00Z");

        let last = at(
            json!({"preset":"yearly","month":2,"calendar":{"kind":"last_day"},
                "time":"09:00","timezone":"UTC"}),
            "2027-02-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(last["occurrences"][0]["utc"], "2027-02-28T09:00:00Z");
        assert_eq!(last["occurrences"][1]["utc"], "2028-02-29T09:00:00Z");
    }

    #[test]
    fn rejects_invalid_preset_inputs() {
        for input in [
            json!({"preset":"minutely","time":"09:00","timezone":"UTC"}),
            json!({"preset":"hourly","weekday":"monday","timezone":"UTC"}),
            json!({"preset":"hourly","additional_times":["09:00"],"timezone":"UTC"}),
            json!({"preset":"hourly","calendar":{"kind":"last_day"},"timezone":"UTC"}),
            json!({"preset":"daily","timezone":"UTC"}),
            json!({"preset":"daily","time":"24:00","timezone":"UTC"}),
            json!({"preset":"daily","time":"09:00","timezone":"UTC-0400"}),
            json!({"preset":"weekly","time":"09:00","timezone":"UTC"}),
            json!({"preset":"monthly","calendar":{"kind":"day","day":0},"time":"09:00","timezone":"UTC"}),
            json!({"preset":"monthly","calendar":{"kind":"weekday","ordinal":6,"weekday":"friday"},"time":"09:00","timezone":"UTC"}),
            json!({"preset":"yearly","month":2,"calendar":{"kind":"day","day":30},"time":"09:00","timezone":"UTC"}),
            json!({"preset":"yearly","month":13,"calendar":{"kind":"last_day"},"time":"09:00","timezone":"UTC"}),
            json!({"preset":"daily","calendar":{"kind":"last_day"},"time":"09:00","timezone":"UTC"}),
            json!({"preset":"weekly","weekdays":[],"time":"09:00","timezone":"UTC"}),
            json!({"preset":"weekly","weekdays":["monday","monday"],"time":"09:00","timezone":"UTC"}),
            json!({"preset":"weekly","weekday":"monday","weekdays":["tuesday"],"time":"09:00","timezone":"UTC"}),
            json!({"preset":"daily","time":"09:00","additional_times":["09:00"],"timezone":"UTC"}),
            json!({"preset":"daily","time":"23:01","additional_times":(0..24).map(|h|format!("{h:02}:00")).collect::<Vec<_>>(),"timezone":"UTC"}),
            json!({"preset":"weekdays","weekday":"monday","time":"09:00","timezone":"UTC"}),
        ] {
            assert!(at(input, "2025-01-01T00:00:00Z").is_err());
        }
    }
}
