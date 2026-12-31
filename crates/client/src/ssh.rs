use crate::{Client, Incoming, Transport, finish};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};
use url::Url;

const MAX_FRAME: usize = 4 * 1024 * 1024;
const BINARY: u32 = 1 << 31;
const WRITE_DEADLINE: Duration = Duration::from_secs(8);
const CLOSE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTarget {
    destination: String,
    port: Option<u16>,
    home: Option<PathBuf>,
}

impl SshTarget {
    /// URI form: ssh://[user@]host[:port][?home=/absolute/remote/home].
    pub fn parse(input: &str) -> Result<Self> {
        ensure!(
            input.len() <= 4096 && !input.chars().any(char::is_control),
            "invalid SSH target URI"
        );
        let url = Url::parse(input).map_err(|_| anyhow::anyhow!("invalid SSH target URI"))?;
        ensure!(
            url.scheme() == "ssh"
                && url.password().is_none()
                && url.fragment().is_none()
                && matches!(url.path(), "" | "/"),
            "invalid SSH target URI"
        );
        let hostname = url.host().context("SSH target has no host")?.to_string();
        let host = hostname
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&hostname);
        ensure!(
            host.parse::<std::net::IpAddr>().is_ok() || safe_name(host),
            "invalid SSH host or config alias"
        );
        let user = url.username();
        ensure!(user.is_empty() || safe_name(user), "invalid SSH user");
        let destination = if user.is_empty() {
            host.to_owned()
        } else {
            format!("{user}@{host}")
        };
        ensure!(url.port() != Some(0), "invalid SSH port");
        let mut home = None;
        for (key, value) in url.query_pairs() {
            ensure!(
                key == "home" && home.is_none(),
                "SSH URI accepts only one home option"
            );
            ensure!(
                value.starts_with('/')
                    && value.len() <= 2048
                    && !value.chars().any(char::is_control),
                "SSH home must be an absolute Unix path without control characters"
            );
            home = Some(PathBuf::from(value.as_ref()));
        }
        Ok(Self {
            destination,
            port: url.port(),
            home,
        })
    }

    fn args(&self) -> Vec<String> {
        let mut args = [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        if let Some(port) = self.port {
            args.extend(["-p".into(), port.to_string()]);
        }
        let mut remote = String::from("pilsner");
        if let Some(home) = &self.home {
            remote.push_str(" --home ");
            remote.push_str(&quote(&home.to_string_lossy()));
        }
        remote.push_str(" ssh-stdio");
        args.extend(["--".into(), self.destination.clone(), remote]);
        args
    }
}

fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) struct Channel {
    input: Option<ChildStdin>,
    output: Reader<ChildStdout>,
    child: Child,
    agent_detach: Option<bool>,
}

impl Channel {
    pub(crate) fn connect(target: &SshTarget, executable: &Path) -> Result<Self> {
        ensure!(
            executable == Path::new("ssh") || executable.is_absolute(),
            "configured SSH executable must be absolute"
        );
        let mut child = Command::new(executable)
            .args(target.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_remove("PILSNER_PASSWORD")
            .kill_on_drop(true)
            .spawn()
            .context("start OpenSSH")?;
        let input = child.stdin.take().context("SSH child has no stdin")?;
        let output = child.stdout.take().context("SSH child has no stdout")?;
        Ok(Self {
            input: Some(input),
            output: Reader::new(output),
            child,
            agent_detach: None,
        })
    }

    pub(crate) async fn enable_terminals(&mut self) -> Result<()> {
        self.send(&terminal_offer()).await?;
        self.output.terminals = true;
        Ok(())
    }

    pub(crate) fn terminals(&self) -> bool {
        self.output.terminals
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<()> {
        ensure!(
            self.terminals() || !terminal_request(&value["message"]),
            "SSH peer does not support terminal frames"
        );
        let msg = &value["message"];
        if msg["type"] == "agent.detach.request" {
            ensure!(
                self.agent_detach == Some(true),
                "SSH peer does not support agent detach"
            );
            ensure!(
                value["type"] == "session" && detach_request(msg),
                "invalid SSH agent detach request"
            );
        }
        self.send_frame(&serde_json::to_vec(value)?, false).await
    }

    pub(crate) async fn send_binary(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.terminals(),
            "SSH peer does not support terminal frames"
        );
        ensure!(terminal_input(bytes), "invalid SSH terminal input frame");
        self.send_frame(bytes, true).await
    }

    async fn send_frame(&mut self, bytes: &[u8], binary: bool) -> Result<()> {
        let output = self.input.as_mut().context("SSH channel is closed")?;
        let sent = write_frame(output, bytes, binary).await;
        if sent.is_err() {
            self.input.take();
            let _ = self.child.start_kill();
        }
        sent
    }

    pub(crate) async fn receive(&mut self) -> Result<Incoming> {
        match self.output.next().await {
            Ok(Some(value)) => {
                // Only the initial readiness record can negotiate detach.
                if self.agent_detach.is_none() {
                    self.agent_detach = Some(matches!(&value, Incoming::Json(ready)
                        if ready["type"] == "pilsner.ssh.ready" && ready["version"] == 1
                        && ready["agentDetach"] == 1
                        && ready["serverInfo"]["features"]["agentDetach"] == true));
                }
                Ok(value)
            }
            Ok(None) => {
                let status = self.child.try_wait().ok().flatten();
                anyhow::bail!(
                    "SSH channel closed{}",
                    status.map_or_else(String::new, |s| format!(" ({s})"))
                )
            }
            Err(error) => {
                self.input.take();
                let _ = self.child.start_kill();
                Err(error)
            }
        }
    }

    pub(crate) async fn close(&mut self) -> Result<()> {
        self.input.take();
        match timeout(CLOSE_WAIT, self.child.wait()).await {
            Ok(result) => {
                result?;
            }
            Err(_) => {
                self.child.kill().await?;
            }
        }
        Ok(())
    }
}

impl Client {
    /// Whether the transport can carry parent detach requests. Host authorization still applies.
    pub fn supports_agent_detach_transport(&self) -> bool {
        match &self.transport {
            Transport::Direct(_) => true,
            Transport::Ssh(channel) => channel.agent_detach == Some(true),
        }
    }
}

fn terminal_offer() -> Value {
    json!({"type":"pilsner.ssh.enable","terminalBinary":1})
}

fn terminal_input(bytes: &[u8]) -> bool {
    match bytes {
        [2, _, data @ ..] => !data.is_empty() && data.len() <= 256 * 1024,
        [3, _, data @ ..] => !data.is_empty() && data.len() <= 256,
        _ => false,
    }
}

/// Forward authenticated local host frames to an OpenSSH stdio session.
/// The caller owns and must initialize the loopback client.
pub async fn serve_ssh_stdio(
    mut client: Client,
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    ensure!(
        matches!(client.transport, Transport::Direct(_)),
        "SSH stdio requires a direct local client"
    );
    let mut input = Reader::new(input);
    let agent_detach = client.info["features"]["agentDetach"] == true;
    if let Some(info) = client.info.as_object_mut() {
        info.remove("pilsnerPairingRelayFingerprint");
    }
    write(
        &mut output,
        &json!({"type":"pilsner.ssh.ready","version":1,"terminalBinary":1,"agentDetach":1,
                "serverInfo":client.info}),
    )
    .await?;
    let mut first = true;
    loop {
        tokio::select! {
            incoming=input.next()=>{
                let Some(frame)=incoming? else {
                    client.close().await?;
                    timeout(CLOSE_WAIT,output.shutdown()).await??;
                    return Ok(());
                };
                let opening = std::mem::take(&mut first);
                match frame {
                    Incoming::Json(frame) if opening && frame == terminal_offer() => {
                        input.terminals = true;
                    }
                    Incoming::Json(frame) => {
                        let msg=&frame["message"];
                        ensure!(frame["type"]=="session" && (valid_request(msg)
                            || (input.terminals && terminal_request(msg))
                            || (agent_detach && detach_request(msg))), "invalid Pilsner SSH request");
                        timeout(WRITE_DEADLINE,client.send(frame)).await??;
                    }
                    Incoming::Binary(bytes) => {
                        ensure!(terminal_input(&bytes), "invalid SSH terminal input frame");
                        timeout(WRITE_DEADLINE,client.send_binary(bytes)).await??;
                    }
                }
            }
            received=client.recv_frame()=>{
                match received? {
                    Incoming::Json(frame) => write(&mut output,&frame).await?,
                    Incoming::Binary(bytes) if input.terminals => {
                        ensure!(matches!(bytes.as_ref(), [1 | 5..=8, _, ..]), "unexpected SSH terminal output");
                        write_frame(&mut output,&bytes,true).await?;
                    }
                    Incoming::Binary(_) => {}
                }
            }
        }
    }
}

fn terminal_request(msg: &Value) -> bool {
    if msg["type"] == "unsubscribe_terminal_request" {
        return lookup(msg, "terminalId");
    }
    correlated(msg)
        && match msg["type"].as_str() {
            Some("create_terminal_request" | "list_terminals_request") => true,
            Some(
                "subscribe_terminal_request"
                | "capture_terminal_request"
                | "kill_terminal_request"
                | "terminal.rename.request",
            ) => lookup(msg, "terminalId"),
            Some("subscription.release.request") => msg["subscriptionId"]
                .as_str()
                .is_some_and(|id| id.starts_with("term_bridge_") && id.len() <= 128),
            _ => false,
        }
}

fn correlated(msg: &Value) -> bool {
    // Directory and timeline subscriptions are not part of the terminal extension.
    msg.get("subscribe").is_none()
        && msg.get("sync").is_none()
        && msg["requestId"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
}

fn detach_request(msg: &Value) -> bool {
    msg["type"] == "agent.detach.request"
        && msg.as_object().is_some_and(|fields| fields.len() == 3)
        && correlated(msg)
        && msg["requestId"].as_str().is_some_and(safe_detach_field)
        && msg["agentId"].as_str().is_some_and(safe_detach_field)
}

fn safe_detach_field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn valid_request(msg: &Value) -> bool {
    correlated(msg)
        && match msg["type"].as_str() {
            Some("pilsner.request") => {
                msg["idempotencyKey"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 256)
                    && msg["action"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s.len() <= 128)
                    && msg["args"].is_object()
            }
            Some("wait_for_finish_request") => {
                msg["agentId"]
                    .as_str()
                    .is_some_and(finish::valid_agent_identifier)
                    && msg.get("timeoutMs").is_none_or(|ms| {
                        ms.as_u64()
                            .is_some_and(|ms| (1..=finish::MAX_TIMEOUT_MS).contains(&ms))
                    })
                    && msg.get("pilsnerRecord").is_none_or(|v| v == true)
                    && msg.get("pilsnerMessageId").is_none_or(|v| {
                        v.as_str()
                            .is_some_and(|id| !id.is_empty() && id.len() <= 256)
                    })
            }
            Some("fetch_workspace_request") => lookup(msg, "workspaceId"),
            Some(
                "workspace.experiment.list.request"
                | "workspace.experiment.create.request"
                | "workspace.experiment.inspect.request"
                | "workspace.experiment.control.request"
                | "workspace.experiment.decision.request",
            ) => experiment_request(msg),
            Some("fetch_agent_request") => lookup(msg, "agentId"),
            Some("fetch_agents_request" | "fetch_workspaces_request") => {
                msg["page"]["limit"]
                    .as_u64()
                    .is_some_and(|n| (1..=200).contains(&n))
                    && msg["page"].get("cursor").is_none_or(|s| {
                        s.as_str()
                            .is_some_and(|s| !s.is_empty() && s.len() <= 65_536)
                    })
            }
            Some("fetch_agent_timeline_request") => {
                lookup(msg, "agentId")
                    && msg.get("wholeTurns").is_none()
                    && match msg["direction"].as_str() {
                        Some("tail") => {
                            msg["projection"] == "projected" && msg.get("cursor").is_none()
                        }
                        Some("before") => msg["projection"] == "projected" && timeline_cursor(msg),
                        Some("after") => {
                            msg["logActivity"] == true
                                && msg["projection"] == "canonical"
                                && timeline_cursor(msg)
                        }
                        _ => false,
                    }
                    && msg["limit"]
                        .as_u64()
                        .is_some_and(|n| (1..=100).contains(&n))
            }
            Some("usage.list_reports.request" | "schedule/list") => true,
            Some(
                "schedule/inspect" | "schedule/logs" | "schedule/pause" | "schedule/resume"
                | "schedule/update" | "schedule/delete" | "schedule/run-once",
            ) => lookup(msg, "scheduleId"),
            Some("schedule/create") => {
                msg["prompt"].as_str().is_some_and(|s| !s.trim().is_empty())
                    && msg["cadence"].is_object()
                    && msg["target"].is_object()
                    && msg.get("runOnCreate").is_none_or(Value::is_boolean)
            }
            _ => false,
        }
}

fn experiment_request(msg: &Value) -> bool {
    let (required, optional): (&[&str], &[&str]) = match msg["type"].as_str() {
        Some("workspace.experiment.list.request") => (&["workspaceId"], &[]),
        Some("workspace.experiment.create.request") => (&["definition"], &[]),
        Some("workspace.experiment.inspect.request") => (&["experimentId"], &["runId"]),
        Some("workspace.experiment.control.request") => (
            &["experimentId", "action", "targetHostId"],
            &["runId", "expectedRevision"],
        ),
        Some("workspace.experiment.decision.request") => (
            &["runId", "decision", "reason", "idempotencyKey"],
            &["sweepDigest"],
        ),
        _ => return false,
    };
    msg.as_object().is_some_and(|fields| {
        required.iter().all(|key| fields.contains_key(*key))
            && fields.keys().all(|key| {
                matches!(key.as_str(), "type" | "requestId")
                    || required.contains(&key.as_str())
                    || optional.contains(&key.as_str())
            })
    }) && serde_json::to_vec(msg).is_ok_and(|bytes| bytes.len() <= 32 * 1024)
        && [
            "experimentId",
            "targetHostId",
            "workspaceId",
            "runId",
            "idempotencyKey",
        ]
        .iter()
        .all(|key| msg.get(*key).is_none_or(|_| lookup(msg, key)))
        && msg.get("sweepDigest").is_none_or(|digest| {
            digest
                .as_str()
                .is_some_and(|text| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        && msg.get("definition").is_none_or(|definition| {
            lookup(definition, "targetHostId") && lookup(definition, "workspaceId")
        })
}

fn timeline_cursor(msg: &Value) -> bool {
    msg["cursor"]["seq"].as_i64().is_some_and(|n| n >= 0) && lookup(&msg["cursor"], "epoch")
}

fn lookup(msg: &Value, key: &str) -> bool {
    msg[key]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 1024)
}

async fn write(output: &mut (impl AsyncWrite + Unpin), value: &Value) -> Result<()> {
    write_frame(output, &serde_json::to_vec(value)?, false).await
}

async fn write_frame(
    output: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
    binary: bool,
) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_FRAME,
        "Pilsner SSH frame exceeds size limit"
    );
    timeout(WRITE_DEADLINE, async {
        let length = bytes.len() as u32 | if binary { BINARY } else { 0 };
        output.write_u32(length).await?;
        output.write_all(bytes).await?;
        output.flush().await
    })
    .await
    .context("Pilsner SSH write timed out")??;
    Ok(())
}

/// Keep partial headers and bodies across cancellation of the read by select.
struct Reader<R> {
    input: R,
    terminals: bool,
    header: [u8; 4],
    position: usize,
    body: Vec<u8>,
    body_pos: usize,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            terminals: false,
            header: [0; 4],
            position: 0,
            body: Vec::new(),
            body_pos: 0,
        }
    }

    async fn next(&mut self) -> Result<Option<Incoming>> {
        while self.position < 4 {
            let n = self.input.read(&mut self.header[self.position..]).await?;
            if n == 0 {
                ensure!(self.position == 0, "truncated Pilsner SSH frame header");
                return Ok(None);
            }
            self.position += n;
        }
        let header = u32::from_be_bytes(self.header);
        let binary = header & BINARY != 0;
        ensure!(
            !binary || self.terminals,
            "SSH binary frames were not negotiated"
        );
        let size = (header & !BINARY) as usize;
        ensure!(
            (1..=MAX_FRAME).contains(&size),
            "invalid Pilsner SSH frame length"
        );
        if self.body.len() != size {
            self.body.resize(size, 0);
        }
        while self.body_pos < size {
            let n = self.input.read(&mut self.body[self.body_pos..]).await?;
            ensure!(n > 0, "truncated Pilsner SSH frame");
            self.body_pos += n;
        }
        self.position = 0;
        self.body_pos = 0;
        if binary {
            Ok(Some(Incoming::Binary(
                std::mem::take(&mut self.body).into(),
            )))
        } else {
            Ok(Some(Incoming::Json(
                serde_json::from_slice(&self.body)
                    .map_err(|_| anyhow::anyhow!("invalid Pilsner SSH JSON frame"))?,
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experiment_bridge_accepts_only_bounded_correlated_frames() {
        let inspect = json!({"type":"workspace.experiment.inspect.request","requestId":"request",
            "experimentId":"experiment","runId":"specific-run"});
        assert!(valid_request(&inspect));
        for (field, value) in [
            ("runId", json!("")),
            ("subscribe", json!({})),
            ("workspaceId", json!("another")),
        ] {
            let mut invalid = inspect.clone();
            invalid[field] = value;
            assert!(!valid_request(&invalid));
        }
        assert!(!valid_request(
            &json!({"type":"workspace.experiment.control.request","requestId":"key",
            "experimentId":"experiment","action":"launch"})
        ));
        assert!(!valid_request(
            &json!({"type":"workspace.experiment.create.request","requestId":"key",
            "definition":{"workspaceId":"workspace","targetHostId":"host","objective":"x".repeat(32768)}})
        ));
        assert!(!valid_request(
            &json!({"type":"workspace.experiment.metric.record.request","requestId":"key"})
        ));
    }

    #[test]
    fn stdio_only_accepts_bounded_pages_and_correlated_one_shot_operations() {
        let directory =
            json!({"type":"fetch_agents_request","requestId":"dir","page":{"limit":200}});
        let history = json!({"type":"fetch_agent_timeline_request","requestId":"history",
            "projection":"projected","agentId":"agent","direction":"before","limit":100,
            "cursor":{"epoch":"original","seq":10}});
        let operation = json!({"type":"schedule/run-once","requestId":"manual","scheduleId":"job"});
        for valid in [&directory, &history, &operation] {
            assert!(valid_request(valid));
            for (field, value) in [
                ("subscribe", json!({})),
                ("sync", json!(true)),
                ("requestId", json!(" ")),
            ] {
                let mut invalid = valid.clone();
                invalid[field] = value;
                assert!(!valid_request(&invalid));
            }
        }
        for page in [
            json!({"limit":201}),
            json!({"limit":0}),
            json!({"limit":5,"cursor":[]}),
        ] {
            let mut invalid = directory.clone();
            invalid["page"] = page;
            assert!(!valid_request(&invalid));
        }
        for (field, value) in [
            ("limit", json!(101)),
            ("cursor", json!({"seq":-1,"epoch":"a"})),
            ("wholeTurns", json!(true)),
            ("direction", json!("after")),
            ("projection", json!("canonical")),
        ] {
            let mut invalid = history.clone();
            invalid[field] = value;
            assert!(!valid_request(&invalid));
        }
        assert!(!valid_request(
            &json!({"type":"schedule/create","requestId":"empty"})
        ));
        assert!(!valid_request(
            &json!({"type":"schedule/delete","requestId":"empty","scheduleId":""})
        ));
        assert!(!valid_request(
            &json!({"type":"schedule/bulk","requestId":"unknown"})
        ));
    }

    #[test]
    fn parent_detach_only_accepts_bounded_correlated_requests() {
        let request =
            json!({"type":"agent.detach.request","requestId":"detach","agentId":"agt_fixture"});
        assert!(detach_request(&request));
        assert!(!valid_request(&request));
        for (key, value) in [
            ("agentId", json!("")),
            ("agentId", json!(" agt_fixture")),
            ("agentId", json!("x".repeat(257))),
            ("requestId", json!("line\nbreak")),
            ("workspaceId", json!("ws_injected")),
            ("agentIds", json!(["agt_fixture"])),
            ("subscribe", json!({})),
        ] {
            let mut malformed = request.clone();
            malformed[key] = value;
            assert!(!detach_request(&malformed));
        }
    }

    #[test]
    fn ssh_destinations_reject_unsafe_arguments_and_quote_only_remote_home() {
        let t = SshTarget::parse("ssh://dev@fixture:4122?home=%2Ftmp%2Fremote%20%27home").unwrap();
        let args = t.args();
        assert!(args.windows(2).any(|p| p == ["-p", "4122"]));
        assert!(
            args.windows(2)
                .any(|p| p == ["-o", "StrictHostKeyChecking=yes"])
        );
        assert_eq!(
            &args[args.len() - 3..],
            &[
                "--",
                "dev@fixture",
                "pilsner --home '/tmp/remote '\"'\"'home' ssh-stdio"
            ]
        );
        assert!(SshTarget::parse("ssh://[::1]:22/").is_ok());
        for uri in [
            "ssh://-o",
            "ssh://user:password@host",
            "ssh://alias#x",
            "ssh://alias?home=/x&home=/y",
            "ssh://alias?command=sh",
            "ssh://alias?home=relative",
            "ssh://alias/other",
            "ssh://alias?home=%2Fx%0Aother",
        ] {
            assert!(SshTarget::parse(uri).is_err(), "{uri}");
        }
    }

    #[tokio::test]
    async fn binary_frames_require_negotiation_and_survive_an_interrupted_read() {
        let (mut tx, rx) = tokio::io::duplex(32);
        let mut legacy = Reader::new(rx);
        tx.write_u32(BINARY | 4).await.unwrap();
        assert!(
            legacy
                .next()
                .await
                .unwrap_err()
                .to_string()
                .contains("not negotiated")
        );

        let (mut tx, rx) = tokio::io::duplex(32);
        let mut reader = Reader::new(rx);
        reader.terminals = true;
        tx.write_u32(BINARY | 4).await.unwrap();
        tx.write_all(&[1, 7]).await.unwrap();
        assert!(
            timeout(Duration::from_millis(10), reader.next())
                .await
                .is_err()
        );
        tx.write_all(&[0, 255]).await.unwrap();
        write(&mut tx, &json!({"ok":true})).await.unwrap();
        assert_eq!(
            reader.next().await.unwrap(),
            Some(Incoming::Binary(vec![1, 7, 0, 255].into()))
        );
        assert_eq!(
            reader.next().await.unwrap(),
            Some(Incoming::Json(json!({"ok":true})))
        );
        tx.write_u32(BINARY | (MAX_FRAME as u32 + 1)).await.unwrap();
        assert!(
            reader
                .next()
                .await
                .unwrap_err()
                .to_string()
                .contains("length")
        );
    }

    #[tokio::test]
    async fn bounded_reader_survives_partial_reads_and_refuses_oversized_frames() {
        let (mut tx, rx) = tokio::io::duplex(32);
        let mut receive = Reader::new(rx);
        tx.write_all(&[0, 0]).await.unwrap();
        assert!(
            timeout(Duration::from_millis(10), receive.next())
                .await
                .is_err()
        );
        tx.write_all(&[0, 2, b'{']).await.unwrap();
        assert!(
            timeout(Duration::from_millis(10), receive.next())
                .await
                .is_err()
        );
        tx.write_all(b"}").await.unwrap();
        assert_eq!(
            receive.next().await.unwrap(),
            Some(Incoming::Json(json!({})))
        );
        tx.write_u32((MAX_FRAME + 1) as u32).await.unwrap();
        assert!(
            receive
                .next()
                .await
                .unwrap_err()
                .to_string()
                .contains("length")
        );
    }
}
