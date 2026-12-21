//! Close a bounded selection with the same resource permissions as individual operations.
use super::{Host, session_frame};
use crate::{
    access::Principal,
    password::{self, Lease},
};
use pilsner_terminal::{TerminalClient, TerminalInfo};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

pub(super) const REQUEST: &str = "close_items_request";
pub(super) const MAX_BYTES: usize = 24 * 1024;
const MAX_ITEMS: usize = 64;
const WORKER_READ_TIMEOUT: Duration = Duration::from_secs(3);

struct Batch<'a> {
    agents: Vec<&'a str>,
    terminals: Vec<&'a str>,
}

fn valid_id(id: &Value, max: usize) -> Option<&str> {
    id.as_str()
        .filter(|id| !id.trim().is_empty() && id.len() <= max && !id.chars().any(char::is_control))
}

fn parse(m: &Value, bytes: usize) -> Option<Batch<'_>> {
    if bytes > MAX_BYTES
        || m["type"] != REQUEST
        || valid_id(&m["requestId"], 512).is_none()
        || !m.as_object()?.keys().all(|key| {
            matches!(
                key.as_str(),
                "type" | "requestId" | "agentIds" | "terminalIds"
            )
        })
    {
        return None;
    }
    let array = |key| {
        m.get(key)
            .map_or(Some(&[][..]), |ids| ids.as_array().map(Vec::as_slice))
    };
    let agents = array("agentIds")?;
    let terminals = array("terminalIds")?;
    if agents.len() + terminals.len() > MAX_ITEMS {
        return None;
    }
    Some(Batch {
        agents: agents
            .iter()
            .map(|id| valid_id(id, 128))
            .collect::<Option<_>>()?,
        terminals: terminals
            .iter()
            .map(|id| valid_id(id, 128))
            .collect::<Option<_>>()?,
    })
}

fn error(id: &Value, code: &str, message: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":id, "requestType":REQUEST, "code":code, "error":message,
        }),
    )
}

pub(super) fn refused(m: &Value, bytes: usize) -> Value {
    let id = valid_id(&m["requestId"], 512).map_or(&Value::Null, |_| &m["requestId"]);
    if bytes > MAX_BYTES {
        error(id, "invalid_request", "Invalid batch close request.")
    } else {
        error(
            id,
            "busy",
            "Another batch is closing. Check the open items before retrying.",
        )
    }
}

pub(super) fn denied(id: &Value) -> Value {
    error(
        id,
        "access_denied",
        "Batch close is unavailable for this session.",
    )
}

fn allowed(h: &Host, actor: &Principal, lease: Option<&Lease>) -> bool {
    !*h.stop.borrow()
        && lease.is_none_or(|lease| matches!(lease.has_changed(), Ok(false)))
        && actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
        && actor
            .check(h.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

pub(super) async fn reply(
    h: &Arc<Host>,
    actor: &Principal,
    lease: Option<&password::Lease>,
    m: &Value,
    bytes: usize,
) -> Value {
    let id = if valid_id(&m["requestId"], 512).is_some() {
        &m["requestId"]
    } else {
        &Value::Null
    };
    if !allowed(h, actor, lease) {
        return denied(id);
    }
    let Some(batch) = parse(m, bytes) else {
        return error(id, "invalid_request", "Invalid batch close request.");
    };

    let mut agents = Vec::with_capacity(batch.agents.len());
    let mut archived = HashMap::<&str, Option<String>>::new();
    for agent in batch.agents {
        let receipt = if let Some(cached) = archived.get(agent) {
            cached
        } else {
            let result = if allowed(h, actor, lease) {
                h.archive_agent_scoped(actor, agent.to_owned(), lease)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            archived.entry(agent).or_insert(result)
        };
        if let Some(archived_at) = receipt {
            agents.push(json!({"agentId":agent, "archivedAt":archived_at}));
        }
    }

    let mut terminals = Vec::with_capacity(batch.terminals.len());
    let mut closed = HashMap::new();
    let inventory = if !batch.terminals.is_empty() && allowed(h, actor, lease) {
        tokio::time::timeout(WORKER_READ_TIMEOUT, terminal_inventory(h))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    for terminal in batch.terminals {
        let success = if let Some(&cached) = closed.get(terminal) {
            cached
        } else {
            let result = if let Some((client, rows)) = &inventory
                && let Some(info) = rows
                    .iter()
                    .find(|row| row.id == terminal && row.exit_code.is_none())
            {
                close_terminal(h, actor, lease, client, info).await
            } else {
                false
            };
            closed.insert(terminal, result);
            result
        };
        terminals.push(json!({"terminalId":terminal, "success":success}));
    }

    session_frame(
        "close_items_response",
        json!({"requestId":id,"agents":agents,"terminals":terminals}),
    )
}

async fn terminal_inventory(h: &Host) -> Option<(TerminalClient, Vec<TerminalInfo>)> {
    // Batch close must not spawn or replace a terminal worker.
    let client = h.existing_worker().await.ok().flatten()?;
    let rows = client.list().await.ok()?;
    Some((client, rows))
}

fn terminal_workspace(info: Option<String>, cached: Option<String>) -> Option<String> {
    match (info, cached) {
        (Some(info), Some(cached)) if info != cached => None,
        (info, cached) => info.or(cached),
    }
}

async fn close_terminal(
    h: &Host,
    actor: &Principal,
    lease: Option<&Lease>,
    client: &TerminalClient,
    info: &TerminalInfo,
) -> bool {
    if !allowed(h, actor, lease) {
        return false;
    }
    let (cached_workspace, _) = h.terminals.metadata(&info.id);
    let Some(workspace) = terminal_workspace(info.workspace.clone(), cached_workspace) else {
        return false;
    };
    let Ok(workspace) = h.db.call(move |db| db.workspace(&workspace)).await else {
        return false;
    };
    if workspace.archived || !info.cwd.starts_with(Path::new(&workspace.cwd)) {
        return false;
    }
    let target =
        json!({"id":info.id,"terminalId":info.id,"workspaceId":workspace.id,"cwd":info.cwd});
    if !allowed(h, actor, lease)
        || ["kill_terminal_request", "terminal.close"]
            .into_iter()
            .any(|method| actor.check(h.policy.as_ref(), method, &target).is_err())
        || lease.is_some_and(|lease| !matches!(lease.has_changed(), Ok(false)))
    {
        return false;
    }
    // An unconfirmed worker response must not be retried against a possibly changed state.
    matches!(
        tokio::time::timeout(WORKER_READ_TIMEOUT, client.close(&info.id)).await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_bounded_selection_and_never_accepts_client_scope() {
        let mut input = json!({"type":REQUEST,"requestId":"r","agentIds":["a","b","a"]});
        let selection = parse(&input, 100).unwrap();
        assert_eq!(selection.agents, ["a", "b", "a"]);
        assert!(selection.terminals.is_empty());
        assert!(parse(&input, MAX_BYTES + 1).is_none());
        input["workspaceId"] = json!("untrusted");
        assert!(parse(&input, 100).is_none());
        input.as_object_mut().unwrap().remove("workspaceId");
        input["terminalIds"] = json!(vec!["t"; MAX_ITEMS]);
        assert!(parse(&input, 100).is_none());
        input["terminalIds"] = json!(["t", null]);
        assert!(parse(&input, 100).is_none());
        input["terminalIds"] = json!(["\n"]);
        assert!(parse(&input, 100).is_none());
        assert_eq!(
            terminal_workspace(Some("w".into()), Some("w".into())).as_deref(),
            Some("w")
        );
        assert!(terminal_workspace(Some("w".into()), Some("other".into())).is_none());
        assert!(terminal_workspace(None, None).is_none());
    }
}
