use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::RelayEndpoint;

pub(crate) const MAX_MESSAGE: usize = 96 * 1024;
const INVITE_PREFIX: &str = "pilsner-invite-v1.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Observe,
    Interact,
}

impl Scope {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Interact => "interact",
        }
    }
    pub(crate) fn from_name(value: &str) -> Result<Self> {
        match value {
            "observe" => Ok(Self::Observe),
            "interact" => Ok(Self::Interact),
            _ => anyhow::bail!("unknown grant scope"),
        }
    }

    pub fn allows(self, operation: &Operation) -> bool {
        self == Self::Interact || !matches!(operation, Operation::SendPrompt { .. })
    }
}

/// Exact set of actions available on the protected device channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Status,
    Projects,
    Workspaces,
    Agents,
    Agent { id: String },
    Timeline { id: String, after: u64, limit: u16 },
    SendPrompt { id: String, prompt: String },
}

impl Operation {
    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Agent { id } | Self::Timeline { id, .. } | Self::SendPrompt { id, .. } => {
                valid_id(id)?
            }
            _ => (),
        }
        match self {
            Self::Timeline { limit, after, .. } => ensure!(
                (1..=100).contains(limit) && *after <= i64::MAX as u64,
                "invalid timeline bounds"
            ),
            Self::SendPrompt { prompt, .. } => ensure!(
                !prompt.trim().is_empty() && prompt.len() <= 12 * 1024 && !prompt.contains('\0'),
                "invalid prompt"
            ),
            _ => (),
        }
        Ok(())
    }

    /// Fixed Pilsner control API method and parameters for use by daemon adapters.
    pub fn rpc(&self) -> (&'static str, Value) {
        match self {
            Self::Status => ("status", json!({})),
            Self::Projects => ("project.list", json!({})),
            Self::Workspaces => ("workspace.list", json!({"archived":false})),
            Self::Agents => ("agent.list", json!({"archived":false})),
            Self::Agent { id } => ("agent.get", json!({"id":id})),
            Self::Timeline { id, after, limit } => {
                ("agent.logs", json!({"id":id,"after":after,"limit":limit}))
            }
            Self::SendPrompt { id, prompt } => ("agent.send", json!({"id":id,"prompt":prompt})),
        }
    }
}

pub(crate) fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "invalid link identifier"
    );
    Ok(())
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
        "invalid device name"
    );
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Invitation {
    pub(crate) host_id: String,
    pub(crate) relay: RelayEndpoint,
    pub(crate) key: [u8; 32],
    pub(crate) expires: i64,
    pub(crate) secret: String,
}

impl Invitation {
    pub(crate) fn encode(&self) -> Result<String> {
        Ok(format!(
            "{INVITE_PREFIX}{}",
            B64.encode(serde_json::to_vec(self)?)
        ))
    }
    pub(crate) fn decode(value: &str) -> Result<Self> {
        ensure!(value.len() <= 4096, "invitation is too long");
        let value = value
            .strip_prefix(INVITE_PREFIX)
            .ok_or_else(|| anyhow::anyhow!("invalid invitation format"))?;
        let invitation: Self = serde_json::from_slice(
            &B64.decode(value)
                .map_err(|_| anyhow::anyhow!("invalid invitation encoding"))?,
        )
        .map_err(|_| anyhow::anyhow!("invalid invitation fields"))?;
        valid_id(&invitation.host_id)?;
        ensure!(
            valid_secret(&invitation.secret),
            "invalid invitation secret"
        );
        Ok(invitation)
    }
}

pub(crate) fn new_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn valid_secret(secret: &str) -> bool {
    secret.len() == 64 && secret.bytes().all(|v| v.is_ascii_hexdigit())
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Credentials {
    Redeem { secret: String, name: String },
    Device { id: String, secret: String },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Welcome {
    Grant {
        id: String,
        secret: String,
        scope: Scope,
        host_id: String,
    },
    Authenticated {
        scope: Scope,
        host_id: String,
    },
    Denied,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) id: Uuid,
    pub(crate) op: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Response {
    Result { id: Uuid, value: Value },
    Error { id: Uuid, code: String },
}
