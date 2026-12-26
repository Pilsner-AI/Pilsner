use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::RelayEndpoint;

pub(crate) const MAX_MESSAGE: usize = 96 * 1024;
const MAX_READ_REQUEST_BYTES: usize = 4096;
const MAX_READ_PAGE: u64 = 100;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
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
        match operation {
            Operation::Status
            | Operation::Projects
            | Operation::Workspaces
            | Operation::Agents
            | Operation::Agent { .. }
            | Operation::Timeline { .. }
            | Operation::DirectoryRead { .. }
            | Operation::ToolRead { .. } => true,
            Operation::SendPrompt { .. } | Operation::QueuePrompt { .. } => self == Self::Interact,
        }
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
    Agent {
        id: String,
    },
    Timeline {
        id: String,
        after: u64,
        limit: u16,
    },
    SendPrompt {
        id: String,
        prompt: String,
    },
    QueuePrompt {
        id: String,
        prompt: String,
        message_id: String,
    },
    DirectoryRead {
        request: Value,
    },
    #[serde(deserialize_with = "deserialize_tool_read")]
    ToolRead {
        method: String,
        args: Value,
    },
}

impl Operation {
    /// Construct a request for a bounded, one-shot public directory read.
    pub fn directory_read(request: Value) -> Result<Self> {
        directory_request(&request)?;
        Ok(Self::DirectoryRead { request })
    }

    /// Construct one of the bounded public MCP reads for a paired host.
    pub fn tool_read(method: &str, args: Value) -> Result<Self> {
        validate_tool_read(method, &args)?;
        Ok(Self::ToolRead {
            method: method.to_owned(),
            args,
        })
    }

    pub fn queue_prompt(id: String, prompt: String, message_id: String) -> Result<Self> {
        let op = Self::QueuePrompt {
            id,
            prompt,
            message_id,
        };
        op.validate()?;
        Ok(op)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Agent { id }
            | Self::Timeline { id, .. }
            | Self::SendPrompt { id, .. }
            | Self::QueuePrompt { id, .. } => valid_id(id)?,
            _ => (),
        }
        match self {
            Self::Timeline { limit, after, .. } => ensure!(
                (1..=100).contains(limit) && *after <= i64::MAX as u64,
                "invalid timeline bounds"
            ),
            Self::DirectoryRead { request } => directory_request(request)?,
            Self::ToolRead { method, args } => validate_tool_read(method, args)?,
            Self::QueuePrompt {
                prompt, message_id, ..
            } => {
                valid_id(message_id)?;
                validate_prompt(prompt)?;
            }
            Self::SendPrompt { prompt, .. } => validate_prompt(prompt)?,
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
            Self::DirectoryRead { .. } => ("directory.read", json!({})),
            Self::ToolRead { .. } => ("mcp.host.read", json!({})),
            Self::QueuePrompt { .. } => ("paired.queue", json!({})),
        }
    }
}

fn deserialize_tool_read<'de, D>(deserializer: D) -> std::result::Result<(String, Value), D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ToolReadFields {
        method: String,
        args: Value,
    }
    let ToolReadFields { method, args } = ToolReadFields::deserialize(deserializer)?;
    validate_tool_read(&method, &args).map_err(serde::de::Error::custom)?;
    Ok((method, args))
}

fn validate_tool_read(method: &str, args: &Value) -> Result<()> {
    const STATUSES: &[&str] = &["initializing", "idle", "running", "error", "closed"];
    let (allowed, required): (&[&str], _) = match method {
        "workspace.discover" => (
            &["query", "projectId", "cwd", "includeBackground", "limit"],
            None,
        ),
        "agent.discover" => (
            &[
                "query",
                "workspaceId",
                "cwd",
                "statuses",
                "includeArchived",
                "includeBackground",
                "limit",
            ],
            None,
        ),
        "workspace.inspect" => (&["workspaceId"], Some("workspaceId")),
        "agent.status" => (&["agentId"], Some("agentId")),
        "agent.activity" => (&["agentId", "limit"], Some("agentId")),
        _ => anyhow::bail!("unsupported paired tool read"),
    };
    let object = args
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("paired tool arguments must be an object"))?;
    if method == "agent.activity" {
        page_limit(&args["limit"])?;
    }
    // Singular reads must carry an explicit ID; the destination must look it up exactly.
    ensure!(
        required.is_none_or(|key| object.contains_key(key)),
        "missing paired tool resource ID"
    );
    for (key, value) in object {
        let key = key.as_str();
        ensure!(allowed.contains(&key), "unsupported paired tool argument");
        match key {
            "agentId" | "workspaceId" | "projectId" => bounded_id(value)?,
            "query" | "cwd" => {
                let max = if key == "query" { 1024 } else { 4096 };
                ensure!(
                    value.as_str().is_some_and(|text| {
                        text.len() <= max
                            && text.trim() == text
                            && !text.contains('\0')
                            && (key == "query" || !text.is_empty())
                    }),
                    "invalid paired tool text argument"
                );
            }
            "limit" => page_limit(value)?,
            "includeArchived" | "includeBackground" => {
                ensure!(value.as_bool() == Some(false), "invalid paired tool scope");
            }
            "statuses" => ensure!(
                value.as_array().is_some_and(|statuses| {
                    statuses.len() <= STATUSES.len()
                        && statuses
                            .iter()
                            .all(|status| status.as_str().is_some_and(|s| STATUSES.contains(&s)))
                }),
                "invalid paired tool statuses"
            ),
            _ => anyhow::bail!("unsupported paired tool argument"),
        }
    }
    ensure!(
        serde_json::to_vec(&(method, args))?.len() <= MAX_READ_REQUEST_BYTES,
        "paired tool read request is too large"
    );
    Ok(())
}

fn validate_prompt(prompt: &str) -> Result<()> {
    ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 12 * 1024 && !prompt.contains('\0'),
        "invalid prompt"
    );
    Ok(())
}

fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    ensure!(
        value
            .as_object()
            .is_some_and(|object| object.keys().all(|key| allowed.contains(&key.as_str()))),
        "invalid directory read fields"
    );
    Ok(())
}

fn bounded_text(value: &Value, maximum: usize, empty: bool) -> Result<()> {
    ensure!(
        value
            .as_str()
            .is_some_and(|text| (empty || !text.is_empty())
                && text.len() <= maximum
                && !text.chars().any(char::is_control)),
        "invalid directory read string"
    );
    Ok(())
}

fn bounded_id(value: &Value) -> Result<()> {
    valid_id(value.as_str().unwrap_or_default())
}

fn page_limit(value: &Value) -> Result<()> {
    ensure!(
        value
            .as_u64()
            .is_some_and(|limit| (1..=MAX_READ_PAGE).contains(&limit)),
        "invalid directory page limit"
    );
    Ok(())
}

fn directory_request(request: &Value) -> Result<()> {
    let kind = request["type"].as_str().unwrap_or_default();
    bounded_text(&request["requestId"], 128, false)?;
    match kind {
        "fetch_agent_request" | "fetch_workspace_request" => {
            let identifier = if kind == "fetch_agent_request" {
                "agentId"
            } else {
                "workspaceId"
            };
            fields(request, &["type", "requestId", identifier])?;
            bounded_id(&request[identifier])?;
        }
        "fetch_agents_request" | "fetch_workspaces_request" => {
            fields(
                request,
                &[
                    "type",
                    "requestId",
                    "filter",
                    "page",
                    "sort",
                    "order",
                    "scope",
                    "includeBackground",
                ],
            )?;
            let agents = kind == "fetch_agents_request";
            if let Some(scope) = request.get("scope") {
                ensure!(agents && scope == "active", "invalid directory scope");
            }
            if let Some(order) = request.get("order") {
                ensure!(
                    agents && matches!(order.as_str(), Some("updated_at" | "attention")),
                    "invalid directory order"
                );
            }
            if let Some(background) = request.get("includeBackground") {
                ensure!(
                    background.is_boolean(),
                    "invalid directory background filter"
                );
            }
            if let Some(filter) = request.get("filter") {
                let resource = if agents { "workspaceId" } else { "projectId" };
                fields(
                    filter,
                    &[
                        "query",
                        "cwd",
                        resource,
                        "includeBackground",
                        "excludeSubagents",
                        "includeInternal",
                        "includeArchived",
                        "archivedOnly",
                    ],
                )?;
                for key in ["query", "cwd"] {
                    if let Some(value) = filter.get(key) {
                        bounded_text(value, 512, key == "query")?;
                    }
                }
                if let Some(value) = filter.get(resource) {
                    bounded_id(value)?;
                }
                for key in ["includeInternal", "includeArchived", "archivedOnly"] {
                    if let Some(flag) = filter.get(key) {
                        ensure!(
                            flag == false,
                            "private or archived directory views are unavailable"
                        );
                    }
                }
                if let Some(flag) = filter.get("includeBackground") {
                    ensure!(flag.is_boolean(), "invalid directory background filter");
                }
                if let Some(flag) = filter.get("excludeSubagents") {
                    ensure!(
                        agents && flag.is_boolean(),
                        "invalid directory subagent filter"
                    );
                }
            }
            if let Some(page) = request.get("page") {
                fields(page, &["limit", "cursor"])?;
                page_limit(&page["limit"])?;
                if let Some(cursor) = page.get("cursor") {
                    bounded_text(cursor, 2048, false)?;
                }
            }
            if let Some(sort) = request.get("sort") {
                let rows = sort
                    .as_array()
                    .filter(|rows| !rows.is_empty() && rows.len() <= 4)
                    .ok_or_else(|| anyhow::anyhow!("invalid directory sort"))?;
                let keys: &[&str] = if agents {
                    &["status_priority", "created_at", "updated_at", "title"]
                } else {
                    &["status_priority", "activity_at", "name", "project_id"]
                };
                let mut seen = std::collections::BTreeSet::new();
                for row in rows {
                    fields(row, &["key", "direction"])?;
                    let key = row["key"].as_str().unwrap_or_default();
                    ensure!(
                        keys.contains(&key)
                            && seen.insert(key)
                            && matches!(row["direction"].as_str(), Some("asc" | "desc")),
                        "invalid directory sort"
                    );
                }
            }
        }
        "fetch_agent_timeline_request" => {
            fields(
                request,
                &[
                    "type",
                    "requestId",
                    "agentId",
                    "cursor",
                    "direction",
                    "limit",
                    "projection",
                    "mergeWindow",
                    "wholeTurns",
                ],
            )?;
            bounded_id(&request["agentId"])?;
            if let Some(limit) = request.get("limit") {
                page_limit(limit)?;
            }
            if let Some(direction) = request.get("direction") {
                let has_cursor = request.get("cursor").is_some();
                ensure!(
                    match direction.as_str() {
                        Some("tail") => !has_cursor,
                        Some("before" | "after") => has_cursor,
                        _ => false,
                    },
                    "invalid timeline direction or cursor"
                );
            }
            if let Some(projection) = request.get("projection") {
                ensure!(
                    projection == "projected",
                    "raw timeline projection is unavailable"
                );
            }
            if let Some(whole) = request.get("wholeTurns") {
                ensure!(whole == false, "unbounded timeline view is unavailable");
            }
            if let Some(merge) = request.get("mergeWindow") {
                ensure!(merge.is_boolean(), "invalid timeline merge window");
            }
            if let Some(cursor) = request.get("cursor") {
                fields(cursor, &["epoch", "seq"])?;
                bounded_text(&cursor["epoch"], 152, false)?;
                ensure!(
                    cursor["seq"]
                        .as_u64()
                        .is_some_and(|seq| seq <= MAX_SAFE_INTEGER),
                    "invalid timeline cursor"
                );
            }
        }
        _ => anyhow::bail!("unsupported directory read"),
    }
    // Check size after structural bounds, before asking serde to allocate.
    ensure!(
        serde_json::to_vec(request)?.len() <= MAX_READ_REQUEST_BYTES,
        "directory read request is too large"
    );
    Ok(())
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
    Redeem {
        secret: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_scope: Option<Scope>,
    },
    Device {
        id: String,
        secret: String,
    },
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
