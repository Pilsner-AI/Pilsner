//! A bounded newline-delimited JSON-RPC server on standard I/O.
mod actions;
mod activity;
mod create;
mod providers;
mod schedules;
mod scripts;
mod terminals;
mod tools;
mod workspace_actions;
mod workspaces;

use anyhow::Result;
use clap::Parser;
use pilsner_automation::local_cli::{LocalCli, default_home};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    time::Duration,
};
use uuid::Uuid;

const MAX_FRAME: usize = 128 * 1024;
const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Parser)]
#[command(
    version,
    about = "Expose local Pilsner operations over MCP standard I/O"
)]
struct Options {
    #[arg(long, env = "PILSNER_HOME")]
    home: Option<PathBuf>,
    #[arg(long, env = "PILSNER_CLI", default_value = "pilsner")]
    cli: PathBuf,
    #[arg(long, env = "PILSNER_WORKSPACE_ID")]
    workspace_id: Option<String>,
    #[arg(long, env = "PILSNER_AGENT_ID")]
    agent_id: Option<String>,
}

struct Server {
    initialized: bool,
    structured: bool,
    workspace_id: Option<String>,
    agent_id: Option<String>,
    cli: LocalCli,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = Options::parse();
    let home = options.home.map_or_else(default_home, Ok)?;
    let mut server = Server {
        initialized: false,
        structured: false,
        workspace_id: options.workspace_id,
        agent_id: options.agent_id,
        cli: LocalCli::new(options.cli, home, Duration::from_secs(10))?,
    };
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut line = Vec::new();
    loop {
        let oversized = match read_frame(&mut input, &mut line)? {
            Frame::End => return Ok(()),
            Frame::Complete => false,
            Frame::Oversized => true,
        };
        let result = if oversized {
            Some(error(Value::Null, -32600, "request exceeds 128 KiB"))
        } else {
            match serde_json::from_slice::<Value>(&line) {
                Ok(request) => server.handle(request).await,
                Err(_) => Some(error(Value::Null, -32700, "invalid JSON")),
            }
        };
        if let Some(result) = result {
            serde_json::to_writer(&mut output, &result)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        // No amount of additional input can make an oversized frame valid.
        if oversized {
            return Ok(());
        }
    }
}

enum Frame {
    End,
    Complete,
    Oversized,
}

fn read_frame(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<Frame> {
    line.clear();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(if line.is_empty() {
                Frame::End
            } else {
                Frame::Complete
            });
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let size = newline.unwrap_or(available.len());
        if line.len() + size > MAX_FRAME {
            return Ok(Frame::Oversized);
        }
        line.extend_from_slice(&available[..size]);
        input.consume(size + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Frame::Complete);
        }
    }
}

impl Server {
    async fn handle(&mut self, request: Value) -> Option<Value> {
        let method = request["method"].as_str();
        let Some(method) = method.filter(|_| request["jsonrpc"] == "2.0") else {
            return Some(error(Value::Null, -32600, "invalid JSON-RPC request"));
        };
        let id = request.get("id")?;
        if !(id.is_string() || id.as_i64().is_some() || id.as_u64().is_some()) {
            return Some(error(Value::Null, -32600, "invalid request ID"));
        }
        let params = &request["params"];
        let result = match method {
            "initialize" if !self.initialized => {
                let Some(version) = params["protocolVersion"].as_str() else {
                    return Some(error(id.clone(), -32602, "protocolVersion is required"));
                };
                if !params["capabilities"].is_object()
                    || !params["clientInfo"]["name"].is_string()
                    || !params["clientInfo"]["version"].is_string()
                {
                    return Some(error(
                        id.clone(),
                        -32602,
                        "capabilities and clientInfo are required",
                    ));
                }
                let version = if PROTOCOLS.contains(&version) {
                    version
                } else {
                    PROTOCOLS[0]
                };
                self.initialized = true;
                self.structured = version >= "2025-06-18";
                json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"pilsner","version":env!("CARGO_PKG_VERSION")}})
            }
            "initialize" => return Some(error(id.clone(), -32600, "server already initialized")),
            "ping" => json!({}),
            _ if !self.initialized => {
                return Some(error(
                    id.clone(),
                    -32002,
                    "initialize the MCP session first",
                ));
            }
            "tools/list" => tools::definitions(),
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return Some(error(id.clone(), -32602, "tool name is required"));
                };
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let script_tool = scripts::handles(name);
                let provider_tool = providers::handles(name);
                let activity_tool = activity::handles(name);
                let schedule_tool = schedules::handles(name);
                let terminal_tool = terminals::handles(name);
                let create_tool = create::handles(name);
                let action_tool = actions::handles(name);
                let workspace_action = workspace_actions::handles(name);
                let modern = script_tool
                    || create_tool
                    || terminal_tool
                    || action_tool
                    || workspace_action
                    || provider_tool
                    || activity_tool
                    || schedule_tool
                    || (tools::workspace_tool(name)
                        && !(matches!(name, "list_workspaces" | "list_agents")
                            && args.get("archived").is_some()));
                let prepared = if script_tool {
                    scripts::prepare(name, args)
                } else if provider_tool {
                    providers::prepare(name, args)
                } else if activity_tool {
                    activity::prepare(name, args)
                } else if schedule_tool {
                    schedules::prepare(name, args)
                } else if action_tool {
                    actions::prepare(
                        name,
                        args,
                        self.workspace_id.as_deref(),
                        self.agent_id.as_deref(),
                    )
                } else if terminal_tool {
                    terminals::prepare(
                        name,
                        args,
                        self.workspace_id.as_deref(),
                        self.agent_id.as_deref(),
                    )
                } else if create_tool {
                    create::prepare(args, self.workspace_id.as_deref(), self.agent_id.as_deref())
                } else if workspace_action {
                    workspace_actions::prepare(
                        name,
                        args,
                        self.workspace_id.as_deref(),
                        self.agent_id.as_deref(),
                    )
                } else if modern {
                    workspaces::prepare(name, args)
                } else {
                    tools::prepare(name, args)
                };
                let (rpc, mut args) = match prepared {
                    Ok(request) => request,
                    Err(msg) => return Some(error(id.clone(), -32602, msg)),
                };
                if matches!(rpc, "workspace.inspect" | "workspace.update")
                    && args.get("workspaceId").is_none()
                {
                    let Some(workspace) = self.workspace_id.as_deref().filter(|id| {
                        !id.trim().is_empty() && id.len() <= 256 && !id.contains('\0')
                    }) else {
                        return Some(error(
                            id.clone(),
                            -32602,
                            "workspaceId is required without a launch workspace",
                        ));
                    };
                    args["workspaceId"] = json!(workspace);
                }
                if rpc == "agent.update"
                    && args.get("settings").is_some()
                    && let Some(caller) = &self.agent_id
                {
                    args["callerAgentId"] = json!(caller);
                }
                if (rpc == "provider.tools.inspect" || activity_tool)
                    && let Some(workspace) = self.workspace_id.as_deref()
                {
                    if workspace.trim().is_empty()
                        || workspace.len() > 256
                        || workspace.contains('\0')
                    {
                        return Some(error(id.clone(), -32602, "invalid launch workspace"));
                    }
                    args["workspaceId"] = json!(workspace);
                }
                let mode = (name == "set_agent_mode").then(|| args["settings"]["modeId"].clone());
                if rpc == "schedule.tools.create" {
                    if let Some(workspace) = &self.workspace_id {
                        args["workspaceId"] = json!(workspace);
                    }
                    if let Some(agent) = &self.agent_id {
                        args["callerAgentId"] = json!(agent);
                    }
                }
                let key = format!("mcp-{}", Uuid::new_v4().simple());
                let reply = self.cli.request(rpc, &args, &key).await.and_then(|result| {
                    if script_tool {
                        scripts::project(rpc, result).map_err(anyhow::Error::msg)
                    } else {
                        Ok(result)
                    }
                });
                match reply {
                    Ok(mut result) => {
                        if let Some(mode) = mode {
                            result = json!({"success":true,"newMode":mode});
                        }
                        if name == "rename_workspace" {
                            result = json!({"success":true,"workspaceId":result["workspaceId"],"title":result["title"]});
                        }
                        let mut value = json!({"content":[{"type":"text","text":result.to_string()}],"isError":false});
                        // Structured content was added in MCP 2025-06-18.
                        if self.structured {
                            value["structuredContent"] = if modern {
                                result
                            } else {
                                json!({"result":result})
                            };
                        }
                        value
                    }
                    Err(err) => {
                        json!({"content":[{"type":"text","text":err.to_string()}],"isError":true})
                    }
                }
            }
            _ => return Some(error(id.clone(), -32601, "method not found")),
        };
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
