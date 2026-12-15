//! Convert the pinned nested schedule patch before resolving and authorizing its target.
use super::*;

pub(super) fn graphical(input: &Value) -> Result<Value> {
    let mut patch = json!({"scheduleId":string(input, "scheduleId")?});
    ensure!(
        input.get("expiresAt").is_none() || input.get("expiresIn").is_none(),
        "only one expiry may be supplied"
    );
    for key in [
        "name",
        "prompt",
        "cadence",
        "maxRuns",
        "expiresAt",
        "expiresIn",
    ] {
        if let Some(value) = input.get(key) {
            let valid = match key {
                "name" | "expiresAt" => value.is_null() || value.is_string(),
                "maxRuns" => {
                    value.is_null() || value.as_u64().is_some_and(|n| (1..=1_000_000).contains(&n))
                }
                "cadence" => value.is_object(),
                _ => value.is_string(),
            };
            ensure!(valid, "invalid schedule field: {key}");
            patch[key] = value.clone();
        }
    }
    if let Some(config) = input.get("newAgentConfig") {
        for (key, value) in config
            .as_object()
            .context("invalid scheduled agent patch")?
        {
            let field = match key.as_str() {
                "modeId" => "mode",
                "provider" | "model" | "thinkingOptionId" | "cwd" | "archiveOnFinish"
                | "isolation" => key,
                _ => anyhow::bail!("unsupported scheduled agent patch field"),
            };
            if field == "archiveOnFinish" {
                ensure!(value.is_boolean(), "invalid archiveOnFinish");
            } else if !value.is_null() || !matches!(field, "mode" | "model" | "thinkingOptionId") {
                let text = value
                    .as_str()
                    .context("scheduled agent field must be text")?;
                ensure!(
                    !text.is_empty() && text.trim() == text && !text.chars().any(char::is_control),
                    "invalid scheduled agent field: {field}"
                );
            }
            patch[field] = value.clone();
        }
    }
    Ok(patch)
}
