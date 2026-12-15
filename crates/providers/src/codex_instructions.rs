use crate::{LaunchRequest, Provider, ProviderError};
use serde_json::{Value, json};

const MAX_PROMPT_BYTES: usize = 32 * 1024;
pub(crate) const CONFIG_FAILED: &str =
    "Could not read resolved Codex configuration for custom instructions";

pub(crate) fn validate(request: &LaunchRequest) -> Result<(), ProviderError> {
    let Some(prompt) = &request.system_prompt else {
        return Ok(());
    };
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("custom system instructions"));
    }
    if prompt.len() > MAX_PROMPT_BYTES || prompt.contains('\0') {
        return Err(ProviderError::Protocol(
            "Invalid custom system instructions".into(),
        ));
    }
    Ok(())
}

pub(crate) fn custom(request: &LaunchRequest) -> Option<&str> {
    request
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

pub(crate) fn config_params(request: &LaunchRequest) -> Value {
    json!({"cwd":request.cwd})
}

pub(crate) fn resolved(extra: &str, result: &Value) -> Option<String> {
    let config = result.get("config")?.as_object()?;
    // A thread override replaces the configured text, so retain it explicitly.
    // Match the pinned Paseo system prompt composition's order and spacing.
    match config.get("developer_instructions") {
        None | Some(Value::Null) => Some(extra.to_owned()),
        Some(Value::String(configured)) => {
            let configured = configured.trim();
            Some(if configured.is_empty() {
                extra.to_owned()
            } else {
                format!("{configured}\n\n{extra}")
            })
        }
        Some(_) => None,
    }
}
