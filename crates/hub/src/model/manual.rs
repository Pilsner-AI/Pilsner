use super::{InputKind, InputRule};
use serde_json::{Number, Value};
use std::collections::BTreeMap;

pub(super) fn headers(
    message: &str,
    rules: &BTreeMap<String, InputRule>,
) -> Result<BTreeMap<String, Value>, String> {
    let mut inputs = BTreeMap::new();
    for token in message.split(whitespace).filter(|token| !token.is_empty()) {
        let Some((name, raw)) = token.split_once('=') else {
            break;
        };
        let Some(rule) = rules.get(name) else {
            break;
        };
        if inputs.contains_key(name) {
            return Err(format!("duplicate input {name}"));
        }
        let value = match rule.kind {
            InputKind::String => Value::String(raw.into()),
            InputKind::Number => number(raw)
                .map(Value::Number)
                .ok_or_else(|| format!("input {name} must be a number"))?,
            InputKind::Boolean => match raw {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => return Err(format!("input {name} must be a boolean")),
            },
        };
        if rule.choices.as_ref().is_some_and(|choices| {
            !choices
                .iter()
                .any(|choice| match (choice.as_f64(), value.as_f64()) {
                    (Some(choice), Some(value)) => choice == value,
                    _ => choice == &value,
                })
        }) {
            return Err(format!("input {name} must be one of the declared choices"));
        }
        inputs.insert(name.to_owned(), value);
    }
    Ok(inputs)
}

fn whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn number(raw: &str) -> Option<Number> {
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let whole = match unsigned.split_once('.') {
        Some((whole, fraction)) if digits(fraction) => whole,
        Some(_) => return None,
        None => unsigned,
    };
    if !digits(whole) || (whole.len() > 1 && whole.starts_with('0')) {
        return None;
    }
    let value: f64 = raw.parse().ok()?;
    // Preserve ordinary integral values without introducing ".0" into rendered prompts.
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
        Some(Number::from(value as i64))
    } else {
        Number::from_f64(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Event, Trigger};
    use serde_json::json;

    const TRIGGER: &str = r#"
name: check
on:
  manual.run: {}
inputs:
  stage: {type: string, required: true, choices: [prod, test]}
  count: {type: number, default: 2, choices: [2, 4.5]}
  dry: {type: boolean, default: false}
  note: {type: string}
run:
  target: {workspace: fixture}
  agent: {provider: fixture}
  prompt: '${{paseo.inputs.stage}}|${{paseo.inputs.count}}|${{paseo.inputs.dry}}|${{paseo.inputs.note}}|${{paseo.prompt}}'
"#;

    fn render(body: &str) -> Result<String, String> {
        Trigger::parse("check", TRIGGER)?.render(&Event::manual(None, body.into(), BTreeMap::new()))
    }

    #[test]
    fn manual_headers_keep_prompt_and_stop_at_unknown_or_free_text() {
        for body in [
            "\u{feff} stage=prod\t count=4.5\n dry=true note=a=b unknown=stop dry=false",
            "stage=prod count=4.5 dry=true note=a=b free text dry=false",
        ] {
            assert_eq!(render(body).unwrap(), format!("prod|4.5|true|a=b|{body}"));
        }
        assert_eq!(
            render("stage=test note=").unwrap(),
            "test|2|false||stage=test note="
        );
        assert!(
            render("unknown=x stage=test")
                .unwrap_err()
                .contains("missing input: stage")
        );
        assert!(render("stage=prod\u{85}count=4.5").is_err());
    }

    #[test]
    fn manual_headers_reject_duplicates_and_invalid_types_or_choices() {
        for (body, error) in [
            ("stage=prod stage=test", "duplicate input stage"),
            ("stage=qa", "declared choices"),
            ("stage=prod dry=True", "must be a boolean"),
            ("stage=prod count=04", "must be a number"),
            ("stage=prod count=2e0", "must be a number"),
            ("stage=prod count=.2", "must be a number"),
            ("stage=prod count=2.", "must be a number"),
            ("stage=prod count=-5", "declared choices"),
        ] {
            assert!(render(body).unwrap_err().contains(error), "{body}");
        }
        assert_eq!(
            render("stage=prod count=2.00").unwrap(),
            "prod|2|false||stage=prod count=2.00"
        );
    }

    #[test]
    fn explicit_inputs_and_nonmanual_events_do_not_consume_headers() {
        let trigger = Trigger::parse("check", TRIGGER).unwrap();
        let mut event = Event::manual(
            None,
            "stage=prod stage=prod dry=True".into(),
            BTreeMap::from([("stage".into(), json!("test")), ("dry".into(), json!(true))]),
        );
        assert_eq!(
            trigger.render(&event).unwrap(),
            "test|2|true||stage=prod stage=prod dry=True"
        );
        event.inputs.insert("dry".into(), json!("true"));
        assert_eq!(trigger.render(&event).unwrap_err(), "invalid input: dry");
        event.inputs.clear();
        event.source = "discord.mention".into();
        assert_eq!(trigger.render(&event).unwrap_err(), "missing input: stage");
    }
}
