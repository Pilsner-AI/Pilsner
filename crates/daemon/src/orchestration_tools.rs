//! Host settings for the bundled agent-scoped stdio tool server.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Tools {
    pub(crate) enabled: bool,
    pub(crate) groups: Groups,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProviderTools {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) enabled: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) disabled_tools: Vec<String>,
}

impl ProviderTools {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.disabled_tools.len() <= 128
                && self.disabled_tools.iter().all(|id| {
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                }),
            "invalid disabled tool IDs"
        );
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Groups {
    orchestration: bool,
    schedules: bool,
    change_requests: bool,
    browser: bool,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            orchestration: true,
            schedules: true,
            change_requests: true,
            browser: false,
        }
    }
}

impl Tools {
    pub(crate) fn merge(&self, patch: &Value) -> Result<Self> {
        let mut next = self.clone();
        let bool_at = |value: &Value| value.as_bool().context("tool setting must be boolean");
        let legacy = patch
            .get("mcp")
            .map(|value| {
                let legacy = value
                    .as_object()
                    .filter(|fields| fields.len() == 1)
                    .context("invalid legacy tools patch")?;
                bool_at(
                    legacy
                        .get("injectIntoAgents")
                        .context("unknown MCP setting")?,
                )
            })
            .transpose()?;
        if let Some(enabled) = legacy {
            next.enabled = enabled;
        }
        if let Some(value) = patch.get("tools") {
            let fields = value
                .as_object()
                .filter(|fields| !fields.is_empty())
                .context("invalid tools patch")?;
            for (key, value) in fields {
                match key.as_str() {
                    "enabled" => {
                        next.enabled = bool_at(value)?;
                        ensure!(
                            legacy.is_none_or(|enabled| enabled == next.enabled),
                            "conflicting tool settings"
                        );
                    }
                    "groups" => {
                        for (name, value) in value.as_object().context("invalid tool groups")? {
                            let enabled = bool_at(value)?;
                            match name.as_str() {
                                "orchestration" => next.groups.orchestration = enabled,
                                "schedules" => next.groups.schedules = enabled,
                                "changeRequests" => next.groups.change_requests = enabled,
                                "browser" => next.groups.browser = enabled,
                                _ => anyhow::bail!("unknown tool group"),
                            }
                        }
                    }
                    _ => anyhow::bail!("unknown tool setting"),
                }
            }
        }
        Ok(next)
    }

    pub(crate) fn programs() -> Result<(PathBuf, PathBuf)> {
        let executable = std::env::current_exe()?;
        let dir = executable
            .parent()
            .context("missing executable directory")?;
        let mcp = dir.join(format!("pilsner-mcp{}", std::env::consts::EXE_SUFFIX));
        let cli = dir.join(format!("pilsner{}", std::env::consts::EXE_SUFFIX));
        ensure!(
            mcp.is_file() && cli.is_file(),
            "Install pilsner and pilsner-mcp together to enable bundled agent tools"
        );
        Ok((mcp, cli))
    }

    pub(crate) fn inject(
        &self,
        request: &mut pilsner_providers::LaunchRequest,
        provider_tools: Option<&ProviderTools>,
        delegation_token: Option<&str>,
    ) -> Result<()> {
        use pilsner_providers::Provider;

        if !self.enabled || !matches!(request.provider, Provider::Codex | Provider::Acp) {
            return Ok(());
        }
        let (mcp, cli) = Self::programs()?;
        let native = request
            .mcp_servers
            .get_or_insert_with(|| json!({}))
            .as_object_mut()
            .context("invalid explicit MCP server map")?;
        ensure!(native.len() < 32, "no space for bundled MCP tools");
        let name = (0..32)
            .map(|i| {
                if i == 0 {
                    "pilsner".to_owned()
                } else {
                    format!("pilsner_{i}")
                }
            })
            .find(|name| !native.contains_key(name))
            .context("no space for bundled MCP tools")?;
        let mut args = Vec::new();
        if !self.groups.orchestration {
            args.push("--disable-orchestration".to_owned());
        }
        if !self.groups.schedules {
            args.push("--disable-schedules".to_owned());
        }
        if !self.groups.change_requests {
            args.push("--disable-change-requests".to_owned());
        }
        if let Some(policy) = provider_tools {
            if policy.enabled == Some(false) {
                args.push("--disable-provider-catalog".to_owned());
            } else {
                args.extend(
                    policy
                        .disabled_tools
                        .iter()
                        .filter(|id| id.as_str() != "speak")
                        .map(|id| format!("--disable-tool={id}")),
                );
            }
        }
        let mut scope = serde_json::Map::new();
        if let Some(token) = delegation_token
            && !args.iter().any(|arg| {
                arg == "--disable-orchestration"
                    || arg == "--disable-provider-catalog"
                    || arg == "--disable-tool=create_agent"
            })
        {
            scope.insert(crate::child_delegation::TOKEN_ENV.into(), json!(token));
        }
        for name in [
            "PILSNER_HOME",
            "PILSNER_AGENT_SERVER_ID",
            "PILSNER_AGENT_ID",
            "PILSNER_WORKSPACE_ID",
            "PILSNER_VOICE_TOOLS",
        ] {
            scope.insert(
                name.to_owned(),
                json!(
                    request
                        .env
                        .get(name)
                        .context("bundled tools require a local agent launch scope")?
                ),
            );
        }
        scope.insert("PILSNER_CLI".into(), json!(cli));
        request.bundled_mcp_server = Some(name.clone());
        native.insert(
            name,
            json!({"type":"stdio","command":mcp,"args":args,"env":scope}),
        );
        Ok(())
    }
}
