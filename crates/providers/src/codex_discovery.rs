//! Read-only discovery of saved Codex threads for exact workspace paths.
use super::{
    Failure, LaunchRequest, Provider, ProviderError, Result, Rpc, connect, deadline, initialize,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio::time::{Instant, timeout_at};

const PAGE_SIZE: usize = 64;
const MAX_PAGES: usize = 8;
const MAX_RESULTS: usize = 200;
const MAX_WORKSPACES: usize = 256;
const RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const ID_BYTES: usize = 256;
const PATH_BYTES: usize = 8192;
const CURSOR_BYTES: usize = 4096;
const TITLE_BYTES: usize = 256;
const MAX_TIMESTAMP: i64 = 253_402_300_799; // 9999-12-31T23:59:59Z

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexSessionSummary {
    pub id: String,
    pub cwd: PathBuf,
    pub title: Option<String>,
    /// Unix seconds from updatedAt or, when absent, createdAt.
    pub updated_at: Option<i64>,
}

/// List a bounded recent window of saved threads without reading their transcripts.
/// Only rows with the exact supplied absolute workspace path are returned.
pub async fn list_codex_sessions(
    request: LaunchRequest,
    limit: usize,
) -> std::result::Result<Vec<CodexSessionSummary>, ProviderError> {
    check_request(&request, limit)?;
    let cwd = workspace_path(&request.cwd)?;
    list(&request, Some(cwd), &HashSet::from([cwd]), limit).await
}

/// Scan the configured provider once, returning only paths explicitly allowed by the caller.
/// The provider starts in `request.cwd`; no workspace on the allowlist is opened or probed.
pub async fn list_codex_sessions_in_workspaces(
    request: LaunchRequest,
    workspaces: &[PathBuf],
    limit: usize,
) -> std::result::Result<Vec<CodexSessionSummary>, ProviderError> {
    check_request(&request, limit)?;
    if !(1..=MAX_WORKSPACES).contains(&workspaces.len()) {
        return Err(ProviderError::Protocol(
            "Invalid Codex discovery workspace count".into(),
        ));
    }
    workspace_path(&request.cwd)?;
    let allowed = workspaces
        .iter()
        .map(|path| workspace_path(path))
        .collect::<std::result::Result<HashSet<_>, _>>()?;
    list(&request, None, &allowed, limit).await
}

async fn list(
    request: &LaunchRequest,
    cwd: Option<&str>,
    allowed: &HashSet<&str>,
    limit: usize,
) -> std::result::Result<Vec<CodexSessionSummary>, ProviderError> {
    let expires = Instant::now() + deadline(request);
    let (mut child, mut rpc) = connect(request)?;
    rpc.history_budget = Some(RESPONSE_BYTES);
    let result = timeout_at(expires, read(&mut rpc, cwd, allowed, limit)).await;
    drop(rpc);
    let _ = child.start_kill();
    let _ = timeout_at(expires, child.wait()).await;
    result
        .map_err(|_| ProviderError::Timeout)?
        .map_err(|error| ProviderError::Protocol(error.reason.into()))
}

async fn read(
    rpc: &mut Rpc,
    cwd: Option<&str>,
    allowed: &HashSet<&str>,
    limit: usize,
) -> Result<Vec<CodexSessionSummary>> {
    initialize(rpc)
        .await
        .map_err(|_| Failure::new("Could not initialize Codex session discovery"))?;
    let mut sessions = Vec::new();
    let mut seen = HashMap::<String, Option<String>>::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let mut params = json!({"limit":PAGE_SIZE,"sortKey":"updated_at"});
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
        }
        if let Some(cursor) = cursor.take() {
            params["cursor"] = Value::String(cursor);
        }
        let page = rpc
            .request("thread/list", params, false)
            .await
            .map_err(|_| Failure::new("Codex session list could not be read"))?;
        let rows = page["data"]
            .as_array()
            .filter(|rows| rows.len() <= PAGE_SIZE)
            .ok_or_else(|| Failure::new("Invalid Codex session list page"))?;
        let previous_count = seen.len();
        for row in rows {
            let id = row["id"]
                .as_str()
                .filter(|id| bounded_token(id, ID_BYTES))
                .ok_or_else(|| Failure::new("Codex session row has no valid ID"))?;
            let row_cwd = optional_text(row, "cwd")?;
            if row_cwd.is_some_and(|path| !absolute(path)) {
                return Err(Failure::new(
                    "Codex session row has an invalid workspace path",
                ));
            }
            let updated_at = optional_time(row, "updatedAt")?;
            let created_at = optional_time(row, "createdAt")?;
            let name = optional_text(row, "name")?;
            if let Some(previous) = seen.get(id) {
                if previous.as_deref() != row_cwd {
                    return Err(Failure::new(
                        "Codex session changed workspace while listing",
                    ));
                }
                continue;
            }
            seen.insert(id.to_owned(), row_cwd.map(str::to_owned));
            if let Some(path) = row_cwd.filter(|path| allowed.contains(path))
                && sessions.len() < limit
            {
                sessions.push(CodexSessionSummary {
                    id: id.to_owned(),
                    cwd: PathBuf::from(path),
                    title: name.and_then(display_title),
                    updated_at: updated_at.or(created_at),
                });
            }
        }
        match page.get("nextCursor") {
            None | Some(Value::Null) => break,
            Some(Value::String(next))
                if bounded_token(next, CURSOR_BYTES)
                    && seen.len() > previous_count
                    && cursors.insert(next.clone()) =>
            {
                if sessions.len() == limit {
                    break;
                }
                cursor = Some(next.clone());
            }
            _ => {
                return Err(Failure::new(
                    "Codex session list pagination did not advance",
                ));
            }
        }
    }
    Ok(sessions)
}

fn optional_text<'a>(row: &'a Value, field: &str) -> Result<Option<&'a str>> {
    match row.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(Failure::new("Invalid Codex session text field")),
    }
}

fn optional_time(row: &Value, field: &str) -> Result<Option<i64>> {
    match row.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .filter(|time| (0..=MAX_TIMESTAMP).contains(time))
            .map(Some)
            .ok_or_else(|| Failure::new("Invalid Codex session timestamp")),
    }
}

fn bounded_token(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn check_request(request: &LaunchRequest, limit: usize) -> std::result::Result<(), ProviderError> {
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("Codex session discovery"));
    }
    if !(1..=MAX_RESULTS).contains(&limit) {
        return Err(ProviderError::Protocol(
            "Invalid Codex session discovery limit".into(),
        ));
    }
    Ok(())
}

fn workspace_path(path: &Path) -> std::result::Result<&str, ProviderError> {
    path.to_str().filter(|cwd| absolute(cwd)).ok_or_else(|| {
        ProviderError::Protocol("Codex discovery requires an absolute workspace path".into())
    })
}

fn absolute(value: &str) -> bool {
    value.len() <= PATH_BYTES
        && !value.chars().any(char::is_control)
        && Path::new(value).is_absolute()
}

fn display_title(value: &str) -> Option<String> {
    let mut title = String::new();
    let mut space = false;
    for ch in value.chars() {
        if ch.is_whitespace() {
            space = !title.is_empty();
        } else if !ch.is_control()
            && !matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            if title.len() + usize::from(space) + ch.len_utf8() > TITLE_BYTES {
                break;
            }
            if space {
                title.push(' ');
                space = false;
            }
            title.push(ch);
        }
    }
    (!title.is_empty()).then_some(title)
}
