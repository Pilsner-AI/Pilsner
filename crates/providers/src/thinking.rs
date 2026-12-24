use crate::{LaunchRequest, Provider, ProviderError};

/// Validate before spawning: an unsupported preference must not run the prompt.
pub(crate) fn prepare(request: &mut LaunchRequest) -> Result<(), ProviderError> {
    let Some(value) = request.thinking_option_id.as_deref() else {
        return Ok(());
    };
    if value.is_empty() {
        request.thinking_option_id = None;
        return Ok(());
    }
    if value.len() > 512 || value.trim() != value || value.chars().any(char::is_control) {
        return Err(ProviderError::Protocol("Invalid thinking option ID".into()));
    }
    if value == "default"
        && matches!(
            request.provider,
            Provider::Codex | Provider::Claude | Provider::OpenCode
        )
    {
        request.thinking_option_id = None;
        return Ok(());
    }
    let supported = match request.provider {
        Provider::Acp | Provider::Muse | Provider::Mock => true,
        Provider::Codex => matches!(
            value,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
        ),
        Provider::Claude => matches!(value, "low" | "medium" | "high" | "xhigh" | "max"),
        Provider::Pi | Provider::Omp => {
            matches!(
                value,
                "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            ) || (request.provider == Provider::Omp && value == "auto")
        }
        Provider::OpenCode => request
            .model
            .as_deref()
            .is_some_and(crate::opencode::is_model_id),
    };
    if !supported {
        return Err(ProviderError::Unsupported("the requested thinking option"));
    }
    Ok(())
}
