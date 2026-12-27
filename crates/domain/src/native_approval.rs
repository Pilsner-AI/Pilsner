//! Explicit native provider restrictions shared by Hub, the connector and adapters.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Adapter {
    Codex,
    Claude,
    Opencode,
}

pub fn adapter(key: &str) -> Option<Adapter> {
    match key {
        "approval_policy" | "sandbox_mode" | "web_search" => Some(Adapter::Codex),
        "disallowedTools" | "sandbox" => Some(Adapter::Claude),
        "permission" => Some(Adapter::Opencode),
        _ => None,
    }
}

fn name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn value_allowed(key: &str, value: &Value) -> bool {
    match key {
        "approval_policy" => matches!(value.as_str(), Some("never" | "on-request")),
        "sandbox_mode" => value == "read-only",
        "web_search" => value == "disabled",
        "disallowedTools" => value.as_array().is_some_and(|tools| {
            (1..=64).contains(&tools.len())
                && tools.iter().all(|tool| tool.as_str().is_some_and(name))
                && tools
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == tools.len()
        }),
        "sandbox" => value.as_object().is_some_and(|settings| {
            settings.len() == 3
                && settings.get("enabled") == Some(&Value::Bool(true))
                && settings.get("failIfUnavailable") == Some(&Value::Bool(true))
                && settings.get("allowUnsandboxedCommands") == Some(&Value::Bool(false))
        }),
        "permission" => value.as_object().is_some_and(|rules| {
            (1..=64).contains(&rules.len())
                && rules.iter().all(|(tool, action)| {
                    if tool == "*" {
                        action == "deny"
                    } else {
                        name(tool)
                            && (action == "deny"
                                || (action == "allow"
                                    && matches!(tool.as_str(), "read" | "glob" | "grep" | "list")))
                    }
                })
        }),
        _ => false,
    }
}

pub type NativeOptions = (Adapter, Map<String, Value>);

/// Select only the options owned by one native adapter. Validate combinations
/// as well as individual values; auto-denial is never paired with a broad sandbox.
pub fn select<'a>(
    fields: impl IntoIterator<Item = (&'a String, &'a Value)>,
) -> Result<Option<NativeOptions>, &'static str> {
    let mut selected = Map::new();
    let mut family = None;
    for (key, value) in fields {
        let Some(adapter) = adapter(key) else {
            continue;
        };
        if family.is_some_and(|a| a != adapter) || !value_allowed(key, value) {
            return Err("invalid native approval settings");
        }
        family = Some(adapter);
        selected.insert(key.clone(), value.clone());
    }
    if family == Some(Adapter::Codex)
        && selected
            .get("approval_policy")
            .is_some_and(|value| value == "never")
        && selected.get("sandbox_mode").is_none()
    {
        return Err("approval_policy: never requires sandbox_mode: read-only");
    }
    Ok(family.map(|family| (family, selected)))
}
