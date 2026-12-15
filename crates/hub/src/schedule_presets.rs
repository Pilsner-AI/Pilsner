use crate::{
    model::{EventRule, ScheduleRecurrence},
    schedule::Schedule,
};
use chrono::{DateTime, NaiveTime, SecondsFormat};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_yaml::Value;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Preset {
    Daily,
    Weekdays,
    Weekly,
}

#[derive(Deserialize)]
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
#[serde(deny_unknown_fields)]
pub(crate) struct PresetInput {
    preset: Preset,
    time: String,
    timezone: String,
    weekday: Option<Weekday>,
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

pub(crate) fn preview(input: PresetInput, now: i64) -> Result<PresetPreview, String> {
    let time = NaiveTime::parse_from_str(&input.time, "%H:%M")
        .ok()
        .filter(|time| time.format("%H:%M").to_string() == input.time)
        .ok_or("Enter a time in HH:MM format.")?;
    let zone = input
        .timezone
        .parse::<Tz>()
        .map_err(|_| "Enter a valid IANA time zone, such as America/New_York.")?;
    let now_utc = DateTime::from_timestamp_millis(now).ok_or("Invalid preview clock")?;
    let start = now_utc.with_timezone(&zone).date_naive().and_time(time);
    let rule = match (input.preset, input.weekday) {
        (Preset::Daily, None) => "FREQ=DAILY".into(),
        (Preset::Weekdays, None) => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".into(),
        (Preset::Weekly, Some(day)) => format!("FREQ=WEEKLY;BYDAY={}", day.code()),
        (Preset::Weekly, None) => return Err("Choose a day for the weekly preset.".into()),
        _ => return Err("Choose a day only for the weekly preset.".into()),
    };
    let recurrence = ScheduleRecurrence {
        start: start.format("%Y-%m-%dT%H:%M:%S").to_string(),
        timezone: zone.name().into(),
        rule,
    };
    let schedule = Schedule::parse(&EventRule {
        recurrence: Some(recurrence.clone()),
        ..Default::default()
    })?;
    schedule.validate()?;
    let mut cursor = now;
    let mut occurrences = Vec::new();
    for _ in 0..3 {
        cursor = schedule
            .next(cursor, None)
            .ok_or("This schedule has no upcoming occurrence.")?;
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
    let updated_draft = input
        .draft
        .as_deref()
        .and_then(|draft| insert(draft, &yaml));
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
    fn rejects_invalid_preset_inputs() {
        for input in [
            json!({"preset":"daily","time":"24:00","timezone":"UTC"}),
            json!({"preset":"daily","time":"09:00","timezone":"UTC-0400"}),
            json!({"preset":"weekly","time":"09:00","timezone":"UTC"}),
            json!({"preset":"weekdays","weekday":"monday","time":"09:00","timezone":"UTC"}),
        ] {
            assert!(at(input, "2025-01-01T00:00:00Z").is_err());
        }
    }
}
