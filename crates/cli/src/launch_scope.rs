//! Resolve inherited local launch bindings before issuing scoped commands.
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::env::{VarError, var};

pub(crate) fn valid_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Clone)]
pub(crate) struct Scope {
    pub agent: Option<String>,
    pub workspace: Option<String>,
}

impl Scope {
    pub fn is_bound(&self) -> bool {
        self.agent.is_some() || self.workspace.is_some()
    }

    pub fn verify_host(&self, info: &Value, remote: bool) -> Result<()> {
        if !self.is_bound() {
            return Ok(());
        }
        match var("PILSNER_AGENT_SERVER_ID") {
            Ok(server) => ensure!(
                info["serverId"] == server,
                "launch workspace belongs to a different host"
            ),
            Err(VarError::NotPresent) => ensure!(
                !remote,
                "cannot verify the launch workspace on a remote host"
            ),
            Err(_) => bail!("invalid PILSNER_AGENT_SERVER_ID launch scope"),
        }
        Ok(())
    }

    pub fn from_env() -> Result<Self> {
        fn binding(name: &str) -> Result<Option<String>> {
            match var(name) {
                Ok(value) => {
                    ensure!(valid_id(&value, 256), "invalid {name} launch scope");
                    Ok(Some(value))
                }
                Err(VarError::NotPresent) => Ok(None),
                Err(_) => bail!("invalid {name} launch scope"),
            }
        }
        Ok(Self {
            agent: binding("PILSNER_AGENT_ID")?,
            workspace: binding("PILSNER_WORKSPACE_ID")?,
        })
    }

    pub fn request(&self, args: Value) -> Value {
        let mut request = json!({"args":args});
        if let Some(agent) = &self.agent {
            request["agent"] = json!(agent);
        }
        if let Some(workspace) = &self.workspace {
            request["workspace"] = json!(workspace);
        }
        request
    }
}
