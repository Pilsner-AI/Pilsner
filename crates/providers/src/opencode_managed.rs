//! OpenCode 2.7 native background jobs through an owned loopback service.
use crate::{
    LaunchRequest, ProviderControl, ProviderError, ProviderEvent, ProviderJob, ProviderRun,
    mcp_servers::PrivateMcp,
    opencode::{session_id, split_run_agent},
    process::{Control, Operation, provider_command, read_line},
    protocol::Session,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};

const API_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_secs(2);
const MAX_RESPONSE: u64 = 256 * 1024;

struct Service {
    process: Child,
    state: tempfile::TempDir,
    endpoint: String,
    password: String,
    redactions: PrivateMcp,
}

fn invalid() -> ProviderError {
    ProviderError::Protocol("could not verify the private OpenCode service response".into())
}

fn job_id(id: &str) -> bool {
    id.starts_with("sh_")
        && (4..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn observed_job<'a>(frame: &'a Value, owner: &str) -> Option<&'a str> {
    let part = &frame["part"];
    if frame["type"] != "tool_use"
        || frame["sessionID"] != owner
        || part["sessionID"] != owner
        || part["tool"] != "shell"
        || part["state"]["status"] != "completed"
    {
        return None;
    }
    let metadata = &part["state"]["metadata"]["metadata"];
    (metadata["status"] == "running")
        .then(|| metadata["shellID"].as_str().filter(|id| job_id(id)))
        .flatten()
}

fn owned_jobs(data: Value, owner: &str) -> Result<BTreeMap<String, ProviderJob>, ProviderError> {
    let rows = data["data"]
        .as_array()
        .filter(|rows| rows.len() <= 64)
        .ok_or_else(invalid)?;
    let mut jobs = BTreeMap::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .filter(|id| job_id(id))
            .ok_or_else(invalid)?;
        if row["sessionID"] != owner
            || row["kind"] != "shell"
            || row["status"] != "running"
            || row["shellID"] != id
        {
            return Err(invalid());
        }
        let command = row["command"].as_str().ok_or_else(invalid)?;
        let command = command.chars().take(512).collect::<String>();
        if jobs
            .insert(
                id.into(),
                ProviderJob {
                    id: id.into(),
                    kind: "shell".into(),
                    // Other workspace readers see the description. OpenCode titles can echo commands.
                    description: Some("OpenCode background shell".into()),
                    owned_command: Some(command),
                },
            )
            .is_some()
        {
            return Err(invalid());
        }
    }
    Ok(jobs)
}

impl Service {
    async fn start(request: &LaunchRequest) -> Result<Self, ProviderError> {
        let state = tempfile::Builder::new()
            .prefix("pilsner-opencode-")
            .tempdir()?;
        let (mut cmd, program) = provider_command(request)?;
        let mut process = cmd
            .env("PWD", &request.cwd)
            .env("XDG_STATE_HOME", state.path())
            // Let OpenCode generate the credential. Its subprocesses should
            // not inherit a credential to their own controlling server.
            .env_remove("OPENCODE_SERVER_USERNAME")
            .env_remove("OPENCODE_SERVER_PASSWORD")
            .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| ProviderError::Spawn { program, source })?;
        let stdout = process.stdout.take().ok_or_else(invalid)?;
        let mut out = BufReader::new(stdout.take(256));
        let mut line = Vec::new();
        timeout(API_TIMEOUT, read_line(&mut out, &mut line))
            .await
            .map_err(|_| ProviderError::Timeout)??;
        let port = std::str::from_utf8(&line)
            .ok()
            .and_then(|line| {
                line.trim_end()
                    .strip_prefix("server listening on http://127.0.0.1:")
            })
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|port| *port > 0)
            .ok_or_else(invalid)?;
        line.clear();
        timeout(API_TIMEOUT, read_line(&mut out, &mut line))
            .await
            .map_err(|_| ProviderError::Timeout)??;
        let password = std::str::from_utf8(&line)
            .ok()
            .and_then(|line| line.trim_end().strip_prefix("server password "))
            .filter(|value| {
                value.len() == 43
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .ok_or_else(invalid)?
            .to_owned();
        // Keep the pipe open without retaining or logging later service output.
        let mut stdout = out.into_inner().into_inner();
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        });
        let mut redactions = PrivateMcp::default();
        redactions.remember(&password);
        for secret in [&password, &format!("opencode:{password}")] {
            let encoded = STANDARD.encode(secret);
            redactions.remember(&encoded);
            redactions.remember(encoded.trim_end_matches('='));
        }
        let service = Self {
            process,
            state,
            endpoint: format!("http://127.0.0.1:{port}"),
            password,
            redactions,
        };
        let _ = service.api(request, "GET", "/api/experimental/job").await?;
        Ok(service)
    }

    fn command(
        &self,
        request: &LaunchRequest,
    ) -> Result<(Command, std::path::PathBuf), ProviderError> {
        let (mut cmd, program) = provider_command(request)?;
        cmd.arg("--server")
            .arg(&self.endpoint)
            .env("PWD", &request.cwd)
            .env("XDG_STATE_HOME", self.state.path())
            .env("OPENCODE_SERVER_USERNAME", "opencode")
            .env("OPENCODE_SERVER_PASSWORD", &self.password)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok((cmd, program))
    }

    async fn api(
        &self,
        request: &LaunchRequest,
        method: &str,
        path: &str,
    ) -> Result<Vec<u8>, ProviderError> {
        let (mut cmd, program) = self.command(request)?;
        let mut child = cmd
            .args(["api", method, path])
            .spawn()
            .map_err(|source| ProviderError::Spawn { program, source })?;
        timeout(API_TIMEOUT, async {
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .ok_or_else(invalid)?
                .take(MAX_RESPONSE + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() as u64 > MAX_RESPONSE || !child.wait().await?.success() {
                return Err(invalid());
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| ProviderError::Timeout)?
    }

    async fn jobs(
        &self,
        request: &LaunchRequest,
        owner: &str,
    ) -> Result<BTreeMap<String, ProviderJob>, ProviderError> {
        if !session_id(owner) {
            return Err(invalid());
        }
        let path = format!("/api/experimental/job?sessionID={owner}&kind=shell&status=running");
        let bytes = self.api(request, "GET", &path).await?;
        owned_jobs(self.frame(&bytes)?, owner)
    }

    fn frame(&self, bytes: &[u8]) -> Result<Value, ProviderError> {
        let mut value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        self.redactions.redact(&mut value);
        Ok(value)
    }

    async fn verify_owner(&self, request: &LaunchRequest, id: &str) -> Result<(), ProviderError> {
        if !session_id(id) {
            return Err(invalid());
        }
        let bytes = self
            .api(request, "GET", &format!("/api/session/{id}"))
            .await?;
        let info: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let directory = info
            .pointer("/data/location/directory")
            .and_then(Value::as_str)
            .filter(|directory| Path::new(directory).is_absolute())
            .ok_or_else(invalid)?;
        if info["data"]["id"] != id
            || tokio::fs::canonicalize(directory).await?
                != tokio::fs::canonicalize(&request.cwd).await?
        {
            return Err(invalid());
        }
        Ok(())
    }

    async fn stop(
        &self,
        request: &LaunchRequest,
        owner: &str,
        id: &str,
    ) -> Result<BTreeMap<String, ProviderJob>, ProviderError> {
        if !job_id(id) || !self.jobs(request, owner).await?.contains_key(id) {
            return Err(ProviderError::Unsupported(
                "stopping an unowned or stale OpenCode job",
            ));
        }
        self.api(
            request,
            "POST",
            &format!("/api/experimental/job/{id}/cancel?quiet=true"),
        )
        .await?;
        let after = self.jobs(request, owner).await?;
        if after.contains_key(id) {
            return Err(ProviderError::Protocol(
                "OpenCode did not confirm the selected job stopped".into(),
            ));
        }
        Ok(after)
    }

    fn turn(&self, request: &LaunchRequest) -> Result<Turn, ProviderError> {
        let (mut cmd, program) = self.command(request)?;
        cmd.args(["run", "--format", "json"]);
        if let Some(agent) = split_run_agent(&request.args).1 {
            cmd.args(["--agent", agent]);
        }
        if let Some(id) = &request.session_id {
            cmd.arg("--session").arg(id);
        }
        if let Some(model) = &request.model {
            cmd.arg("--model").arg(model);
        }
        let mut child = cmd
            .arg("--")
            .arg(&request.prompt)
            .spawn()
            .map_err(|source| ProviderError::Spawn { program, source })?;
        let output = BufReader::new(child.stdout.take().ok_or_else(invalid)?);
        let mut session = Session::new(request.clone(), None, None);
        session.opencode_v2 = true;
        Ok(Turn {
            child,
            output,
            session,
            deadline: request.timeout.map(|d| Instant::now() + d),
        })
    }
}

struct Turn {
    child: Child,
    output: BufReader<ChildStdout>,
    session: Session,
    deadline: Option<Instant>,
}

async fn tick(at: Option<Instant>) {
    if let Some(at) = at {
        sleep_until(at).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn publish(
    events: &mpsc::Sender<ProviderEvent>,
    jobs: &BTreeMap<String, ProviderJob>,
) -> Result<(), ProviderError> {
    send(
        events,
        ProviderEvent::BackgroundWork {
            items: jobs.values().cloned().collect(),
        },
    )
    .await
}

async fn send(
    events: &mpsc::Sender<ProviderEvent>,
    event: ProviderEvent,
) -> Result<(), ProviderError> {
    timeout(API_TIMEOUT, events.send(event))
        .await
        .map_err(|_| ProviderError::Timeout)?
        .map_err(|_| ProviderError::Closed)
}

async fn reap(child: &mut Child) -> Result<(), ProviderError> {
    if child.try_wait()?.is_none() {
        child.start_kill()?;
        timeout(API_TIMEOUT, child.wait())
            .await
            .map_err(|_| ProviderError::Timeout)??;
    }
    Ok(())
}

pub(crate) async fn launch(request: LaunchRequest) -> Result<ProviderRun, ProviderError> {
    if request
        .session_id
        .as_deref()
        .is_some_and(|sid| !session_id(sid))
    {
        return Err(invalid());
    }
    let service = Service::start(&request).await?;
    if let Some(owner) = request.session_id.as_deref() {
        service.verify_owner(&request, owner).await?;
    }
    let first = service.turn(&request)?;
    let (events, receiver) = mpsc::channel(128);
    let (sender, control) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut request = request;
        let mut service = service;
        let mut owned = BTreeSet::new();
        let mut turn = Some(first);
        let result = run(
            &mut service,
            &mut request,
            &mut turn,
            &events,
            control,
            &mut owned,
        )
        .await;
        // Shutdown waits on the terminal event. An accepted cancellation is not
        // evidence that the reader, jobs, or their private service have exited.
        let reader_result = match turn.as_mut() {
            Some(active) => reap(&mut active.child).await,
            None => Ok(()),
        };
        // Best effort on owner loss; never act on a job outside the native, owner-filtered roster.
        if let Some(owner) = request.session_id.as_deref() {
            let cleanup = async {
                for id in &owned {
                    let _ = service.stop(&request, owner, id).await;
                }
            };
            let _ = timeout(API_TIMEOUT, cleanup).await;
        }
        let service_result = reap(&mut service.process).await;
        let terminal = match reader_result.and(service_result).and(result) {
            Ok(event) => event,
            Err(ProviderError::Closed) => return,
            Err(error) => ProviderEvent::Failed {
                message: error.to_string(),
            },
        };
        let _ = publish(&events, &BTreeMap::new()).await;
        let _ = send(&events, terminal).await;
    });
    Ok(ProviderRun {
        events: receiver,
        control: ProviderControl(sender),
    })
}

async fn run(
    service: &mut Service,
    request: &mut LaunchRequest,
    turn: &mut Option<Turn>,
    events: &mpsc::Sender<ProviderEvent>,
    mut control: mpsc::Receiver<Control>,
    owned: &mut BTreeSet<String>,
) -> Result<ProviderEvent, ProviderError> {
    let mut live = BTreeMap::new();
    let mut poll = None;
    let mut poll_failures = 0u8;
    let mut line = Vec::new();
    loop {
        let deadline = turn.as_ref().and_then(|t| t.deadline);
        tokio::select! {
            _ = events.closed() => return Err(ProviderError::Closed),
            _ = service.process.wait() => return Err(invalid()),
            _ = tick(deadline) => return Err(ProviderError::Timeout),
            _ = tick(poll) => {
                let owner = request.session_id.as_deref().ok_or_else(invalid)?;
                let observed = match service.jobs(request, owner).await {
                    Ok(jobs) => jobs,
                    Err(_) if poll_failures < 2 && service.process.try_wait()?.is_none() => {
                        poll_failures += 1;
                        poll = Some(Instant::now() + POLL);
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                poll_failures = 0;
                // Polling while idle/starting a follow-up can only retire owned IDs.
                for id in live.keys().filter(|id| !observed.contains_key(*id)) {
                    owned.remove(id);
                }
                let previous = live.len();
                live.retain(|id, _| observed.contains_key(id));
                if live.len() != previous {
                    publish(events, &live).await?;
                }
                // The runtime releases a parked service on the empty update.
                // Until then a racing follow-up must still be accepted exactly once.
                poll = (!live.is_empty()).then(|| Instant::now() + POLL);
            }
            control_message = control.recv() => {
                let Some(Control { op, reply }) = control_message else { return Err(ProviderError::Closed); };
                match op {
                    Operation::ContinueBackground(prompt, images) if turn.is_none() && images.is_empty() => {
                        request.prompt = prompt;
                        match service.turn(request) {
                            Ok(next) => { *turn = Some(next); let _ = reply.send(Ok(())); }
                            Err(error) => { let _ = reply.send(Err(error)); return Err(ProviderError::Closed); }
                        }
                    }
                    Operation::StopNativeJob(id) if live.contains_key(&id) => {
                        let owner = request.session_id.as_deref().ok_or_else(invalid)?;
                        match service.stop(request, owner, &id).await {
                            Ok(after) => {
                                poll_failures = 0;
                                live.retain(|id, _| after.contains_key(id));
                                owned.retain(|id| after.contains_key(id));
                                publish(events, &live).await?;
                                poll = (!live.is_empty()).then(|| Instant::now() + POLL);
                                let _ = reply.send(Ok(()));
                            }
                            Err(error) => { let _ = reply.send(Err(error)); }
                        }
                    }
                    Operation::Cancel if turn.is_some() => {
                        let _ = reply.send(Ok(()));
                        return Ok(ProviderEvent::Cancelled);
                    }
                    _ => { let _ = reply.send(Err(ProviderError::Unsupported("this operation on a managed OpenCode turn"))); }
                }
            }
            read = async {
                match turn.as_mut() {
                    Some(turn) => read_line(&mut turn.output, &mut line).await,
                    None => std::future::pending().await,
                }
            } => {
                let active = turn.as_mut().expect("active turn with output");
                let done = if read? == 0 {
                    let status = timeout(API_TIMEOUT, active.child.wait()).await.map_err(|_| ProviderError::Timeout)??;
                    if !status.success() || !active.session.exit_is_complete() { return Err(invalid()); }
                    true
                } else if line.iter().all(u8::is_ascii_whitespace) {
                    line.clear();
                    continue;
                } else {
                    let frame = service.frame(&line)?;
                    line.clear();
                    let background_wait = active.session.exit_is_complete()
                        && frame["type"] == "background_wait"
                        && active.session.opencode_session_id().is_some_and(|id| frame["sessionID"] == id);
                    if let Some(id) = active.session.opencode_session_id()
                        .and_then(|owner| observed_job(&frame, owner))
                    {
                        if owned.len() >= 64 && !owned.contains(id) { return Err(invalid()); }
                        owned.insert(id.to_owned());
                    }
                    let step = active.session.process(frame)?;
                    request.session_id = active.session.opencode_session_id().map(str::to_owned);
                    for event in step.events { send(events, event).await?; }
                    if let Some(event) = step.terminal {
                        return Ok(event);
                    }
                    background_wait
                };
                if done {
                    let owner = request.session_id.as_deref().ok_or_else(invalid)?;
                    service.verify_owner(request, owner).await?;
                    live = service.jobs(request, owner).await?;
                    live.retain(|id, _| owned.contains(id));
                    owned.retain(|id| live.contains_key(id));
                    // Detach the waiting reader without invoking its session-wide SIGTERM handler.
                    reap(&mut active.child).await?;
                    turn.take();
                    if live.is_empty() { return Ok(ProviderEvent::Completed); }
                    poll_failures = 0;
                    publish(events, &live).await?;
                    send(events, ProviderEvent::Completed).await?;
                    poll = Some(Instant::now() + POLL);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{observed_job, owned_jobs};
    use serde_json::json;

    #[test]
    fn jobs_require_a_native_receipt_and_matching_roster_owner() {
        let mut frame = json!({
            "type": "tool_use", "sessionID": "ses_owner",
            "part": { "sessionID": "ses_owner", "tool": "shell", "state": {
                "status": "completed", "metadata": { "metadata": {
                    "status": "running", "shellID": "sh_selected"
                }}
            }}
        });
        assert_eq!(observed_job(&frame, "ses_owner"), Some("sh_selected"));
        frame["part"]["sessionID"] = json!("ses_other");
        assert_eq!(observed_job(&frame, "ses_owner"), None);
        let mut data = json!({"data": [{
            "sessionID": "ses_owner", "id": "sh_selected", "shellID": "sh_selected",
            "kind": "shell", "status": "running", "command": "sleep 5"
        }]});
        for title in [json!(null), json!("sleep 5")] {
            data["data"][0]["title"] = title;
            let jobs = owned_jobs(data.clone(), "ses_owner").unwrap();
            let job = &jobs["sh_selected"];
            assert_eq!(job.owned_command.as_deref(), Some("sleep 5"));
            assert_eq!(
                job.description.as_deref(),
                Some("OpenCode background shell")
            );
        }
        assert!(owned_jobs(data.clone(), "ses_other").is_err());
        data["data"][0]["shellID"] = json!("sh_other");
        assert!(owned_jobs(data, "ses_owner").is_err());
    }
}
