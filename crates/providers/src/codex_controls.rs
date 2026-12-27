use crate::{LaunchRequest, Provider, ProviderError};
use serde_json::{Value, json};

/// The initialize response starts with the client name and Codex version.
pub fn codex_server_version(user_agent: &Value) -> Option<(u32, u32, u32)> {
    user_agent
        .as_str()?
        .split(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .find_map(|token| {
            let mut parts = token.split('.');
            Some((
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
                parts.next()?.parse().ok()?,
            ))
        })
}

pub(crate) fn validate(request: &LaunchRequest) -> Result<(), ProviderError> {
    if request.provider != Provider::Codex
        && (request.codex_plan_mode.is_some() || request.codex_service_tier.is_some())
    {
        return Err(ProviderError::Unsupported(
            "Codex collaboration mode or service tier",
        ));
    }
    if request.codex_service_tier.as_deref().is_some_and(|tier| {
        tier.is_empty()
            || tier.len() > 128
            || !tier
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    }) {
        return Err(ProviderError::Protocol(
            "Invalid Codex service tier ID".into(),
        ));
    }
    Ok(())
}

pub(crate) fn add_service_tier(params: &mut Value, request: &LaunchRequest) {
    if let Some(tier) = &request.codex_service_tier {
        params["serviceTier"] = json!(tier);
    }
}

pub(crate) fn add_turn_controls(
    params: &mut Value,
    request: &LaunchRequest,
    result: &Value,
) -> Result<(), ProviderError> {
    add_service_tier(params, request);
    let Some(plan) = request.codex_plan_mode else {
        return Ok(());
    };
    let valid = |model: &&str| !model.trim().is_empty();
    let model = request
        .model
        .as_deref()
        .filter(valid)
        .or_else(|| result["model"].as_str().filter(valid))
        .or_else(|| {
            result
                .pointer("/thread/model")
                .and_then(Value::as_str)
                .filter(valid)
        })
        .ok_or_else(|| {
            ProviderError::Protocol("Codex collaboration mode requires a resolved model".into())
        })?;
    let effort = request
        .thinking_option_id
        .as_deref()
        .or_else(|| result["reasoningEffort"].as_str());
    params["collaborationMode"] = json!({
        "mode": if plan { "plan" } else { "default" },
        "settings": { "model": model, "reasoning_effort": effort, "developer_instructions": null }
    });
    Ok(())
}
