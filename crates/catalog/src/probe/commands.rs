use super::{
    MAX_ENTRIES, ProbeKind, Rpc, acp_cleanup_reserve, close_acp, init_acp, init_codex, reap, spawn,
    supports_acp_close, text,
};
use crate::{Adapter, DiscoveryContext, Profile, SlashCommand, SlashCommandKind};
use anyhow::{Context, Result, ensure};
use pilsner_providers::AcpDialect;
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, time::Duration};
use tokio::time::{Instant, timeout_at};

const COMMAND_WAIT: Duration = Duration::from_secs(2);
const ACP_QUIET: Duration = Duration::from_millis(600);

pub(crate) async fn commands(
    profile: &Profile,
    program: &Path,
    context: &DiscoveryContext,
    deadline: Instant,
) -> Result<Vec<SlashCommand>> {
    let mut child = spawn(profile, program, context, deadline, ProbeKind::Commands).await?;
    let output = child
        .stdout
        .take()
        .context("Provider stdout could not be opened")?;
    let mut rpc = Rpc::open(&mut child, output)?;
    let result = match profile.adapter {
        Adapter::Codex => codex(&mut rpc, &context.cwd).await,
        Adapter::Acp => acp(&mut rpc, profile.acp_dialect, &context.cwd, deadline).await,
        Adapter::Pi | Adapter::Omp => pi(&mut rpc, profile.adapter).await,
        _ => unreachable!(),
    };
    // Cleanup is best effort and must not discard a successful inventory.
    reap(&mut child, rpc, profile.adapter == Adapter::Acp, deadline).await;
    let mut commands = result?;
    let mut names = HashSet::new();
    commands.retain(|item| names.insert(item.name.clone()));
    Ok(commands)
}

fn field(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= 4096 && !s.contains('\0'))
}

fn command(
    record: &Value,
    description: Option<&str>,
    hint: Option<&str>,
    kind: SlashCommandKind,
) -> Option<SlashCommand> {
    let name = text(record, "name")?;
    if name.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(SlashCommand {
        name: name.into(),
        description: description.unwrap_or_default().into(),
        argument_hint: hint.unwrap_or_default().into(),
        kind,
    })
}

async fn codex(rpc: &mut Rpc, cwd: &Path) -> Result<Vec<SlashCommand>> {
    init_codex(rpc).await?;
    let result = rpc.request(2, "skills/list", json!({"cwds":[cwd]})).await?;
    let data = result["data"]
        .as_array()
        .context("Codex skills list is malformed")?;
    let mut count = 0;
    let mut commands = Vec::new();
    for entry in data {
        let Some(skills) = entry["skills"].as_array() else {
            continue;
        };
        count += skills.len();
        ensure!(
            count <= MAX_ENTRIES,
            "Provider command inventory exceeded entry limit"
        );
        commands.extend(skills.iter().filter_map(|skill| {
            if skill["enabled"] == false || !skill["path"].is_string() {
                return None;
            }
            command(
                skill,
                field(&skill["description"])
                    .or_else(|| field(&skill["shortDescription"]))
                    .or(Some("Skill")),
                None,
                SlashCommandKind::Skill,
            )
        }));
    }
    Ok(commands)
}

async fn pi(rpc: &mut Rpc, adapter: Adapter) -> Result<Vec<SlashCommand>> {
    let request = if adapter == Adapter::Omp {
        "get_available_commands"
    } else {
        "get_commands"
    };
    let id = "pilsner-commands";
    rpc.send(json!({"type":request,"id":id})).await?;
    let response = rpc.reply(&json!(id)).await?;
    ensure!(
        response["type"] == "response"
            && response["success"] == true
            && response["command"] == request,
        "Invalid Pi/OMP command reply"
    );
    let data = command_list(&response["data"]["commands"])?;
    Ok(data
        .iter()
        .filter_map(|item| {
            let source = field(&item["source"]);
            command(
                item,
                field(&item["description"]).or(source),
                field(&item["input"]["hint"]),
                if source == Some("skill") {
                    SlashCommandKind::Skill
                } else {
                    SlashCommandKind::Command
                },
            )
        })
        .collect())
}

fn command_list(value: &Value) -> Result<&[Value]> {
    let items = value
        .as_array()
        .context("Provider command inventory is malformed")?;
    ensure!(
        items.len() <= MAX_ENTRIES,
        "Provider command inventory exceeded entry limit"
    );
    Ok(items)
}

fn acp_update(frame: &Value) -> Option<(&str, &Value)> {
    let params = &frame["params"];
    let update = &params["update"];
    if frame["method"] == "session/update" && update["sessionUpdate"] == "available_commands_update"
    {
        Some((text(params, "sessionId")?, &update["availableCommands"]))
    } else {
        None
    }
}

async fn acp(
    rpc: &mut Rpc,
    dialect: AcpDialect,
    cwd: &Path,
    deadline: Instant,
) -> Result<Vec<SlashCommand>> {
    let init = init_acp(rpc).await?;
    rpc.send(
        json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":cwd,"mcpServers":[]}}),
    )
    .await?;
    let mut early = Vec::new();
    // The RPC reader already bounds the total bytes and frames retained here.
    let response = rpc
        .reply_with_notifications(&json!(2), |frame| {
            if acp_update(&frame).is_some() {
                early.push(frame);
            }
        })
        .await?;
    let session_id = text(&response["result"], "sessionId")
        .context("ACP command probe returned no session ID")?;
    let result = acp_inventory(rpc, dialect, early, session_id, deadline).await;
    if supports_acp_close(&init) {
        close_acp(rpc, session_id, deadline).await;
    }
    result
}

async fn acp_inventory(
    rpc: &mut Rpc,
    dialect: AcpDialect,
    early: Vec<Value>,
    session_id: &str,
    deadline: Instant,
) -> Result<Vec<SlashCommand>> {
    let mut inventory = early
        .into_iter()
        .rfind(|frame| acp_update(frame).is_some_and(|(session, _)| session == session_id));
    let hard_stop = (Instant::now() + COMMAND_WAIT).min(deadline - acp_cleanup_reserve(deadline));
    let mut quiet_stop = (Instant::now() + ACP_QUIET).min(hard_stop);
    loop {
        let empty = inventory
            .as_ref()
            .map(|frame| {
                command_list(acp_update(frame).expect("matching command update").1)
                    .map(<[Value]>::is_empty)
            })
            .transpose()?;
        if empty == Some(true) && dialect == AcpDialect::Standard {
            break;
        }
        // Providers can publish complete replacement inventories as skills load.
        let stop = if empty == Some(false) {
            quiet_stop
        } else {
            hard_stop
        };
        if Instant::now() >= stop {
            break;
        }
        match timeout_at(stop, rpc.next_reply_or_notification()).await {
            Ok(Ok(Some(frame))) => {
                if let Some((_, list)) =
                    acp_update(&frame).filter(|(session, _)| *session == session_id)
                {
                    command_list(list)?;
                    inventory = Some(frame);
                    quiet_stop = (Instant::now() + ACP_QUIET).min(hard_stop);
                }
            }
            Ok(Ok(None)) | Err(_) => break,
            Ok(Err(error)) => return Err(error),
        }
    }
    let Some(frame) = inventory else {
        return Ok(Vec::new());
    };
    let (_, list) = acp_update(&frame).expect("matching command update");
    Ok(command_list(list)?
        .iter()
        .filter_map(|item| {
            command(
                item,
                field(&item["description"]),
                field(&item["input"]["hint"]),
                acp_kind(dialect, item["name"].as_str()?),
            )
        })
        .collect())
}

fn acp_kind(dialect: AcpDialect, name: &str) -> SlashCommandKind {
    // The pinned agy versions advertise commands and invocable skills together.
    if dialect == AcpDialect::Antigravity
        && !matches!(
            name,
            "goal"
                | "compact"
                | "schedule"
                | "browser"
                | "plan"
                | "grill-me"
                | "teamwork"
                | "learn"
                | "boost"
        )
    {
        SlashCommandKind::Skill
    } else {
        SlashCommandKind::Command
    }
}
