//! A bounded newline-delimited JSON-RPC server on standard I/O.
mod actions;
mod activity;
mod call;
mod change_request_watches;
mod create;
mod hosts;
mod permissions;
mod providers;
mod schedules;
mod scripts;
mod swarm_parent;
mod terminals;
mod tools;
mod voice;
mod workspace_actions;
mod workspaces;

use anyhow::Result;
use clap::Parser;
use pilsner_automation::local_cli::{LocalCli, default_home};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    time::Duration,
};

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
    /// Enable speak in a workspace- and agent-scoped tool session.
    #[arg(long, env = "PILSNER_VOICE_TOOLS")]
    voice_tools: bool,
    #[arg(long)]
    disable_orchestration: bool,
    #[arg(long)]
    disable_schedules: bool,
    #[arg(long)]
    disable_change_requests: bool,
    #[arg(long, hide = true)]
    disable_provider_catalog: bool,
    #[arg(long, hide = true)]
    disable_tool: Vec<String>,
}

struct Server {
    initialized: bool,
    structured: bool,
    workspace_id: Option<String>,
    agent_id: Option<String>,
    cli: LocalCli,
    delegation_token: Option<String>,
    speech: Option<LocalCli>,
    disabled: Disabled,
}

struct Disabled {
    orchestration: bool,
    schedules: bool,
    change_requests: bool,
    provider_catalog: bool,
    tool_names: HashSet<String>,
}

impl Disabled {
    fn allows(&self, name: &str) -> bool {
        if name != "speak" && (self.provider_catalog || self.tool_names.contains(name)) {
            return false;
        }
        if schedules::handles(name) {
            !self.schedules
        } else if change_request_watches::handles(name) {
            !self.change_requests
        } else {
            !self.orchestration
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = Options::parse();
    let home = options.home.map_or_else(default_home, Ok)?;
    let mut server = Server {
        speech: (options.voice_tools
            && !options.disable_orchestration
            && options.workspace_id.is_some()
            && options.agent_id.is_some())
        .then(|| LocalCli::new(options.cli.clone(), &home, Duration::from_secs(330)))
        .transpose()?,
        initialized: false,
        structured: false,
        workspace_id: options.workspace_id,
        agent_id: options.agent_id,
        cli: LocalCli::for_host(options.cli, home)?,
        delegation_token: std::env::var("PILSNER_CHILD_DELEGATION_TOKEN")
            .ok()
            .filter(|value| value.len() == 64),
        disabled: Disabled {
            orchestration: options.disable_orchestration,
            schedules: options.disable_schedules,
            change_requests: options.disable_change_requests,
            provider_catalog: options.disable_provider_catalog,
            tool_names: options.disable_tool.into_iter().collect(),
        },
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
                Ok(request) => server.handle(request, &mut output).await,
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
    async fn handle(&mut self, request: Value, output: &mut impl Write) -> Option<Value> {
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
            "tools/list" => {
                let mut listing =
                    tools::definitions(self.agent_id.is_some() && self.workspace_id.is_some());
                listing["tools"].as_array_mut()?.retain(|tool| {
                    tool["name"]
                        .as_str()
                        .is_some_and(|name| self.disabled.allows(name))
                });
                if self.delegation_token.is_some()
                    && self.agent_id.is_some()
                    && self.workspace_id.is_some()
                {
                    listing["tools"].as_array_mut()?.extend(
                        swarm_parent::definitions().into_iter().filter(|tool| {
                            tool["name"]
                                .as_str()
                                .is_some_and(|name| self.disabled.allows(name))
                        }),
                    );
                }
                if self.speech.is_some() {
                    listing["tools"].as_array_mut()?.push(voice::definition());
                }
                listing
            }
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return Some(error(id.clone(), -32602, "tool name is required"));
                };
                if !self.disabled.allows(name)
                    || (swarm_parent::handles(name) && self.delegation_token.is_none())
                {
                    return Some(error(id.clone(), -32602, "tool is disabled"));
                }
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if name == "speak" {
                    return Some(
                        match self
                            .speak(&args, &params["_meta"]["progressToken"], output)
                            .await
                        {
                            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                            Err(message) => error(id.clone(), -32602, message),
                        },
                    );
                }
                let mut call = match call::Call::prepare(
                    name,
                    args,
                    self.workspace_id.as_deref(),
                    self.agent_id.as_deref(),
                ) {
                    Ok(call) => call,
                    Err(msg) => return Some(error(id.clone(), -32602, msg)),
                };
                if (call.method == "mcp.agent.create" || swarm_parent::handles(name))
                    && let Some(token) = &self.delegation_token
                {
                    call.args["delegationToken"] = json!(token);
                }
                let reply = self
                    .cli
                    .request_private(call.method, &call.args, &call.key)
                    .await
                    .and_then(|result| call.render(result, self.structured));
                match reply {
                    Ok(value) => value,
                    Err(_) if call.method == "mcp.host.queue" => json!({
                        "content":[{"type":"text","text":"Queue admission could not be confirmed. Check the paired agent. Retry only with the same request, key and pairing."}],
                        "isError":true
                    }),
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
