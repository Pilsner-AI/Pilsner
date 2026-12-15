//! Keep attachment local to its socket. Remote detach is parent-link management.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::Client;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

const LOOKUP_LIMIT: Duration = Duration::from_secs(5);

pub(super) async fn attach(home: &Path, host: Option<&str>, target: &str, raw: bool) -> Result<()> {
    let target = target.trim();
    ensure!(
        valid_id(target, 256),
        "a valid agent ID or prefix is required"
    );
    let scope = Scope::from_env()?;
    let mut client = crate::connect(home, host).await?;
    let result = async {
        scope.verify_host(&client.info, host.is_some())?;
        let id = if client.info["features"]["pilsnerScopedAgentLogs"] == true {
            scoped_id(&mut client, &scope, target, Instant::now() + LOOKUP_LIMIT).await?
        } else {
            ensure!(
                !scope.is_bound(),
                "Update the host to use scoped agent attach"
            );
            target.to_owned()
        };
        crate::stream::follow(&mut client, home, host, &id, raw).await
    };
    let result = tokio::select! {
        result = result => result,
        interrupted = tokio::signal::ctrl_c() => interrupted.map_err(Into::into),
    };
    let closed = client.close().await;
    if result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<io::Error>())
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
    {
        return Ok(());
    }
    result.and(closed)
}

pub(super) async fn detach(
    home: &Path,
    host: Option<&str>,
    target: &str,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let result = detach_remote(home, host, target).await;
    let id = result.map_err(|e| {
        if matches!(output, Output::Table) {
            e
        } else {
            let code = if e.is::<DetachNotFound>() {
                "AGENT_NOT_FOUND"
            } else {
                "DETACH_FAILED"
            };
            RenderedError(structured(
                output,
                &json!({"error":{"code":code,"message":e.to_string()}}),
            ))
            .into()
        }
    })?;
    if quiet {
        println!("{id}");
    } else if matches!(output, Output::Table) {
        println!("{id}  detached");
    } else {
        println!(
            "{}",
            structured(output, &json!({"agentId":id,"status":"detached"}))
        );
    }
    Ok(())
}

#[derive(Debug)]
struct DetachNotFound;

impl std::fmt::Display for DetachNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent not found.")
    }
}

impl std::error::Error for DetachNotFound {}

async fn detach_remote(home: &Path, host: Option<&str>, target: &str) -> Result<String> {
    let target = target.trim();
    ensure!(
        valid_id(target, 256),
        "a valid agent ID or prefix is required"
    );
    let scope = Scope::from_env()?;
    ensure!(
        !host.is_some_and(|host| host.starts_with("ssh://")),
        "Detach is unavailable over this SSH bridge. Press Ctrl+C to close an attached view."
    );
    let mut client = crate::connect(home, host).await?;
    let result = remove_parent(&mut client, &scope, target, host.is_some()).await;
    let _ = client.close().await;
    result
}

async fn remove_parent(
    client: &mut Client,
    scope: &Scope,
    target: &str,
    remote: bool,
) -> Result<String> {
    scope.verify_host(&client.info, remote)?;
    ensure!(
        client.info["features"]["agentDetach"] == true,
        "This host does not support removing agent parent links. Press Ctrl+C to close an attached view."
    );
    let deadline = Instant::now() + LOOKUP_LIMIT;
    let id = if scope.is_bound() {
        ensure!(
            client.info["features"]["pilsnerScopedAgentLogs"] == true,
            "Host cannot verify the launch workspace for agent detach"
        );
        scoped_id(client, scope, target, deadline).await?
    } else {
        let page = correlated(
            client,
            json!({"type":"fetch_agent_request","agentId":target}),
            "fetch_agent_response",
            deadline,
        )
        .await?;
        if page["agent"].is_null()
            && page["error"]
                .as_str()
                .is_none_or(|error| error.to_ascii_lowercase().contains("not found"))
        {
            return Err(DetachNotFound.into());
        }
        ensure!(
            page["error"].is_null(),
            "Could not resolve the agent to detach."
        );
        let agent = &page["agent"];
        let id = agent["id"]
            .as_str()
            .filter(|id| valid_id(id, 256))
            .context("Agent not found.")?;
        let full = target.len() == 36 && Uuid::parse_str(target).is_ok()
            || target
                .strip_prefix("agt_")
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        ensure!(
            id.eq_ignore_ascii_case(target)
                || (!full && (matches_prefix(id, target) || agent["title"] == target)),
            "Host returned an unrelated agent"
        );
        id.to_owned()
    };
    let response = correlated(
        client,
        json!({"type":"agent.detach.request","agentId":id}),
        "agent.detach.response",
        deadline,
    )
    .await?;
    ensure!(
        response["agentId"] == id,
        "Host returned an unrelated detach result"
    );
    ensure!(
        response["accepted"] == true && response["error"].is_null(),
        "Host refused to detach the agent."
    );
    Ok(id)
}

async fn scoped_id(
    client: &mut Client,
    scope: &Scope,
    target: &str,
    deadline: Instant,
) -> Result<String> {
    let result = timeout_at(
        deadline,
        client.request("agent.logs.resolve", scope.request(json!({"id":target}))),
    )
    .await
    .context("Agent lookup timed out")?
    .map_err(|error| {
        let text = error.to_string().to_ascii_lowercase();
        if text.contains("ambiguous") {
            anyhow::anyhow!("Agent ID prefix is ambiguous. Pass the full agent ID.")
        } else if text.contains("agent not found") || text.contains("unknown agent") {
            anyhow::anyhow!("Agent not found.")
        } else {
            anyhow::anyhow!("Host could not resolve the agent in the launch workspace.")
        }
    })?;
    Ok(result["id"]
        .as_str()
        .filter(|id| valid_id(id, 256) && matches_prefix(id, target))
        .context("Host returned an unrelated agent")?
        .to_owned())
}

fn matches_prefix(id: &str, target: &str) -> bool {
    id.get(..target.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(target))
}

async fn correlated(
    client: &mut Client,
    mut request: Value,
    expected: &str,
    deadline: Instant,
) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    request["requestId"] = json!(id);
    timeout_at(deadline, async {
        client.send_session(request).await?;
        loop {
            let mut frame = client.recv().await?;
            if frame["type"] != "session" {
                continue;
            }
            let message = &mut frame["message"];
            if message["payload"]["requestId"] != id {
                continue;
            }
            if message["type"] == expected {
                return Ok(message["payload"].take());
            }
            if matches!(message["type"].as_str(), Some("error" | "rpc_error")) {
                bail!("Host refused the agent request.");
            }
        }
    })
    .await
    .context("Agent request timed out")?
}
