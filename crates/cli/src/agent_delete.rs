//! Permanently remove inactive agents through the local owner connection.
use crate::{
    Cli, connect_local,
    directory::request,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

fn require_owner(cli: &Cli) -> Result<()> {
    if cli.host.is_some()
        || Scope::from_env().map_or(true, |scope| scope.is_bound())
        || std::env::var_os("PILSNER_AGENT_SERVER_ID").is_some()
    {
        return Err(delete_error(
            cli.output(),
            "AGENT_DELETE_LOCAL_OWNER_REQUIRED",
            "Agent deletion requires a direct local owner; run outside an agent launch context without --host.",
        ));
    }
    Ok(())
}

async fn connect_owner(home: &Path, output: Output) -> Result<Client> {
    let client = connect_local(home, true).await.map_err(|_| {
        delete_error(
            output,
            "DAEMON_NOT_RUNNING",
            "Could not connect to the local loopback Pilsner daemon.",
        )
    })?;
    if client.info["features"]["pilsnerAgentDelete"] != true {
        return Err(delete_error(
            output,
            "AGENT_DELETE_UNAVAILABLE",
            "The local daemon does not support agent deletion.",
        ));
    }
    Ok(client)
}

const BULK_LIMIT: usize = 100;
const PLAN_LIMIT: u64 = 8192;
const RETRY_HINT: &str =
    "Reuse the same confirmation token to retry these IDs; agents created later are not included.";

#[derive(Args)]
#[group(required = true, multiple = false)]
pub(super) struct Delete {
    /// Agent ID or unique prefix.
    #[arg(value_name = "ID_OR_PREFIX")]
    id: Option<String>,
    /// Preview all visible agents, including archived and background agents.
    #[arg(long)]
    all: bool,
    /// Preview agents in this directory and its descendants.
    #[arg(long, value_name = "PATH")]
    cwd: Option<PathBuf>,
    /// Permanently delete the exact agents in a saved preview (or retry it).
    #[arg(long, value_name = "TOKEN")]
    confirm: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Plan {
    server_id: String,
    agent_ids: Vec<String>,
}

pub(super) async fn command(home: &Path, cli: &Cli, options: Delete) -> Result<()> {
    if let Some(id) = options.id {
        return execute(home, cli, &id).await;
    }
    let output = cli.output();
    require_owner(cli)?;
    if cli.key.is_some() {
        return Err(delete_error(
            output,
            "INVALID_DELETE_KEY",
            "Use the bulk confirmation token instead of --key.",
        ));
    }
    let mut client = connect_owner(home, output).await?;
    let server_id = client.info["serverId"]
        .as_str()
        .filter(|id| valid_id(id, 128))
        .ok_or_else(|| {
            delete_error(
                output,
                "INVALID_DELETE_HOST",
                "The local daemon returned an invalid identity.",
            )
        })?
        .to_owned();
    if let Some(token) = options.confirm {
        return confirm(home, cli, &mut client, &server_id, &token).await;
    }
    let cwd = options
        .cwd
        .as_deref()
        .map(normalize_directory)
        .transpose()
        .map_err(|_| {
            delete_error(
                output,
                "INVALID_DELETE_DIRECTORY",
                "Supply an unambiguous UTF-8 directory path.",
            )
        })?;
    preview(home, cli, &mut client, server_id, cwd).await
}

fn normalize_directory(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty());
    let path = std::path::absolute(path)?;
    let text = path.to_str().context("invalid path")?;
    ensure!(text.trim() == text && !text.chars().any(char::is_control));
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(part),
        }
    }
    Ok(normalized)
}

async fn preview(
    home: &Path,
    cli: &Cli,
    client: &mut Client,
    server_id: String,
    cwd: Option<PathBuf>,
) -> Result<()> {
    let output = cli.output();
    let mut query = json!({
        "type": "fetch_agents_request",
        "filter": {"includeArchived": true, "includeBackground": true},
        "sort": [{"key":"created_at","direction":"asc"}],
        "page": {"limit": BULK_LIMIT + 1},
    });
    if let Some(path) = &cwd {
        query["filter"]["cwd"] = json!(path);
    }
    // One bounded host snapshot avoids a directory changing during pagination.
    let page = request(
        client,
        Instant::now() + Duration::from_secs(15),
        query,
        "fetch_agents_response",
    )
    .await
    .map_err(|_| {
        delete_error(
            output,
            "DELETE_PREVIEW_FAILED",
            "Could not preview agent deletion.",
        )
    })?;
    let malformed = || {
        delete_error(
            output,
            "INVALID_DELETE_PREVIEW",
            "The local daemon did not return a valid agent selection.",
        )
    };
    let rows = page["entries"].as_array().ok_or_else(malformed)?;
    let more = page["pageInfo"]["hasMore"]
        .as_bool()
        .ok_or_else(malformed)?;
    if more || rows.len() > BULK_LIMIT {
        return Err(delete_error(
            output,
            "DELETE_SELECTION_TOO_LARGE",
            "Bulk deletion is limited to 100 agents. Select a narrower directory or delete individual agents.",
        ));
    }
    if !page["pageInfo"]["nextCursor"].is_null() {
        return Err(malformed());
    }
    let mut targets = Vec::with_capacity(rows.len());
    let mut ids = BTreeSet::new();
    for row in rows {
        let agent = &row["agent"];
        let id = agent["id"]
            .as_str()
            .filter(|id| full_id(id))
            .ok_or_else(malformed)?;
        if !ids.insert(id.to_owned())
            || cwd.as_ref().is_some_and(|path| {
                !agent["cwd"]
                    .as_str()
                    .is_some_and(|p| Path::new(p).starts_with(path))
            })
        {
            return Err(malformed());
        }
        targets.push(json!({
            "id": id, "title": agent["title"].as_str().unwrap_or(""),
            "status": agent["status"].as_str().unwrap_or("unknown"),
        }));
    }
    let count = ids.len();
    let confirmation = if count == 0 {
        None
    } else {
        let token = Uuid::new_v4().to_string();
        let plan = Plan {
            server_id,
            agent_ids: ids.into_iter().collect(),
        };
        save_plan(home, &token, &plan).map_err(|_| {
            delete_error(
                output,
                "DELETE_PREVIEW_SAVE_FAILED",
                "Could not save the deletion preview. Nothing was deleted.",
            )
        })?;
        Some(token)
    };

    if cli.quiet {
        if let Some(token) = &confirmation {
            println!("{token}");
        }
    } else if matches!(output, Output::Table) {
        if let Some(token) = &confirmation {
            println!("ID  STATUS  TITLE");
            for row in &targets {
                println!(
                    "{}  {:?}  {:?}",
                    row["id"].as_str().unwrap_or(""),
                    row["status"].as_str().unwrap_or(""),
                    row["title"].as_str().unwrap_or("")
                );
            }
            println!(
                "\nReview these {count} agents before permanently deleting them. Using the same Pilsner home, run:\n  pilsner agent delete --confirm {token}\n{RETRY_HINT}"
            );
        } else {
            println!("No agents match this selection. Nothing was deleted.");
        }
    } else {
        println!(
            "{}",
            structured(
                output,
                &json!({"selectedCount":count,"agents":targets,"confirmation":confirmation})
            )
        );
    }
    Ok(())
}

fn full_id(id: &str) -> bool {
    let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    id.strip_prefix("agt_")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(lower_hex))
        || Uuid::parse_str(id).is_ok_and(|uuid| id == uuid.hyphenated().to_string())
}

fn plan_path(home: &Path, token: &str) -> PathBuf {
    home.join("data").join(format!("agent-delete-{token}.json"))
}

fn save_plan(home: &Path, token: &str, plan: &Plan) -> Result<()> {
    let directory = home.join("data");
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(&mut file, plan)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(plan_path(home, token))?;
    #[cfg(unix)]
    fs::File::open(&directory)?.sync_all()?;
    Ok(())
}

fn load_plan(home: &Path, token: &str) -> Result<Plan> {
    let uuid = Uuid::parse_str(token)?;
    ensure!(uuid.get_version_num() == 4 && token == uuid.hyphenated().to_string());
    let path = plan_path(home, token);
    ensure!(fs::symlink_metadata(&path)?.is_file());
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file() && metadata.len() <= PLAN_LIMIT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.mode() & 0o777 == 0o600 && metadata.nlink() == 1);
    }
    let mut bytes = Vec::new();
    file.take(PLAN_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= PLAN_LIMIT);
    let plan: Plan = serde_json::from_slice(&bytes)?;
    ensure!(
        (1..=BULK_LIMIT).contains(&plan.agent_ids.len())
            && plan.agent_ids.iter().all(|id| full_id(id))
            && plan.agent_ids.windows(2).all(|pair| pair[0] < pair[1]),
        "invalid deletion plan"
    );
    Ok(plan)
}

async fn confirm(
    home: &Path,
    cli: &Cli,
    client: &mut Client,
    server_id: &str,
    token: &str,
) -> Result<()> {
    let output = cli.output();
    let plan = load_plan(home, token).map_err(|_| {
        delete_error(
            output,
            "INVALID_DELETE_CONFIRMATION",
            "Use a confirmation token from a bulk preview in this Pilsner home.",
        )
    })?;
    if plan.server_id != server_id {
        return Err(delete_error(
            output,
            "DELETE_HOST_CHANGED",
            "This confirmation belongs to a different Pilsner host.",
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut deleted = Vec::new();
    let mut failures = Vec::new();
    for id in &plan.agent_ids {
        let code = if Instant::now() >= deadline {
            "DELETE_NOT_ATTEMPTED"
        } else {
            // The graphical request accepts only an exact ID and stores the
            // same keyed receipt as the single-agent CLI.
            let key = format!("agent-delete-bulk:{token}:{id}");
            let result = request(
                client,
                deadline,
                json!({
                    "type":"delete_agent_request", "agentId":id, "idempotencyKey":key,
                }),
                "agent_deleted",
            )
            .await;
            match result {
                Ok(reply) if reply["agentId"] == *id => {
                    deleted.push(id.as_str());
                    continue;
                }
                Ok(_) => "INVALID_DELETE_RECEIPT",
                Err(_) => "DELETE_AGENT_FAILED",
            }
        };
        failures.push(json!({"id":id,"code":code}));
    }
    if failures.is_empty() {
        println!("{}", render_ids(output, cli.quiet, &deleted));
        return Ok(());
    }
    let message = format!(
        "Confirmed {} of {} deletions. Check active work and dependencies. {RETRY_HINT}",
        deleted.len(),
        plan.agent_ids.len()
    );
    if matches!(output, Output::Table) {
        let mut report = message;
        for id in &deleted {
            report.push_str(&format!("\nCONFIRMED {id}"));
        }
        for row in &failures {
            report.push_str(&format!(
                "\n{} {}",
                row["code"].as_str().unwrap_or(""),
                row["id"].as_str().unwrap_or("")
            ));
        }
        return Err(RenderedError(report).into());
    }
    Err(RenderedError(structured(
        output,
        &json!({
            "error":{"code":"BULK_DELETE_INCOMPLETE","message":message},
            "deletedCount":deleted.len(),"agentIds":deleted,"failures":failures,
        }),
    ))
    .into())
}

fn render_ids(output: Output, quiet: bool, ids: &[&str]) -> String {
    if quiet {
        ids.join("\n")
    } else if matches!(output, Output::Table) {
        format!("DELETED\n{}", ids.len())
    } else {
        structured(output, &json!({"deletedCount":ids.len(),"agentIds":ids}))
    }
}

pub(super) fn rpc_selector(args: &Value) -> Result<&str> {
    ensure!(
        args.as_object().is_some_and(|fields| fields.len() == 1),
        "agent.delete requires exactly one id"
    );
    args["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("agent.delete requires an id"))
}

pub(super) async fn execute(home: &Path, cli: &Cli, id: &str) -> Result<()> {
    let output = cli.output();
    let failure = |code, message| delete_error(output, code, message);
    require_owner(cli)?;
    if !valid_id(id, 256) {
        return Err(failure(
            "INVALID_AGENT_ID",
            "Supply one agent ID or unique prefix.",
        ));
    }
    let key = cli
        .key
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if !valid_id(&key, 256) {
        return Err(failure(
            "INVALID_DELETE_KEY",
            "Supply a valid operation key.",
        ));
    }
    let mut client = connect_owner(home, output).await?;
    let reply = client.request_keyed("agent.delete", json!({"id":id}), &key).await
        .map_err(|error| match error.to_string().as_str() {
            "agent ID prefix is ambiguous" => failure("AMBIGUOUS_AGENT_ID", "Agent ID prefix is ambiguous. Supply a longer ID."),
            "conflicting deletion key" => failure("DELETE_KEY_CONFLICT","The deletion key was used for another selection."),
            "agent not found" => failure("AGENT_NOT_FOUND","No agent matches that ID or prefix."),
            "remove any schedules or heartbeats targeting this agent first" => failure("AGENT_HAS_AUTOMATION", "Check schedules and heartbeats targeting this agent before deleting it."),
            _ => failure("DELETE_AGENT_FAILED", "The local daemon did not confirm deletion. Check for active or dependent work. Retry with the original operation key."),
        })?;
    let canonical = receipt_id(&reply, id).ok_or_else(|| {
        failure(
            "INVALID_DELETE_RECEIPT",
            "The local daemon returned an invalid agent deletion receipt.",
        )
    })?;
    println!("{}", render(output, cli.quiet, canonical));
    Ok(())
}

fn receipt_id<'a>(reply: &'a Value, selector: &str) -> Option<&'a str> {
    if reply.as_object()?.len() != 2 || reply["deletedCount"].as_u64() != Some(1) {
        return None;
    }
    let [id] = reply["agentIds"].as_array()?.as_slice() else {
        return None;
    };
    id.as_str()
        .filter(|id| valid_id(id, 256) && id.starts_with(selector))
}

fn render(output: Output, quiet: bool, id: &str) -> String {
    render_ids(output, quiet, &[id])
}

fn delete_error(output: Output, code: &str, message: &str) -> anyhow::Error {
    match output {
        Output::Table => anyhow::anyhow!(message.to_owned()),
        _ => RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":message}}),
        ))
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_plan_requires_bounded_distinct_full_ids() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("data"))?;
        let test_plan = |agent_ids| -> Result<bool> {
            let token = Uuid::new_v4().to_string();
            let plan = Plan {
                server_id: "srv_fixture".into(),
                agent_ids,
            };
            save_plan(home.path(), &token, &plan)?;
            Ok(load_plan(home.path(), &token).is_ok())
        };
        let ids = (0..=BULK_LIMIT).map(|n| format!("agt_{n:032x}"));
        assert!(test_plan(ids.clone().take(BULK_LIMIT).collect())?);
        assert!(!test_plan(ids.collect())?);
        assert!(!test_plan(vec!["agt_0123".into()])?);
        assert!(!test_plan(vec![
            "agt_00000000000000000000000000000001"
                .into();
            2
        ])?);
        Ok(())
    }

    #[test]
    fn requires_one_matching_canonical_id() {
        assert_eq!(
            receipt_id(
                &json!({"deletedCount":1,"agentIds":["agt_alpha"]}),
                "agt_al"
            ),
            Some("agt_alpha")
        );
        for reply in [
            json!({"deletedCount":2,"agentIds":["agt_alpha"]}),
            json!({"deletedCount":"1","agentIds":["agt_alpha"]}),
            json!({"deletedCount":1,"agentIds":["agt_else"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha","agt_beta"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha\n"]}),
            json!({"deletedCount":1,"agentIds":["agt_alpha"],"extra":true}),
        ] {
            assert!(receipt_id(&reply, "agt_al").is_none(), "{reply}");
        }
    }

    #[test]
    fn receipt_formats_match_the_delete_contract() {
        assert_eq!(render(Output::Table, false, "agt_alpha"), "DELETED\n1");
        assert_eq!(render(Output::Json, true, "agt_alpha"), "agt_alpha");
        assert_eq!(
            serde_json::from_str::<Value>(&render(Output::Json, false, "agt_alpha")).unwrap(),
            json!({"deletedCount":1,"agentIds":["agt_alpha"]})
        );
        assert!(rpc_selector(&json!({"id":"agt_alpha","all":true})).is_err());
    }
}
