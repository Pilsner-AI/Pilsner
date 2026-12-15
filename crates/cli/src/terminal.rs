use anyhow::{Context, Result, bail, ensure};
use clap::{Subcommand, ValueEnum};
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum, Default)]
pub(crate) enum Output {
    #[default]
    Table,
    Json,
    Yaml,
}

#[derive(Subcommand)]
pub(crate) enum Terminal {
    /// List terminals in this directory or workspace.
    Ls {
        #[arg(long, conflicts_with_all = ["workspace", "cwd"])]
        all: bool,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// List terminal worker records (legacy).
    List,
    /// Open a shell in a workspace.
    Create {
        #[arg(long, conflicts_with_all = ["program", "command", "legacy"])]
        workspace: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, conflicts_with_all = ["program", "command", "legacy"])]
        name: Option<String>,
        #[arg(long)]
        program: Option<String>,
        #[arg(long)]
        command: Option<String>,
        #[arg(long)]
        legacy: bool,
    },
    /// Write literal text to an exact terminal ID (legacy).
    Input {
        id: String,
        text: String,
        #[arg(long)]
        enter: bool,
    },
    /// Send keys to a terminal selected by ID, ID prefix, or name.
    SendKeys {
        id: String,
        #[arg(required = true, num_args = 1..)]
        keys: Vec<String>,
        #[arg(short = 'l', long)]
        literal: bool,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, conflicts_with_all = ["workspace", "literal", "legacy"])]
        enter: bool,
        #[arg(long, conflicts_with_all = ["workspace", "literal"])]
        legacy: bool,
    },
    /// Capture lines from a terminal selected by ID, ID prefix, or name.
    Capture {
        id: String,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, allow_negative_numbers = true)]
        start: Option<i64>,
        #[arg(long, allow_negative_numbers = true)]
        end: Option<i64>,
        #[arg(short = 'S', long)]
        scrollback: bool,
        #[arg(long)]
        ansi: bool,
        #[arg(long, conflicts_with_all = ["workspace", "start", "end", "scrollback", "ansi"])]
        legacy: bool,
    },
    Resize {
        id: String,
        rows: u16,
        cols: u16,
    },
    /// Close an exact terminal ID (legacy).
    Close {
        id: String,
    },
    /// Kill a terminal selected by ID, ID prefix, or name.
    Kill {
        id: String,
        #[arg(long)]
        workspace: Option<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    name: String,
    cwd: String,
    workspace_id: String,
}

#[derive(Debug)]
pub(crate) struct RenderedError(pub(crate) String);

impl std::fmt::Display for RenderedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RenderedError {}

#[derive(Debug)]
struct LookupError(&'static str, String);

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for LookupError {}

pub(crate) fn render_error(error: anyhow::Error, output: Output, fallback: &str) -> anyhow::Error {
    if matches!(output, Output::Table) {
        return error;
    }
    let code = error
        .downcast_ref::<LookupError>()
        .map_or(fallback, |err| err.0);
    RenderedError(structured(
        output,
        &json!({"error":{"code":code,"message":error.to_string()}}),
    ))
    .into()
}

fn structured(output: Output, value: &Value) -> String {
    // JSON is also valid YAML 1.2 and keeps strings lossless, including escapes.
    match output {
        Output::Json => value.to_string(),
        Output::Yaml => format!("---\n{value:#}"),
        Output::Table => unreachable!(),
    }
}

fn print_legacy(result: &Value, output: Output) {
    match output {
        Output::Table => crate::print_result(result, false),
        _ => println!("{}", structured(output, result)),
    }
}

fn print_rows(rows: &[Row], output: Output, quiet: bool) {
    match output {
        Output::Table if quiet => rows.iter().for_each(|row| println!("{}", row.id)),
        Output::Table if rows.is_empty() => println!("No results"),
        Output::Table => {
            println!("{:<8}  {:<24}  {:<48}  WORKSPACE", "ID", "NAME", "CWD");
            for row in rows {
                let id: String = row.id.chars().take(8).collect();
                println!(
                    "{id:<8}  {:<24}  {:<48}  {}",
                    row.name, row.cwd, row.workspace_id
                );
            }
        }
        _ => unreachable!(),
    }
}

fn select<'a>(rows: &'a [Row], selector: &str) -> Result<&'a str> {
    if !selector.is_empty() {
        if let Some(row) = rows.iter().find(|row| row.id == selector) {
            return Ok(&row.id);
        }
        let query = selector.to_lowercase();
        for tier in 0..3 {
            let mut matches = rows.iter().filter(|row| match tier {
                0 => row.id.to_lowercase().starts_with(&query),
                1 => row.name.to_lowercase() == query,
                _ => row.name.to_lowercase().contains(&query),
            });
            if let Some(first) = matches.next() {
                if matches.next().is_some() {
                    return Err(LookupError("TERMINAL_AMBIGUOUS",
                        format!("More than one terminal matches {selector:?}; use the full ID or specify --workspace")).into());
                }
                return Ok(&first.id);
            }
        }
    }
    Err(LookupError(
        "TERMINAL_NOT_FOUND",
        format!("No terminal found matching: {selector}"),
    )
    .into())
}

fn cwd_arg(cwd: Option<PathBuf>, workspace: Option<&str>, remote: bool) -> Result<Option<String>> {
    if workspace.is_some() {
        return cwd
            .map(|path| {
                path.into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid path encoding"))
            })
            .transpose();
    }
    crate::path_arg(cwd, remote).map(Some)
}

fn scope_args(cwd: Option<String>, all: bool) -> Value {
    match cwd {
        Some(cwd) => json!({"cwd":cwd}),
        None => json!({"all":all}),
    }
}

fn require_feature(client: &Client) -> Result<()> {
    ensure!(
        client.info["features"]["pilsnerTerminalCommands"] == true,
        "update the host to use workspace terminal commands"
    );
    Ok(())
}

async fn list(client: &mut Client, workspace: Option<&str>, args: Value) -> Result<Vec<Row>> {
    const ACTION: &str = "cli.terminal.list";
    let value = client
        .request(ACTION, json!({"workspace":workspace,"args":args}))
        .await?;
    let mut rows: Vec<Row> = serde_json::from_value(value["terminals"].clone())
        .context("invalid workspace terminal list from host")?;
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}

async fn find(client: &mut Client, workspace: Option<&str>, selector: &str) -> Result<String> {
    let rows = list(client, workspace, json!({"all":true})).await?;
    Ok(select(&rows, selector)?.to_owned())
}

fn key_text(keys: Vec<String>, literal: bool) -> String {
    keys.into_iter()
        .map(|key| {
            if literal {
                return key;
            }
            let encoded = match key.as_str() {
                "Enter" => "\r",
                "Tab" => "\t",
                "Escape" => "\x1b",
                "Space" => " ",
                "BSpace" => "\x7f",
                "C-c" => "\x03",
                "C-d" => "\x04",
                "C-z" => "\x1a",
                "C-l" => "\x0c",
                "C-a" => "\x01",
                "C-e" => "\x05",
                _ => return key,
            };
            encoded.to_owned()
        })
        .collect()
}

async fn legacy_capture(client: &mut Client, id: &str, key: &str) -> Result<Value> {
    client
        .request_keyed("terminal.capture", json!({"id":id}), key)
        .await
}

async fn is_exact_unbound(client: &mut Client, id: &str) -> Result<bool> {
    if uuid::Uuid::parse_str(id).is_err() {
        return Ok(false);
    }
    // An identifier supplied to a workspace command is never retried through
    // the legacy capture API after a policy denial or a failed capture.
    let terminals = client.request("terminal.list", json!({})).await?;
    let terminals = terminals
        .as_array()
        .context("invalid legacy terminal list from host")?;
    Ok(terminals
        .iter()
        .any(|row| row["id"] == id && row["workspace"].is_null()))
}

impl Terminal {
    pub(crate) fn error_code(&self) -> &'static str {
        match self {
            Self::Ls { .. } | Self::List => "TERMINAL_LIST_FAILED",
            Self::Create { .. } => "TERMINAL_CREATE_FAILED",
            Self::SendKeys { .. } | Self::Input { .. } => "TERMINAL_SEND_KEYS_FAILED",
            Self::Capture { .. } => "TERMINAL_CAPTURE_FAILED",
            Self::Kill { .. } | Self::Close { .. } => "TERMINAL_KILL_FAILED",
            Self::Resize { .. } => "TERMINAL_RESIZE_FAILED",
        }
    }
}

pub(crate) async fn execute(
    client: &mut Client,
    operation: Terminal,
    remote: bool,
    key: Option<String>,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let fallback = operation.error_code();
    run(client, operation, remote, key, output, quiet)
        .await
        .map_err(|error| render_error(error, output, fallback))
}

async fn run(
    client: &mut Client,
    operation: Terminal,
    remote: bool,
    key: Option<String>,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let key = key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let legacy =
        match operation {
            Terminal::List => ("terminal.list", json!({})),
            Terminal::Create {
                cwd,
                program,
                command,
                legacy,
                ..
            } if legacy || program.is_some() || command.is_some() => (
                "terminal.create",
                json!({"cwd":crate::path_arg(cwd, remote)?,"program":program,"command":command}),
            ),
            Terminal::Input {
                id,
                mut text,
                enter,
            } => {
                if enter {
                    text.push('\r');
                }
                ("terminal.input", json!({"id":id,"text":text}))
            }
            Terminal::SendKeys {
                id,
                keys,
                enter,
                legacy,
                ..
            } if enter || legacy => {
                ensure!(
                    keys.len() == 1,
                    "legacy terminal input requires exactly one text argument"
                );
                let mut text = keys.into_iter().next().expect("checked argument count");
                if enter {
                    text.push('\r');
                }
                ("terminal.input", json!({"id":id,"text":text}))
            }
            Terminal::Close { id } => ("terminal.close", json!({"id":id})),
            Terminal::Resize { id, rows, cols } => {
                ("terminal.resize", json!({"id":id,"rows":rows,"cols":cols}))
            }
            Terminal::Capture {
                id, legacy: true, ..
            } => {
                print_legacy(&legacy_capture(client, &id, &key).await?, output);
                return Ok(());
            }
            Terminal::Ls {
                all,
                workspace,
                cwd,
            } => {
                require_feature(client)?;
                let cwd = if all || (workspace.is_some() && cwd.is_none()) {
                    None
                } else {
                    cwd_arg(cwd, workspace.as_deref(), remote)?
                };
                let rows = list(client, workspace.as_deref(), scope_args(cwd, true)).await?;
                if matches!(output, Output::Table) {
                    print_rows(&rows, output, quiet);
                } else {
                    println!("{}", structured(output, &json!(rows)));
                }
                return Ok(());
            }
            Terminal::Create {
                cwd,
                workspace,
                name,
                ..
            } => {
                require_feature(client)?;
                let mut args = json!({});
                if let Some(cwd) = cwd_arg(cwd, workspace.as_deref(), remote)? {
                    args["cwd"] = json!(cwd);
                }
                if let Some(name) = name {
                    args["name"] = json!(name);
                }
                let value = client
                    .request_keyed(
                        "cli.terminal.create",
                        json!({"workspace":workspace,"args":args}),
                        &key,
                    )
                    .await?;
                let row: Row =
                    serde_json::from_value(value).context("invalid created terminal from host")?;
                if matches!(output, Output::Table) {
                    print_rows(&[row], output, quiet);
                } else {
                    println!("{}", structured(output, &json!(row)));
                }
                return Ok(());
            }
            Terminal::Kill { id, workspace } => {
                require_feature(client)?;
                let id = find(client, workspace.as_deref(), &id).await?;
                let value = client
                    .request_keyed(
                        "cli.terminal.kill",
                        json!({"workspace":workspace,"args":{"terminalId":id}}),
                        &key,
                    )
                    .await?;
                ensure!(value["success"] == true, "terminal was not killed");
                match output {
                    Output::Table if quiet => println!("{id}"),
                    Output::Table => println!(
                        "ID        SUCCESS\n{:<8}  true",
                        id.chars().take(8).collect::<String>()
                    ),
                    _ => println!(
                        "{}",
                        structured(output, &json!({"terminalId":id,"success":true}))
                    ),
                }
                return Ok(());
            }
            Terminal::SendKeys {
                id,
                keys,
                literal,
                workspace,
                ..
            } => {
                require_feature(client)?;
                let id = find(client, workspace.as_deref(), &id).await?;
                let text = key_text(keys, literal);
                let count = text.encode_utf16().count();
                let value = client.request_keyed("cli.terminal.keys", json!({
                "workspace":workspace,"args":{"terminalId":id,"keys":text,"literal":true}
            }), &key).await?;
                ensure!(value["success"] == true, "terminal input was not sent");
                if !matches!(output, Output::Table) {
                    println!(
                        "{}",
                        structured(output, &json!({"terminalId":id,"keysSent":count}))
                    );
                }
                return Ok(());
            }
            Terminal::Capture {
                id,
                workspace,
                start,
                end,
                scrollback,
                ansi,
                ..
            } => {
                let unscoped = workspace.is_none()
                    && start.is_none()
                    && end.is_none()
                    && !scrollback
                    && !ansi
                    && std::env::var_os("PILSNER_WORKSPACE_ID").is_none()
                    && std::env::var_os("PILSNER_AGENT_ID").is_none();
                let supported = client.info["features"]["pilsnerTerminalCommands"] == true;
                if !supported {
                    if unscoped && is_exact_unbound(client, &id).await? {
                        print_legacy(&legacy_capture(client, &id, &key).await?, output);
                        return Ok(());
                    }
                    bail!("update the host to use workspace terminal commands");
                }
                let target = match find(client, workspace.as_deref(), &id).await {
                    Ok(target) => target,
                    Err(error)
                        if unscoped
                            && error
                                .downcast_ref::<LookupError>()
                                .is_some_and(|error| error.0 == "TERMINAL_NOT_FOUND")
                            && is_exact_unbound(client, &id).await? =>
                    {
                        print_legacy(&legacy_capture(client, &id, &key).await?, output);
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                let mut args =
                    json!({"terminalId":target,"scrollback":scrollback,"stripAnsi":!ansi});
                if let Some(start) = start {
                    args["start"] = json!(start);
                }
                if let Some(end) = end {
                    args["end"] = json!(end);
                }
                let result = client
                    .request_keyed(
                        "cli.terminal.capture",
                        json!({"workspace":workspace,"args":args}),
                        &key,
                    )
                    .await?;
                if matches!(output, Output::Table) {
                    let lines: Vec<String> = serde_json::from_value(result["lines"].clone())
                        .context("invalid terminal capture from host")?;
                    if !lines.is_empty() {
                        println!("{}", lines.join("\n"));
                    }
                } else {
                    println!("{}", structured(output, &result));
                }
                return Ok(());
            }
        };
    let result = client.request_keyed(legacy.0, legacy.1, &key).await?;
    print_legacy(&result, output);
    Ok(())
}
