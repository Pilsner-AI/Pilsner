use anyhow::{Result, ensure};
use serde::{Deserialize, Deserializer};
use serde_yaml::{Mapping, Value};
use std::collections::BTreeSet;

const MAX_YAML: usize = 256 * 1024;
const MAX_PROMPT: usize = 64 * 1024;
const MAX_INPUTS: usize = 128;
const MAX_ANSWER: usize = 1024;
const MAX_CHOICES: usize = 64;

pub(super) struct Manual {
    inputs: Vec<(String, Rule)>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    String,
    Number,
    Boolean,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default)]
    required: bool,
    #[serde(default, deserialize_with = "present")]
    default: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    choices: Option<Vec<Value>>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

impl Manual {
    pub(super) fn non_manual(yaml: &str, format: &str) -> bool {
        if yaml.len() > MAX_YAML {
            return false;
        }
        let Ok(mut document) = serde_yaml::from_str::<Value>(yaml) else {
            return false;
        };
        if document.apply_merge().is_err() {
            return false;
        }
        match format {
            "single_run" => document["on"]
                .as_mapping()
                .is_some_and(|events| !events.contains_key("manual.run")),
            "legacy_multistep" => document["legacy_multistep"]["trigger"]["on"]
                .as_str()
                .is_some_and(|event| event != "manual.run"),
            _ => false,
        }
    }

    pub(super) fn describe(&self) -> String {
        if self.inputs.is_empty() {
            return "This trigger has no named inputs. Put free text in the prompt.".into();
        }
        let mut lines = vec!["Declared inputs:".to_owned()];
        for (name, rule) in &self.inputs {
            let state = if rule.default.is_some() {
                "default available"
            } else if rule.required {
                "required"
            } else {
                "optional"
            };
            let kind = match rule.kind {
                Kind::Number => "number",
                Kind::String => "text",
                Kind::Boolean => "true|false",
            };
            lines.push(format!("  -i {name}=<{kind}> ({state})"));
        }
        lines.join("\n")
    }

    pub(super) fn parse(yaml: &str, format: &str) -> Option<Self> {
        if yaml.len() > MAX_YAML {
            return None;
        }
        let mut document: Value = serde_yaml::from_str(yaml).ok()?;
        document.apply_merge().ok()?;
        let definition = match format {
            "single_run" if document["on"].as_mapping()?.contains_key("manual.run") => &document,
            "legacy_multistep" if document["legacy_multistep"]["trigger"]["on"] == "manual.run" => {
                &document["legacy_multistep"]["trigger"]
            }
            _ => return None,
        };
        let definition = definition.as_mapping()?;
        match definition.get("inputs") {
            Some(input) => Self::from_mapping(input.as_mapping()?),
            None => Some(Self { inputs: Vec::new() }),
        }
    }

    pub(super) fn from_project(inputs: &serde_json::value::RawValue) -> Option<Self> {
        let mapping: Mapping = serde_json::from_str(inputs.get()).ok()?;
        Self::from_mapping(&mapping)
    }

    fn from_mapping(mapping: &Mapping) -> Option<Self> {
        if mapping.len() > MAX_INPUTS {
            return None;
        }
        let mut inputs = Vec::with_capacity(mapping.len());
        for (name, value) in mapping {
            let name = name.as_str().filter(|name| safe_name(name))?;
            let rule: Rule = serde_yaml::from_value(value.clone()).ok()?;
            if !rule.valid() {
                return None;
            }
            inputs.push((name.to_owned(), rule));
        }
        Some(Self { inputs })
    }

    pub(super) fn complete(
        &self,
        names: &BTreeSet<String>,
        prompt: &str,
        interactive: bool,
    ) -> Result<Vec<String>> {
        self.complete_with(names, prompt, interactive, |name, choices| {
            use crate::hub::prompt::{ask, choose};
            match choices {
                Some(items) => choose(items, name, String::clone).cloned(),
                None => ask(name),
            }
        })
    }

    fn complete_with(
        &self,
        names: &BTreeSet<String>,
        prompt: &str,
        interactive: bool,
        mut question: impl FnMut(&str, Option<&[String]>) -> Result<String>,
    ) -> Result<Vec<String>> {
        ensure!(prompt.len() <= MAX_PROMPT, "Hub prompt exceeds 64 KiB");
        ensure!(names.len() <= MAX_INPUTS, "Too many named inputs");
        let declared: BTreeSet<_> = self.inputs.iter().map(|(name, _)| name.as_str()).collect();
        for name in names {
            ensure!(safe_name(name), "Invalid input name");
            ensure!(
                declared.contains(name.as_str()),
                "Manual trigger has no input named {name}"
            );
        }
        if !interactive {
            return Ok(Vec::new());
        }

        let mut supplied: BTreeSet<_> = names.iter().map(String::as_str).collect();
        for token in prompt.split(header_space).filter(|token| !token.is_empty()) {
            let Some((name, _)) = token.split_once('=') else {
                break;
            };
            if !declared.contains(name) {
                break;
            }
            supplied.insert(name);
        }

        let mut answered = Vec::new();
        let mut total = prompt.len();
        for (name, rule) in &self.inputs {
            if !rule.required || rule.default.is_some() || supplied.contains(name.as_str()) {
                continue;
            }
            let choices = rule.questions();
            if let Some(items) = &choices {
                ensure!(
                    !items.is_empty(),
                    "Input {name} has no choices that can be sent as one word"
                );
            }
            let answer = question(name, choices.as_deref())?;
            ensure!(
                (choices.is_some() || !answer.is_empty())
                    && sendable(&answer)
                    && (!matches!(rule.kind, Kind::Number) || decimal(&answer))
                    && choices
                        .as_ref()
                        .is_none_or(|values| values.contains(&answer)),
                "Invalid answer for input {name}; use one value of the declared type"
            );
            total += name.len() + answer.len() + 2;
            ensure!(total <= MAX_PROMPT, "Hub prompt and inputs exceed 64 KiB");
            answered.push(format!("{name}={answer}"));
        }
        Ok(answered)
    }
}

impl Rule {
    fn valid(&self) -> bool {
        let accepts = |value: &Value| match self.kind {
            Kind::String => value.as_str().is_some_and(printable),
            Kind::Number => value.as_f64().is_some_and(f64::is_finite),
            Kind::Boolean => value.is_bool(),
        };
        self.default.as_ref().is_none_or(&accepts)
            && self.choices.as_ref().is_none_or(|choices| {
                !choices.is_empty() && choices.len() <= MAX_CHOICES && choices.iter().all(accepts)
            })
    }

    fn questions(&self) -> Option<Vec<String>> {
        if let Some(choices) = &self.choices {
            return Some(
                choices
                    .iter()
                    .filter_map(|value| match value {
                        Value::String(value) => Some(value.clone()),
                        Value::Bool(value) => Some(value.to_string()),
                        Value::Number(value) => value.as_f64().map(|number| number.to_string()),
                        _ => None,
                    })
                    .filter(|value| sendable(value))
                    .collect(),
            );
        }
        matches!(self.kind, Kind::Boolean).then(|| vec!["true".into(), "false".into()])
    }
}

pub(super) fn safe_name(name: &str) -> bool {
    name.len() <= 64
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

fn header_space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn printable(value: &str) -> bool {
    value.len() <= MAX_ANSWER
        && !value.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

fn sendable(value: &str) -> bool {
    printable(value) && !value.chars().any(header_space)
}

fn decimal(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let whole = match unsigned.split_once('.') {
        Some((whole, fraction)) if digits(fraction) => whole,
        Some(_) => return false,
        None => unsigned,
    };
    digits(whole)
        && (whole.len() == 1 || !whole.starts_with('0'))
        && value.parse::<f64>().is_ok_and(f64::is_finite)
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "
on: {manual.run: {}}
inputs:
  stage: {type: string, required: true, choices: [test, prod]}
  dry: {type: boolean, required: true}
  count: {type: number, required: true}
  region: {type: string, required: true, default: east}
  optional: {type: string}
";

    #[test]
    fn asks_for_only_missing_required_inputs_in_declared_order() -> Result<()> {
        let manual = Manual::parse(YAML, "single_run").unwrap();
        let results = manual.complete_with(
            &BTreeSet::new(),
            "\tstage=prod unknown=break count=3",
            true,
            |name, options| match name {
                "dry" => {
                    assert_eq!(options.unwrap(), ["true", "false"]);
                    Ok("false".into())
                }
                "count" => {
                    assert!(options.is_none());
                    Ok("-2.5".into())
                }
                _ => panic!("unexpected question"),
            },
        )?;
        assert_eq!(results, ["dry=false", "count=-2.5"]);
        Ok(())
    }

    #[test]
    fn checks_declared_flags_without_prompting_in_noninteractive_mode() -> Result<()> {
        let manual = Manual::parse(YAML, "single_run").unwrap();
        assert!(
            manual
                .complete_with(&BTreeSet::from(["stage".into()]), "", false, |_, _| {
                    panic!("noninteractive invocation must not prompt")
                })?
                .is_empty()
        );
        assert!(
            manual
                .complete_with(&BTreeSet::from(["other".into()]), "", false, |_, _| {
                    panic!("unknown input must be rejected before prompting")
                })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn project_inputs_use_the_same_prompts_and_limits() -> Result<()> {
        use serde_json::{Map, json, value::to_raw_value};

        let raw = to_raw_value(&json!({
            "region": {"type": "string", "default": "east"},
            "stage": {"type": "string", "required": true, "choices": ["test", "production"]},
        }))?;
        let manual = Manual::from_project(&raw).unwrap();
        let answers = manual.complete_with(&BTreeSet::new(), "", true, |name, choices| {
            assert_eq!(name, "stage");
            assert_eq!(choices.unwrap(), ["test", "production"]);
            Ok("test".into())
        })?;
        assert_eq!(answers, ["stage=test"]);
        let many_inputs = |limit| {
            (0..limit)
                .map(|id| (format!("input-{id}"), json!({"type":"string"})))
                .collect::<Map<_, _>>()
        };
        assert!(Manual::from_project(&to_raw_value(&many_inputs(128))?).is_some());
        assert!(Manual::from_project(&to_raw_value(&many_inputs(129))?).is_none());
        assert!(Manual::from_project(&to_raw_value(&json!([]))?).is_none());
        assert!(
            Manual::from_project(&to_raw_value(&json!({
                "stage": {"type":"string", "choices":["\u{001b}"]}
            }))?)
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn rejects_unsafe_definitions_and_invalid_answers() {
        assert!(Manual::parse("on: {webhook.received: {}}", "single_run").is_none());
        assert!(Manual::parse(YAML, "unknown_format").is_none());
        assert!(
            Manual::parse(
                &YAML.replace("[test, prod]", r#"["\e", prod]"#),
                "single_run"
            )
            .is_none()
        );
        let legacy = "legacy_multistep: {trigger: {on: manual.run, inputs: {a: {type: string}}}}";
        assert!(Manual::parse(legacy, "legacy_multistep").is_some());
        let manual = Manual::parse(YAML, "single_run").unwrap();
        for answer in ["02", "+2", "2e1", "2.1 3", "2\x1b"] {
            assert!(
                manual
                    .complete_with(&BTreeSet::new(), "stage=prod dry=true", true, |_, _| Ok(
                        answer.into()
                    ))
                    .is_err()
            );
        }
    }
}
