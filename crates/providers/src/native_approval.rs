use crate::{LaunchRequest, Provider, ProviderError};
use pilsner_domain::native_approval::{Adapter, select};
use serde_json::{Value, json};
use tokio::process::Command;

fn invalid() -> ProviderError {
    ProviderError::Protocol("Native approval settings do not match this launch".into())
}

pub(crate) fn command(request: &LaunchRequest, cmd: &mut Command) -> Result<(), ProviderError> {
    let Some((family, options)) = &request.native_approval else {
        return Ok(());
    };
    if select(options) != Ok(Some((*family, options.clone()))) {
        return Err(invalid());
    }
    match (request.provider, family) {
        (Provider::Codex, Adapter::Codex) => Ok(()),
        (Provider::Claude, Adapter::Claude) => {
            if request.args.iter().any(|argument| {
                let flag = argument.split('=').next().unwrap_or_default();
                matches!(
                    flag,
                    "--settings"
                        | "--setting-sources"
                        | "--allowedTools"
                        | "--allowed-tools"
                        | "--disallowedTools"
                        | "--disallowed-tools"
                        | "--tools"
                        | "--dangerously-skip-permissions"
                        | "--allow-dangerously-skip-permissions"
                ) || matches!(
                    argument.as_str(),
                    "bypassPermissions"
                        | "dontAsk"
                        | "--permission-mode=bypassPermissions"
                        | "--permission-mode=dontAsk"
                )
            }) {
                return Err(invalid());
            }
            if let Some(tools) = options.get("disallowedTools").and_then(Value::as_array) {
                let list = tools
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",");
                cmd.arg("--disallowedTools").arg(list);
            }
            if let Some(sandbox) = options.get("sandbox") {
                cmd.arg("--settings")
                    .arg(json!({"sandbox":sandbox}).to_string());
            }
            Ok(())
        }
        (Provider::OpenCode, Adapter::Opencode) => {
            let mut rules = options["permission"]
                .as_object()
                .ok_or_else(invalid)?
                .clone();
            rules.insert("*".into(), json!("deny"));
            if request
                .env
                .keys()
                .any(|key| key.eq_ignore_ascii_case("OPENCODE_PERMISSION"))
            {
                return Err(invalid());
            }
            // The native permission environment override applies after file settings.
            cmd.env("OPENCODE_PERMISSION", Value::Object(rules).to_string());
            Ok(())
        }
        _ => Err(invalid()),
    }
}

pub(crate) fn codex_thread(request: &LaunchRequest, params: &mut Value) {
    let Some((Adapter::Codex, options)) = &request.native_approval else {
        return;
    };
    if let Some(approval) = options.get("approval_policy") {
        params["approvalPolicy"] = approval.clone();
    }
    if let Some(sandbox) = options.get("sandbox_mode") {
        params["sandbox"] = sandbox.clone();
    }
    if let Some(search) = options.get("web_search") {
        params["config"]["web_search"] = search.clone();
    }
}

pub(crate) fn codex_turn(request: &LaunchRequest, params: &mut Value) {
    let Some((Adapter::Codex, options)) = &request.native_approval else {
        return;
    };
    if let Some(approval) = options.get("approval_policy") {
        params["approvalPolicy"] = approval.clone();
    }
    if options.contains_key("sandbox_mode") {
        params["sandboxPolicy"] = json!({"type":"readOnly"});
    }
}
