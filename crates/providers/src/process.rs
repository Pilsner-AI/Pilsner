use super::{
    LaunchRequest, PermissionDecision, PermissionId, PermissionListener, PermissionReason,
    Provider, ProviderControl, ProviderError, ProviderEvent, ProviderRun,
};
use crate::codex_background::{Inventory as CodexInventory, Update as CodexInventoryUpdate};
use crate::codex_instructions;
use crate::opencode::RunDialect;
use crate::permission::Settlement;
use crate::protocol::Session;
use serde_json::{Value, json};
use std::{collections::VecDeque, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until, timeout},
};

const MAX_LINE: usize = 16 * 1024 * 1024;
const MAX_DIAGNOSTIC: usize = 8 * 1024;
const STOP_GRACE: Duration = Duration::from_secs(3);
const CONTROL_GRACE: Duration = Duration::from_secs(10);
const WRITE_GRACE: Duration = Duration::from_secs(10);
const EVENT_GRACE: Duration = Duration::from_secs(5);
const STATS_GRACE: Duration = Duration::from_millis(500);

pub enum Operation {
    Cancel,
    InterruptExact,
    Steer(String),
    Permission(PermissionId, PermissionDecision),
    ContinueBackground(String, Vec<crate::PromptImage>),
    StopNativeJob(String),
}
type ControlReply = oneshot::Sender<Result<(), ProviderError>>;

pub struct Control {
    pub op: Operation,
    pub reply: oneshot::Sender<Result<(), ProviderError>>,
}

pub(crate) fn provider_command(
    request: &LaunchRequest,
) -> Result<(Command, PathBuf), ProviderError> {
    let program = request
        .command
        .clone()
        .or_else(|| request.provider.default_command().map(PathBuf::from))
        .ok_or(ProviderError::MissingCommand(request.provider.id()))?;
    let cwd = if request.cwd.is_absolute() {
        request.cwd.clone()
    } else {
        std::env::current_dir()?.join(&request.cwd)
    };
    let search_path = request
        .env
        .iter()
        .find(|(name, _)| {
            #[cfg(windows)]
            {
                name.eq_ignore_ascii_case("path")
            }
            #[cfg(not(windows))]
            {
                name.as_str() == "PATH"
            }
        })
        .map(|(_, v)| v.into())
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let resolved = super::resolve_command(&program, &cwd, &search_path).unwrap_or_else(|| {
        if program.is_relative() && (program.components().count() > 1 || program.starts_with(".")) {
            cwd.join(&program)
        } else {
            program.clone()
        }
    });
    let mut cmd = Command::new(resolved);
    cmd.current_dir(&cwd)
        .envs(&request.env)
        .env_remove("PILSNER_CHILD_DELEGATION_TOKEN")
        .kill_on_drop(true);
    Ok((cmd, program))
}

pub(crate) fn spawn_provider(
    request: &LaunchRequest,
    stderr: Stdio,
) -> Result<Child, ProviderError> {
    spawn_with_permissions(request, stderr, false, None)
}

fn spawn_with_permissions(
    request: &LaunchRequest,
    stderr: Stdio,
    claude_interactive: bool,
    opencode_dialect: Option<RunDialect>,
) -> Result<Child, ProviderError> {
    let (mut cmd, program) = provider_command(request)?;
    let (provider_args, opencode_agent) = if matches!(opencode_dialect, Some(RunDialect::V2 { .. }))
    {
        crate::opencode::split_run_agent(&request.args)
    } else {
        (request.args.as_slice(), None)
    };
    cmd.args(provider_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr);
    crate::native_approval::command(request, &mut cmd)?;
    match request.provider {
        Provider::Codex => {
            cmd.arg("app-server");
        }
        Provider::Claude => {
            if request.mcp_servers.is_some() {
                if request.args.iter().any(|arg| {
                    matches!(
                        arg.split('=').next().unwrap_or_default(),
                        "--mcp-config" | "--sdk-url" | "--remote"
                    )
                }) {
                    return Err(ProviderError::Unsupported(
                        "Claude session MCP with conflicting startup arguments",
                    ));
                }
                cmd.arg("--strict-mcp-config");
            }
            cmd.env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true");
            cmd.args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]);
            if claude_interactive
                && !claude_non_prompting_args(&request.args)
                && claude_add_stdio(&request.args)?
            {
                cmd.arg("--permission-prompt-tool=stdio");
            }
            if let Some(id) = &request.session_id {
                cmd.arg("--resume").arg(id);
            }
            if let Some(model) = &request.model {
                cmd.arg("--model").arg(model);
            }
            if let Some(effort) = &request.thinking_option_id {
                cmd.arg("--effort").arg(effort);
            }
        }
        Provider::Pi | Provider::Omp => {
            cmd.args([
                "--mode",
                if request.provider == Provider::Omp {
                    "rpc-ui"
                } else {
                    "rpc"
                },
            ]);
            if let Some(id) = &request.session_id {
                cmd.arg("--session").arg(id);
            }
            if let Some(model) = &request.model {
                cmd.arg("--model").arg(model);
            }
        }
        Provider::OpenCode => {
            match opencode_dialect {
                Some(RunDialect::V1) => {
                    cmd.args(["run", "--format", "json", "--dir"])
                        .arg(&request.cwd);
                }
                Some(RunDialect::V2 { .. }) => {
                    if !request.args.iter().any(|arg| arg == "--standalone") {
                        cmd.arg("--standalone");
                    }
                    cmd.env("PWD", &request.cwd)
                        .args(["run", "--format", "json"]);
                    if let Some(agent) = opencode_agent {
                        cmd.args(["--agent", agent]);
                    }
                }
                None => {
                    return Err(ProviderError::Unsupported(
                        "unverified OpenCode CLI version",
                    ));
                }
            }
            if let Some(id) = &request.session_id {
                cmd.arg("--session").arg(id);
            }
            if let Some(model) = &request.model {
                cmd.arg("--model").arg(model);
            }
            if let Some(variant) = &request.thinking_option_id {
                cmd.arg(format!("--variant={variant}"));
            }
            cmd.arg("--").arg(&request.prompt);
        }
        Provider::Acp => {}
        Provider::Muse => {
            cmd.args(["serve", "--sandbox-network", "proxy-only"]);
        }
        Provider::Mock => {}
    }

    cmd.spawn()
        .map_err(|source| ProviderError::Spawn { program, source })
}

fn claude_non_prompting_args(args: &[String]) -> bool {
    args.windows(2).any(|pair| {
        pair[0] == "--permission-mode"
            && matches!(pair[1].as_str(), "bypassPermissions" | "dontAsk")
    }) || args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--permission-mode=bypassPermissions" | "--permission-mode=dontAsk"
        )
    })
}

fn claude_add_stdio(args: &[String]) -> Result<bool, ProviderError> {
    let mut explicit_stdio = false;
    for (position, arg) in args.iter().enumerate() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        let value = || inline.or_else(|| args.get(position + 1).map(String::as_str));
        match flag {
            "--permission-prompt-tool" if value() == Some("stdio") => explicit_stdio = true,
            "--permission-prompt-tool" => {
                return Err(ProviderError::Unsupported(
                    "Claude interactive permissions with a custom prompt tool",
                ));
            }
            "--permission-prompts" if value() == Some("none") => {
                return Err(ProviderError::Unsupported(
                    "Claude interactive permissions with prompts disabled",
                ));
            }
            "--permission-mode" if matches!(value(), Some("bypassPermissions" | "dontAsk")) => {
                return Err(ProviderError::Unsupported(
                    "Claude interactive permissions with a non-prompting mode",
                ));
            }
            "--dangerously-skip-permissions" | "--" => {
                return Err(ProviderError::Unsupported(
                    "Claude interactive permissions with incompatible CLI arguments",
                ));
            }
            _ => {}
        }
    }
    Ok(!explicit_stdio)
}

pub async fn launch(
    mut request: LaunchRequest,
    listener: Option<PermissionListener>,
) -> Result<ProviderRun, ProviderError> {
    // Apply provider-independent instruction validation before the deterministic mock shortcut.
    codex_instructions::validate(&request)?;
    let private_mcp = crate::mcp_servers::prepare(&mut request)?;
    if request.provider == Provider::Mock {
        return launch_mock(request, listener);
    }
    crate::codex_controls::validate(&request)?;
    crate::acp_selection::validate_boolean_options(&request)?;
    crate::codex_schema::prepare(&mut request)?;
    request.provider.validate_prompt_images(&request.images)?;
    crate::thinking::prepare(&mut request)?;
    crate::muse::validate(&request)?;
    let opencode_dialect = if request.provider == Provider::OpenCode {
        if request
            .args
            .iter()
            .any(|arg| arg == "--server" || arg.starts_with("--server=") || arg == "--")
        {
            return Err(ProviderError::Unsupported(
                "OpenCode turns with conflicting startup arguments",
            ));
        }
        let dialect = crate::opencode::run_dialect(&request).await?;
        match dialect {
            RunDialect::V1 if request.thinking_option_id.is_some() => {
                crate::opencode::verify_variant(&request).await?;
            }
            RunDialect::V2 { .. } if request.thinking_option_id.is_some() => {
                return Err(ProviderError::Unsupported(
                    "selecting an OpenCode v2 thinking option",
                ));
            }
            _ => {}
        }
        Some(dialect)
    } else {
        None
    };
    let (shared_args, opencode_agent) = crate::opencode::split_run_agent(&request.args);
    if matches!(opencode_dialect, Some(RunDialect::V2 { native_jobs: true }))
        && request.retain_native_background
        && shared_args.is_empty()
        && opencode_agent != Some("plan")
    {
        return crate::opencode_managed::launch(request).await;
    }
    let local_images = if request.provider == Provider::Codex {
        let local = crate::images::LocalImages::create(&request.images)?;
        request.images.clear();
        local
    } else {
        None
    };
    let mut session = Session::new(request, listener, local_images);
    session.opencode_v2 = matches!(opencode_dialect, Some(RunDialect::V2 { .. }));
    session.private_mcp = private_mcp;
    let private_instructions = codex_instructions::custom(&session.request).is_some()
        || session.request.provider == Provider::Muse
        || session.claude_interactive()
        || session.private_mcp.configured();
    let stderr = if private_instructions {
        Stdio::null()
    } else {
        Stdio::piped()
    };
    let mut child = spawn_with_permissions(
        &session.request,
        stderr,
        session.claude_interactive(),
        opencode_dialect,
    )?;
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut diagnostics = BufReader::new(stderr);
            let mut tail = VecDeque::with_capacity(MAX_DIAGNOSTIC);
            while let Ok(buffer) = diagnostics.fill_buf().await {
                if buffer.is_empty() {
                    break;
                }
                for byte in buffer {
                    if tail.len() == MAX_DIAGNOSTIC {
                        tail.pop_front();
                    }
                    tail.push_back(*byte);
                }
                let len = buffer.len();
                diagnostics.consume(len);
            }
            String::from_utf8_lossy(tail.make_contiguous())
                .trim()
                .to_owned()
        })
    });
    let (event_tx, events) = mpsc::channel(128);
    let (control, control_rx) = mpsc::channel(16);
    tokio::spawn(async move {
        let has_images = session.has_images();
        let outcome = drive(
            &mut session,
            &mut child,
            input,
            BufReader::new(output),
            control_rx,
            &event_tx,
        )
        .await;
        // No provider may remain owned by a finished run, including an RPC harness that stays idle.
        let _ = child.start_kill();
        let _ = child.wait().await;
        let config_pending = session.codex_config_deadline().is_some();
        drop(session);
        let detail = if let Some(stderr) = stderr {
            match timeout(Duration::from_millis(100), stderr).await {
                Ok(Ok(value)) => value,
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let terminal = match outcome {
            Ok(event) => event,
            Err(ProviderError::Closed) => return,
            Err(error) => ProviderEvent::Failed {
                message: if config_pending {
                    codex_instructions::CONFIG_FAILED.into()
                } else if has_images {
                    match error {
                        ProviderError::Unsupported(_) | ProviderError::Timeout => error.to_string(),
                        _ => "provider failed while handling an image prompt".into(),
                    }
                } else if detail.is_empty() {
                    error.to_string()
                } else {
                    format!("{error}: {detail}")
                },
            },
        };
        let _ = timeout(EVENT_GRACE, event_tx.send(terminal)).await;
    });
    Ok(ProviderRun {
        events,
        control: ProviderControl(control),
    })
}

/// Run the deterministic in-process provider used by isolated browser and protocol fixtures.
/// It deliberately has no subprocess, network or credential dependencies.
fn launch_mock(
    request: LaunchRequest,
    listener: Option<PermissionListener>,
) -> Result<ProviderRun, ProviderError> {
    if let Some(fixture) = crate::mock_permissions::Fixture::from_prompt(&request.prompt) {
        return Ok(fixture.start(request.session_id, listener));
    }
    let model = crate::MOCK_MODELS.iter().find(|model| {
        request
            .model
            .as_deref()
            .is_some_and(|id| model.id == id || model.aliases.contains(&id))
    });
    let duration = model.map_or(0, |model| model.seconds);
    let ticks = duration.clamp(1, 60);
    let override_duration = request.env.contains_key("PILSNER_MOCK_STREAM_CHUNKS")
        || request.env.contains_key("PILSNER_MOCK_STREAM_INTERVAL_MS");
    let settings = |name: &str, default: u64, min: u64, max: u64| {
        request.env.get(name).map_or(Ok(default), |raw| {
            raw.parse::<u64>()
                .ok()
                .filter(|value| (min..=max).contains(value))
                .ok_or_else(|| {
                    ProviderError::Protocol(format!("invalid mock stream setting {name}"))
                })
        })
    };
    let count = settings("PILSNER_MOCK_STREAM_CHUNKS", ticks, 1, 120)?;
    let interval = settings(
        "PILSNER_MOCK_STREAM_INTERVAL_MS",
        1000 * duration / ticks,
        0,
        10_000,
    )?;
    if override_duration && count * interval > 120_000 {
        return Err(ProviderError::Protocol(
            "mock stream duration exceeds 120 seconds".into(),
        ));
    }
    let interval = Duration::from_millis(interval);
    let (event_tx, events) = mpsc::channel(128);
    let (control_tx, mut control_rx) = mpsc::channel::<Control>(16);
    let session_id = request
        .session_id
        .unwrap_or_else(|| "mock-session".to_owned());
    let fixture = request.mock_fixture.unwrap_or_default();
    let timed_model = if request.env.keys().any(|key| {
        key.starts_with("PILSNER_MOCK_STREAM_") || key == "PILSNER_MOCK_ASSISTANT_RESPONSE"
    }) {
        None
    } else {
        request.model
    };
    let fallback = request.env.get("PILSNER_MOCK_ASSISTANT_RESPONSE").cloned();
    tokio::spawn(async move {
        if event_tx
            .send(ProviderEvent::SessionStarted { session_id })
            .await
            .is_err()
        {
            return;
        }
        if request
            .prompt
            .trim()
            .eq_ignore_ascii_case("emit a synthetic turn failure")
        {
            let _ = event_tx
                .send(ProviderEvent::Failed {
                    message: "Synthetic turn failure".into(),
                })
                .await;
            return;
        }
        let mock_background = crate::mock_fixture::background_shell_duration(&request.prompt);
        if let Some(duration_ms) = mock_background {
            if event_tx
                .send(ProviderEvent::MockBackgroundShell { duration_ms })
                .await
                .is_ok()
            {
                let _ = event_tx.send(ProviderEvent::Completed).await;
            }
            return;
        }
        let mut chunks = VecDeque::new();
        let mut paced = None;
        let mut reasoning = VecDeque::new();
        let mut interval = interval;
        let mut overview: VecDeque<_> =
            if timed_model.as_deref() == Some(crate::mock_fixture::OVERVIEW_STREAM) {
                crate::mock_fixture::overview_stream().into()
            } else if let Some(events) = crate::mock_fixture::file_payload(&request.prompt) {
                events.into()
            } else {
                crate::mock_fixture::large_diff(&request.prompt)
                    .into_iter()
                    .collect()
            };
        let mut tasks = fixture
            .todo_stress(&request.prompt)
            .map_or(0..0, |count| 0..count);
        let mut separate_replies = 0..crate::mock_fixture::submission_reply_count(&request.prompt);
        let quiet_tool = crate::mock_fixture::quiet_tool_duration(&request.prompt);
        let mut submission_tool = quiet_tool
            .map(|_| ("claude-shell", None))
            .or_else(|| crate::mock_fixture::submission_tool(&request.prompt))
            .map(|(shape, preamble)| (shape, preamble, uuid::Uuid::new_v4(), false));
        let tool_count = fixture.tool_stress(&request.prompt).unwrap_or(0);
        let mut tools = 0..tool_count;
        let tool_group = (tool_count != 0).then(uuid::Uuid::new_v4);
        let withhold = request.prompt == "withhold synthetic user message until interrupted";
        if !withhold
            && quiet_tool.is_none()
            && (!request.prompt.is_empty() || !request.images.is_empty())
        {
            reasoning = fixture.reasoning().into();
            if !overview.is_empty() {
                interval = Duration::from_millis(300);
            } else if !tools.is_empty() {
                interval = Duration::ZERO;
                chunks.push_back(format!("Completed {tool_count} commands"));
            } else if !separate_replies.is_empty() || !tasks.is_empty() {
                interval = Duration::ZERO;
            } else if let Some((output, delay)) =
                fixture.output(&request.prompt, timed_model.as_deref())
            {
                interval = delay;
                chunks = output.into();
                if chunks.is_empty() {
                    chunks.push_back(String::new());
                }
            } else if let Some(mut stream) =
                crate::mock_fixture::PacedStream::new(timed_model.as_deref())
            {
                interval = stream.interval;
                stream.fill(&mut chunks);
                paced = Some(stream);
            } else {
                let mut response =
                    fallback.unwrap_or_else(|| format!("Fixture received: {}", request.prompt));
                if timed_model.as_deref() == Some("e2e-fast-stream") {
                    response.push_str(crate::mock_fixture::STREAM_END);
                }
                let length = response.chars().count();
                let count = count as usize;
                let mut chars = response.chars();
                for index in 0..count {
                    let amount =
                        (length * (index + 1)).div_ceil(count) - (length * index).div_ceil(count);
                    chunks.push_back(chars.by_ref().take(amount).collect::<String>());
                }
            }
        }
        let mut due = Instant::now();
        let mut complete_at_next_tick = false;
        loop {
            tokio::select! {
                biased;
                _ = event_tx.closed() => return,
                control = control_rx.recv() => {
                    let Some(control) = control else { return };
                    match control.op {
                        Operation::Cancel | Operation::InterruptExact => {
                            let sent = event_tx.send(ProviderEvent::Cancelled).await;
                            let _ = control.reply.send(sent.map_err(|_| ProviderError::Closed));
                            return;
                        }
                        Operation::Steer(next) => {
                            let streaming = !overview.is_empty() || !reasoning.is_empty() || submission_tool.is_some() || !separate_replies.is_empty() || !tools.is_empty() || !tasks.is_empty() || !chunks.is_empty() || complete_at_next_tick;
                            let text = if streaming {
                                format!("\nFixture received: {next}\n")
                            } else {
                                format!("Fixture received: {next}")
                            };
                            let sent = event_tx.send(ProviderEvent::TextDelta { text }).await;
                            let _ = control.reply.send(sent.map_err(|_| ProviderError::Closed));
                            if !streaming && event_tx.send(ProviderEvent::Completed).await.is_err() {
                                return;
                            }
                        }
                        Operation::Permission(_, _) | Operation::ContinueBackground(..) | Operation::StopNativeJob(_) => {
                            let _ = control.reply.send(Err(ProviderError::UnknownPermission));
                        }
                    }
                }
                permit = async { sleep_until(due).await; event_tx.reserve().await },
                    if !overview.is_empty() || !reasoning.is_empty() || submission_tool.is_some() || !separate_replies.is_empty() || !tools.is_empty() || !tasks.is_empty() || !chunks.is_empty() || complete_at_next_tick =>
                {
                    let Ok(permit) = permit else { return };
                    if let Some(event) = overview.pop_front() {
                        permit.send(event);
                        due = Instant::now() + interval;
                        complete_at_next_tick = overview.is_empty();
                    } else if let Some(text) = reasoning.pop_front() {
                        permit.send(ProviderEvent::ReasoningDelta { text });
                        if !reasoning.is_empty() {
                            due = Instant::now() + fixture.stream_interval();
                        }
                    } else if let (Some(group), Some(index)) = (tool_group, tools.next()) {
                        permit.send(ProviderEvent::Native {
                            kind: "mock_tool_call".into(),
                            payload: json!({
                                "callId":format!("mock-command:{group}:{index}"),
                                "index":index,
                                "status":"completed"
                            }),
                        });
                    } else if let Some((shape, preamble, id, started)) = submission_tool.as_mut()
                        && (!*started || complete_at_next_tick)
                    {
                        if let Some(text) = preamble.take() {
                            permit.send(ProviderEvent::TextDelta { text: text.into() });
                            continue;
                        }
                        permit.send(ProviderEvent::Native {
                            kind: "mock_submission_tool".into(),
                            payload: json!({
                                "callId":format!("mock-submission:{id}"),
                                "shape":shape,
                                "status":if *started {"completed"} else {"running"}
                            }),
                        });
                        if *started {
                            if matches!(*shape, "read-and-burst" | "edit-and-burst") {
                                submission_tool = Some(("burst", None, uuid::Uuid::new_v4(), false));
                            } else {
                                submission_tool = None;
                            }
                        } else {
                            *started = true;
                            if let Some(duration) = quiet_tool {
                                due = Instant::now() + duration;
                                complete_at_next_tick = true;
                            }
                        }
                    } else if let Some(index) = separate_replies.next() {
                        permit.send(ProviderEvent::Native {
                            kind: "mock_submission_reply".into(),
                            payload: json!({"index":index}),
                        });
                        complete_at_next_tick = separate_replies.is_empty();
                    } else if let Some(index) = tasks.next() {
                        permit.send(ProviderEvent::Todo {
                            text: format!("stress-update-{index}"),
                            completed: index % 2 == 0,
                        });
                        complete_at_next_tick = tasks.is_empty();
                    } else if let Some(text) = chunks.pop_front() {
                        // Preserve the scheduled duration even if a short reply uses fewer text chunks.
                        if !text.is_empty() {
                            permit.send(ProviderEvent::TextDelta { text });
                        }
                        if let Some(stream) = paced.as_mut() {
                            if chunks.is_empty() {
                                due = Instant::now() + interval;
                                if !stream.fill(&mut chunks) {
                                    paced = None;
                                    interval = Duration::ZERO;
                                }
                            }
                        } else {
                            due = Instant::now() + interval;
                            complete_at_next_tick = chunks.is_empty();
                        }
                    } else {
                        permit.send(ProviderEvent::Completed);
                        complete_at_next_tick = false;
                    }
                }
            }
        }
    });
    Ok(ProviderRun {
        events,
        control: ProviderControl(control_tx),
    })
}

pub(crate) async fn write_json(input: &mut ChildStdin, value: &Value) -> Result<(), ProviderError> {
    let mut data =
        serde_json::to_vec(value).map_err(|err| ProviderError::Protocol(err.to_string()))?;
    if data.len() > MAX_LINE {
        return Err(ProviderError::Protocol(
            "provider request exceeded the JSON line limit".into(),
        ));
    }
    data.push(b'\n');
    timeout(WRITE_GRACE, input.write_all(&data))
        .await
        .map_err(|_| ProviderError::Timeout)??;
    Ok(())
}

pub(crate) async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> Result<usize, ProviderError> {
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok(line.len());
        }
        let end = buffer.iter().position(|b| *b == b'\n');
        let count = end.map_or(buffer.len(), |i| i + 1);
        if line.len().saturating_add(count) > MAX_LINE {
            return Err(ProviderError::Protocol(
                "provider output exceeded the JSON line limit".into(),
            ));
        }
        line.extend_from_slice(&buffer[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(line.len());
        }
    }
}

async fn drive(
    session: &mut Session,
    child: &mut Child,
    mut input: ChildStdin,
    mut output: impl AsyncBufRead + Unpin,
    mut control: mpsc::Receiver<Control>,
    events: &mpsc::Sender<ProviderEvent>,
) -> Result<ProviderEvent, ProviderError> {
    let mut deadline = session
        .request
        .timeout
        .map(|duration| Instant::now() + duration);
    let has_pi_stats = matches!(session.request.provider, Provider::Pi | Provider::Omp);
    let mut line = Vec::new();
    let mut stop: Option<(Instant, ControlReply)> = None;
    let mut exact_stop: Option<(Instant, ControlReply)> = None;
    let mut control_open = true;
    let mut idle = false;
    let mut claude_interrupt = None;
    let mut claude_interrupt_ack = false;
    let mut claude_stop: Option<(String, Instant, ControlReply)> = None;
    let mut codex = CodexInventory::default();
    let mut codex_parked = false;
    let mut pending_terminal = None;
    for frame in session.initial() {
        write_json(&mut input, &frame).await?;
    }
    let mut input = if session.one_shot_input() {
        // ChildStdin keeps the write end open until the handle is dropped.
        drop(input);
        None
    } else {
        Some(input)
    };
    loop {
        if idle && !session.retain_claude() && claude_stop.is_none() && !codex_parked {
            return Err(ProviderError::Closed);
        }
        if let Some(terminal) = session.take_codex_review_result() {
            return Ok(terminal);
        }
        let codex_poll = if idle { codex.next_poll() } else { None };
        let control_deadline = stop
            .as_ref()
            .map(|(until, _)| *until)
            .into_iter()
            .chain(exact_stop.as_ref().map(|(until, _)| *until))
            .chain(claude_stop.as_ref().map(|(_, until, _)| *until))
            .chain(codex.deadline())
            .chain(session.control_deadline())
            .chain(session.permissions.next_deadline())
            .min();
        let permission_watch = session.permissions.listener_watch();
        let config_deadline = session
            .codex_config_deadline()
            .or_else(|| session.claude_init_deadline())
            .or_else(|| session.muse_deadline());
        tokio::select! {
            biased;
            _ = events.closed() => return Err(ProviderError::Closed),
            _ = async { if let Some(until) = deadline { sleep_until(until).await } }, if deadline.is_some() => {
                return Err(ProviderError::Timeout);
            }
            _ = async { if let Some(until) = codex_poll { sleep_until(until).await } }, if codex_poll.is_some() => {
                if let Some(thread) = session.codex_background_thread() {
                    write_drive_json(&mut input, &codex.list(thread, false)).await?;
                }
            }
            _ = async { if let Some(until) = config_deadline { sleep_until(until).await } }, if config_deadline.is_some() => {
                return Err(ProviderError::Timeout);
            }
            _ = async { if let Some(until) = control_deadline { sleep_until(until).await } }, if control_deadline.is_some() => {
                if exact_stop.as_ref().is_some_and(|(until, _)| *until <= Instant::now())
                    && let Some((_, reply)) = exact_stop.take()
                {
                    let _ = reply.send(Err(ProviderError::Timeout));
                }
                if stop.as_ref().is_some_and(|(until, _)| *until <= Instant::now()) {
                    child.start_kill()?;
                    child.wait().await?;
                    if let Some((_, reply)) = stop.take() {
                        if session.request.provider == Provider::Muse {
                            let _ = reply.send(Err(ProviderError::Timeout));
                            return Err(ProviderError::Timeout);
                        }
                        let _ = reply.send(Ok(()));
                    }
                    return Ok(ProviderEvent::Cancelled);
                }
                if claude_stop.as_ref().is_some_and(|(_, until, _)| *until <= Instant::now())
                    && let Some((_, _, reply)) = claude_stop.take()
                {
                    let _ = reply.send(Err(ProviderError::Timeout));
                }
                if codex.deadline().is_some_and(|until| until <= Instant::now()) {
                    codex_expired(&mut codex, events).await?;
                    if let Some(terminal) = pending_terminal.take() {
                        return Ok(terminal);
                    }
                }
                session.expire_controls();
                let settlements = session.permissions.expire();
                send_settlements(&mut input, session, settlements).await?;
            }
            _ = async { permission_watch.as_ref().expect("guarded").closed().await }, if permission_watch.is_some() => {
                let settlements = session.permissions.cancel_all(PermissionReason::NoListener);
                send_settlements(&mut input, session, settlements).await?;
            }
            message = control.recv(), if control_open => {
                let Some(Control { op, reply }) = message else { if idle { return Err(ProviderError::Closed); } control_open = false; continue };
                match op {
                    Operation::ContinueBackground(prompt, images) => {
                        if !idle || (!session.retain_claude() && !codex_parked) {
                            let _ = reply.send(Err(ProviderError::Closed));
                            continue;
                        }
                        let Some(frame) = session.continue_background(prompt, images) else {
                            let _ = reply.send(Err(ProviderError::Unsupported("native session continuation")));
                            continue;
                        };
                        write_drive_json(&mut input, &frame).await?;
                        idle = false;
                        deadline = session.request.timeout.map(|duration| Instant::now() + duration);
                        let _ = reply.send(Ok(()));
                    }
                    Operation::StopNativeJob(id) => {
                        if let Some(thread) = session.codex_background_thread() {
                            if !idle {
                                let _ = reply.send(Err(ProviderError::Unsupported("stopping a Codex job during a turn")));
                            } else if let Some(frame) = codex.stop(thread, id, reply) {
                                write_drive_json(&mut input, &frame).await?;
                            }
                        } else if claude_stop.is_some() {
                            let _ = reply.send(Err(ProviderError::Unsupported("concurrent Claude jobs stop")));
                        } else if let Some(frame) = session.claude_job_control(&id) {
                            let request = frame["request_id"].as_str().expect("generated ID").to_owned();
                            write_drive_json(&mut input, &frame).await?;
                            claude_stop = Some((request, Instant::now() + CONTROL_GRACE, reply));
                        } else {
                            let _ = reply.send(Err(ProviderError::Unsupported("stopping a stale Claude job")));
                        }
                    }
                    Operation::InterruptExact => {
                        if idle || stop.is_some() || exact_stop.is_some()
                            || session.request.provider != Provider::Codex
                            || session.request.retain_native_background || codex.has_jobs()
                        {
                            let _ = reply.send(Err(ProviderError::Unsupported("exact turn interrupt")));
                            continue;
                        }
                        let Some(frame) = session.cancel() else {
                            let _ = reply.send(Err(ProviderError::Unsupported("unidentified Codex turn")));
                            continue;
                        };
                        match write_drive_json(&mut input, &frame).await {
                            Ok(()) => exact_stop = Some((Instant::now() + STOP_GRACE, reply)),
                            Err(error) => { let _ = reply.send(Err(error)); }
                        }
                    }
                    Operation::Cancel => {
                        if stop.is_some() {
                            let _ = reply.send(Err(ProviderError::Protocol("cancellation is already pending".into())));
                            continue;
                        }
                        let settlements = session.permissions.cancel_all(PermissionReason::Cancelled);
                        send_settlements(&mut input, session, settlements).await?;
                        if !idle && session.retain_claude() {
                            claude_interrupt_ack = false;
                            let id = format!("interrupt-{}", uuid::Uuid::new_v4());
                            let frame = crate::protocol::claude_control(&id, "interrupt", json!({}));
                            claude_interrupt = Some(id);
                            stop = Some((Instant::now() + STOP_GRACE, reply));
                            write_drive_json(&mut input, &frame).await?;
                        } else if let Some(frame) = session.cancel() {
                            stop = Some((Instant::now() + STOP_GRACE, reply));
                            write_drive_json(&mut input, &frame).await?;
                        } else {
                            child.start_kill()?;
                            child.wait().await?;
                            let _ = reply.send(Ok(()));
                            return Ok(ProviderEvent::Cancelled);
                        }
                    }
                    Operation::Steer(prompt) => {
                        if stop.is_some() || input.is_none() {
                            let _ = reply.send(Err(ProviderError::Unsupported("steering")));
                        } else if let Some(frame) = session.steer(prompt, reply, CONTROL_GRACE) {
                            write_drive_json(&mut input, &frame).await?;
                        }
                    }
                    Operation::Permission(id, decision) => {
                        match session.permissions.resolve(id, decision) {
                            Ok(settlement) => {
                                if !settlement.frame.is_null()
                                    && let Err(error) = write_drive_json(&mut input, &settlement.frame).await {
                                    let _ = reply.send(Err(error));
                                    return Err(ProviderError::Protocol("could not deliver permission response".into()));
                                }
                                session.permission_delivered(settlement, Some(reply))?;
                            }
                            Err(error) => { let _ = reply.send(Err(error)); }
                        }
                    }
                }
            }
            read = read_line(&mut output, &mut line) => {
                if read? == 0 {
                    let status = timeout(STOP_GRACE, child.wait()).await.map_err(|_| ProviderError::Timeout)??;
                    if let Some((_, reply)) = stop.take() {
                        if session.request.provider == Provider::Muse {
                            let _ = reply.send(Err(ProviderError::Protocol("Muse exited without confirming cancellation".into())));
                            return Err(ProviderError::Protocol("Muse exited without confirming cancellation".into()));
                        }
                        let _ = reply.send(Ok(()));
                        return Ok(ProviderEvent::Cancelled);
                    }
                    return if session.exit_is_complete() && status.success() {
                        Ok(ProviderEvent::Completed)
                    } else {
                        Err(ProviderError::Protocol(format!("provider exited before completing the turn ({status})")))
                    };
                }
                if line.iter().all(|b| b.is_ascii_whitespace()) { line.clear(); continue; }
                let frame: Value = serde_json::from_slice(&line).map_err(|err| {
                    let reason = if codex_instructions::custom(&session.request).is_some() {
                        "invalid JSON line from Codex app-server".into()
                    } else if session.claude_interactive() {
                        "invalid JSON line from interactive Claude Code".into()
                    } else {
                        format!("invalid JSON line: {err}")
                    };
                    ProviderError::Protocol(reason)
                })?;
                line.clear();
                if let Some(thread) = session.codex_background_thread() {
                    match codex.receive(thread, &frame) {
                        CodexInventoryUpdate::Request(request) => {
                            write_drive_json(&mut input, &request).await?;
                            continue;
                        }
                        CodexInventoryUpdate::Roster(items) => {
                            // An idle poll can race a new turn. That poll was sent
                            // before the turn and cannot establish new job ownership.
                            let present = !items.is_empty();
                            send_jobs(events, items).await?;
                            if let Some(terminal) = pending_terminal.take() {
                                if !present {
                                    return Ok(terminal);
                                }
                                idle = true;
                                codex_parked = true;
                                deadline = None;
                                if let Some((_, reply)) = stop.take() {
                                    let _ = reply.send(Ok(()));
                                }
                                timeout(EVENT_GRACE, events.send(terminal)).await.map_err(|_| ProviderError::Timeout)?
                                    .map_err(|_| ProviderError::Closed)?;
                            }
                            continue;
                        }
                        CodexInventoryUpdate::Unrelated => {}
                    }
                }
                if frame["type"] == "control_response" {
                    let response = &frame["response"];
                    if claude_stop.as_ref().is_some_and(|(id, _, _)| response["request_id"] == *id)
                        && let Some((_, _, reply)) = claude_stop.take()
                    {
                        let result = if response["subtype"] == "success" {
                            Ok(())
                        } else {
                            Err(ProviderError::Unsupported("stopping this Claude job"))
                        };
                        let _ = reply.send(result);
                    }
                    if let Some(id) = &claude_interrupt
                        && response["request_id"] == *id
                    {
                        claude_interrupt = None;
                        claude_interrupt_ack = response["subtype"] == "success";
                    }
                }
                // An idle session may still receive background notifications.
                // Its outputs never belong to the previous or upcoming turn.
                let next = session.process(frame)?;
                for frame in next.writes { write_drive_json(&mut input, &frame).await?; }
                let exact_confirmed = next.events.iter().any(|event| matches!(event, ProviderEvent::Native { kind, payload }
                    if kind == crate::PROVIDER_CONFIRMED_INTERRUPT && payload.is_null()));
                for event in next.events {
                    if idle && !matches!(event, ProviderEvent::BackgroundWork { .. }) {
                        continue;
                    }
                    timeout(EVENT_GRACE, events.send(event)).await.map_err(|_| ProviderError::Timeout)?
                        .map_err(|_| ProviderError::Closed)?;
                }
                if idle { continue; }
                if let Some(terminal) = next.terminal {
                    if let Some((_, reply)) = exact_stop.take() {
                        let _ = reply.send(if exact_confirmed && terminal == ProviderEvent::Cancelled {
                            Ok(())
                        } else {
                            Err(ProviderError::Unsupported("provider did not confirm exact turn interruption"))
                        });
                    }
                    if let Some(thread) = session.codex_background_thread()
                        && matches!(terminal, ProviderEvent::Completed | ProviderEvent::Cancelled)
                        && (session.codex_background_candidate() || codex.has_jobs())
                    {
                        // Only advertise jobs still active after their owning turn.
                        // A newer request deliberately supersedes any idle poll.
                        pending_terminal = Some(terminal);
                        deadline = None;
                        if let Some((until, _)) = &mut stop { *until = Instant::now() + CONTROL_GRACE; }
                        write_drive_json(&mut input, &codex.list(thread, true)).await?;
                        continue;
                    }
                    if session.retain_claude() && (claude_interrupt_ack || (stop.is_none() && terminal == ProviderEvent::Completed)) {
                        if let Some((_, reply)) = stop.take() {
                            let _ = reply.send(Ok(()));
                        }
                        let event = if claude_interrupt_ack { ProviderEvent::Cancelled } else { terminal };
                        claude_interrupt_ack = false;
                        idle = true;
                        deadline = None;
                        timeout(EVENT_GRACE, events.send(event)).await.map_err(|_| ProviderError::Timeout)?
                            .map_err(|_| ProviderError::Closed)?;
                        continue;
                    }
                    if let Some((_, reply)) = stop.take() {
                        if session.request.provider == Provider::Muse && terminal != ProviderEvent::Cancelled {
                            let _ = reply.send(Err(ProviderError::Protocol("Muse did not cancel the active turn".into())));
                            return Ok(terminal);
                        }
                        let _ = reply.send(Ok(()));
                        return Ok(ProviderEvent::Cancelled);
                    }
                    if has_pi_stats && terminal == ProviderEvent::Completed && let Some(input) = input.as_mut() {
                        let grace = deadline.map_or(STATS_GRACE, |until| until.saturating_duration_since(Instant::now()).min(STATS_GRACE));
                        let stats = timeout(grace, pi_final_stats(input, &mut output)).await.unwrap_or(Value::Null);
                        for event in session.final_pi_usage(&stats) {
                            timeout(EVENT_GRACE, events.send(event)).await.map_err(|_| ProviderError::Timeout)?
                                .map_err(|_| ProviderError::Closed)?;
                        }
                    }
                    return Ok(terminal);
                }
            }
        }
    }
}

async fn codex_expired(
    codex: &mut CodexInventory,
    events: &mpsc::Sender<ProviderEvent>,
) -> Result<(), ProviderError> {
    let CodexInventoryUpdate::Roster(items) = codex.expire() else {
        unreachable!()
    };
    send_jobs(events, items).await
}

async fn send_jobs(
    events: &mpsc::Sender<ProviderEvent>,
    items: Vec<crate::ProviderJob>,
) -> Result<(), ProviderError> {
    timeout(
        EVENT_GRACE,
        events.send(ProviderEvent::BackgroundWork { items }),
    )
    .await
    .map_err(|_| ProviderError::Timeout)?
    .map_err(|_| ProviderError::Closed)
}

async fn pi_final_stats(input: &mut ChildStdin, output: &mut (impl AsyncBufRead + Unpin)) -> Value {
    let Some(stats) = pi_usage_response(input, output, "get_session_stats", "usage-stats").await
    else {
        return Value::Null;
    };
    if stats["tokens"].is_object() || stats["contextUsage"].is_object() || stats["cost"].is_number()
    {
        return stats;
    }
    pi_usage_response(input, output, "get_state", "usage-state")
        .await
        .unwrap_or(Value::Null)
}

async fn pi_usage_response(
    input: &mut ChildStdin,
    output: &mut (impl AsyncBufRead + Unpin),
    command: &str,
    id: &str,
) -> Option<Value> {
    write_json(input, &json!({"type":command,"id":id}))
        .await
        .ok()?;
    let mut line = Vec::new();
    for _ in 0..64 {
        line.clear();
        if read_line(output, &mut line).await.ok()? == 0 {
            return None;
        }
        let Ok(mut frame) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if frame["type"] == "response" && frame["id"] == id && frame["command"] == command {
            return Some(if frame["success"] == true {
                frame["data"].take()
            } else {
                Value::Null
            });
        }
    }
    None
}

async fn send_settlements(
    input: &mut Option<ChildStdin>,
    session: &mut Session,
    settlements: Vec<Settlement>,
) -> Result<(), ProviderError> {
    for settlement in settlements {
        if !settlement.frame.is_null() {
            write_drive_json(input, &settlement.frame).await?;
        }
        session.permission_delivered(settlement, None)?;
    }
    Ok(())
}

async fn write_drive_json(
    input: &mut Option<ChildStdin>,
    frame: &Value,
) -> Result<(), ProviderError> {
    let input = input
        .as_mut()
        .ok_or_else(|| ProviderError::Protocol("provider input has closed".into()))?;
    write_json(input, frame).await
}

pub fn text_input(prompt: &str) -> Value {
    json!([{"type":"text","text":prompt}])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_native_callbacks_keep_compatible_explicit_arguments() {
        let check = |args: &[&str]| {
            claude_add_stdio(&args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>())
        };
        assert!(check(&["--permission-mode", "acceptEdits", "--model", "fixture"]).unwrap());
        assert!(!check(&["--permission-prompt-tool", "stdio"]).unwrap());
        assert!(!check(&["--permission-prompt-tool=stdio"]).unwrap());
        for args in [
            &["--permission-prompt-tool", "other"][..],
            &["--permission-prompts=none"],
            &["--permission-mode", "dontAsk"],
            &["--permission-mode=bypassPermissions"],
            &["--dangerously-skip-permissions"],
            &["--"],
        ] {
            assert!(check(args).is_err());
        }
    }
}
