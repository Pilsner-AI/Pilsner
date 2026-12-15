//! MCP input and discovery for the provider catalog tools.
use serde_json::{Value, json};

const TOOLS: &[(&str, &str, &str)] = &[
    (
        "list_profiles",
        "List named launch settings and matching host usage. Use the provider, model and supported settings in create_agent.",
        "provider.tools.profiles",
    ),
    (
        "list_providers",
        "List configured agent providers, availability, and their modes.",
        "provider.tools.list",
    ),
    (
        "list_models",
        "List models for one agent provider.",
        "provider.tools.models",
    ),
    (
        "inspect_provider",
        "Inspect provider modes and draft features. Use list_models for the full model list.",
        "provider.tools.inspect",
    ),
];

const MAX_ID: usize = 512;
const MAX_CWD: usize = 4096;
const MAX_PROVIDER: usize = 96;

pub(super) fn handles(name: &str) -> bool {
    TOOLS.iter().any(|(tool, _, _)| *tool == name)
}

fn text_schema(max: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max})
}

pub(super) fn definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|&(name, description, _)| {
            let (properties, required) = match name {
                "list_providers" | "list_profiles" => (json!({}), json!([])),
                "list_models" => (json!({"provider":text_schema(MAX_PROVIDER)}), json!(["provider"])),
                _ => (
                    json!({
                        "provider": {
                            "type":"string","minLength":1,"maxLength":MAX_PROVIDER+1+MAX_ID,
                            "description":"Provider ID or provider/model."
                        },
                        "cwd": {
                            "type":"string","minLength":1,"maxLength":MAX_CWD,
                            "description":"Registered working directory; defaults to the launch workspace."
                        },
                        "settings": {
                            "type":"object","additionalProperties":false,
                            "properties":{
                                "model":text_schema(MAX_ID),
                                "modeId":text_schema(MAX_ID),
                                "thinkingOptionId":text_schema(MAX_ID),
                                "features":{
                                    "type":"object","additionalProperties":false,
                                    "properties":{
                                        "plan_mode":{"type":["boolean","null"]},
                                        "service_tier":{"type":["string","null"],"minLength":1,"maxLength":128,
                                            "pattern":"^[a-zA-Z0-9_-]+$"}
                                    }
                                }
                            }
                        }
                    }),
                    json!(["provider"]),
                ),
            };
            json!({"name":name,"description":description,
                "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
                "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true}})
        })
        .collect()
}

fn text(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= max && !s.contains('\0'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROVIDER
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

pub(super) fn prepare(name: &str, mut args: Value) -> Result<(&'static str, Value), &'static str> {
    let (_, _, rpc) = TOOLS
        .iter()
        .find(|(tool, _, _)| *tool == name)
        .ok_or("unknown tool")?;
    let allowed = match name {
        "list_providers" | "list_profiles" => &[][..],
        "list_models" => &["provider"][..],
        _ => &["provider", "cwd", "settings"][..],
    };
    let obj = args.as_object_mut().ok_or("arguments must be an object")?;
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unknown tool argument");
    }
    if matches!(name, "list_providers" | "list_profiles") {
        return Ok((rpc, args));
    }
    let provider = text(
        obj.get("provider").ok_or("provider is required")?,
        if name == "list_models" {
            MAX_PROVIDER
        } else {
            MAX_PROVIDER + 1 + MAX_ID
        },
    )
    .ok_or("invalid provider")?;
    if name == "list_models" {
        if !provider_id(provider) {
            return Err("invalid provider ID");
        }
    } else {
        let (id, model) = provider
            .split_once('/')
            .map_or((provider, None), |(id, model)| {
                (id.trim(), Some(model.trim()))
            });
        if !provider_id(id) || model.is_some_and(|s| s.is_empty() || s.len() > MAX_ID) {
            return Err("provider must be a provider ID or provider/model");
        }
    }
    obj.insert("provider".into(), json!(provider));
    if let Some(cwd) = obj.get_mut("cwd") {
        *cwd = json!(text(cwd, MAX_CWD).ok_or("invalid cwd")?);
    }
    if let Some(settings) = obj.get_mut("settings") {
        let settings = settings
            .as_object_mut()
            .ok_or("settings must be an object")?;
        for (key, value) in settings {
            match key.as_str() {
                "model" | "modeId" | "thinkingOptionId" => {
                    *value = json!(text(value, MAX_ID).ok_or("invalid draft setting")?);
                }
                "features" => {
                    let values = value.as_object().ok_or("features must be an object")?;
                    for (key, value) in values {
                        let valid = match key.as_str() {
                            "plan_mode" => value.is_null() || value.is_boolean(),
                            "service_tier" => {
                                value.is_null()
                                    || value.as_str().is_some_and(|s| {
                                        !s.is_empty()
                                            && s.len() <= 128
                                            && s.bytes().all(|b| {
                                                b.is_ascii_alphanumeric() || b"-_".contains(&b)
                                            })
                                    })
                            }
                            _ => false,
                        };
                        if !valid {
                            return Err("unsupported provider feature or value");
                        }
                    }
                }
                _ => return Err("unknown draft setting"),
            }
        }
    }
    Ok((rpc, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_inspection_before_forwarding_to_host() {
        let (rpc, args) = prepare(
            "inspect_provider",
            json!({
                "provider":" demo / vendor/model ", "cwd":" /fixture ",
                "settings":{"model":" override ","features":{"plan_mode":true}}
            }),
        )
        .unwrap();
        assert_eq!(rpc, "provider.tools.inspect");
        assert_eq!(args["provider"], "demo / vendor/model");
        assert_eq!(args["cwd"], "/fixture");
        assert_eq!(args["settings"]["model"], "override");
        for args in [
            json!({"provider":"demo/ "}),
            json!({"provider":"demo","workspaceId":"untrusted"}),
            json!({"provider":"demo","settings":{"features":{"extra":true}}}),
            json!({"provider":"demo","settings":{"features":{"plan_mode":"true"}}}),
            json!({"provider":"demo","settings":{"model":"x".repeat(MAX_ID + 1)}}),
            json!({"provider":"demo","settings":{"thinkingOptionId":"x\0"}}),
        ] {
            assert!(prepare("inspect_provider", args).is_err());
        }
        assert!(prepare("list_models", json!({"provider":"demo/model"})).is_err());
        assert!(prepare("list_providers", json!({"cwd":"/fixture"})).is_err());
    }
}
