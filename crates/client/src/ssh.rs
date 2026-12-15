use crate::{Client, Transport, finish};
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
        })
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<()> {
        let output = self.input.as_mut().context("SSH channel is closed")?;
        let sent = write(output, value).await;
        if sent.is_err() {
            self.input.take();
            let _ = self.child.start_kill();
        }
        sent
    }

    pub(crate) async fn receive(&mut self) -> Result<Value> {
        match self.output.next().await {
            Ok(Some(value)) => Ok(value),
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
    write(
        &mut output,
        &json!({"type":"pilsner.ssh.ready","version":1,"serverInfo":client.info}),
    )
    .await?;
    loop {
        tokio::select! {
            incoming=input.next()=>{
                let Some(frame)=incoming? else {
                    client.close().await?;
                    timeout(CLOSE_WAIT,output.shutdown()).await??;
                    return Ok(());
                };
                let msg=&frame["message"];
                ensure!(frame["type"]=="session" && valid_request(msg), "invalid Pilsner SSH request");
                timeout(WRITE_DEADLINE,client.send(frame)).await??;
            }
            received=client.recv()=>{
                let frame=received?;
                write(&mut output,&frame).await?;
            }
        }
    }
}

fn valid_request(msg: &Value) -> bool {
    // Stdio has no background subscription consumer. Keep the allowed operations finite.
    msg.get("subscribe").is_none()
        && msg.get("sync").is_none()
        && msg["requestId"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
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
            }
            Some("fetch_workspace_request") => lookup(msg, "workspaceId"),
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

fn timeline_cursor(msg: &Value) -> bool {
    msg["cursor"]["seq"].as_i64().is_some_and(|n| n >= 0) && lookup(&msg["cursor"], "epoch")
}

fn lookup(msg: &Value, key: &str) -> bool {
    msg[key]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 1024)
}

async fn write(output: &mut (impl AsyncWrite + Unpin), value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_FRAME,
        "Pilsner SSH frame exceeds size limit"
    );
    timeout(WRITE_DEADLINE, async {
        output.write_u32(bytes.len() as u32).await?;
        output.write_all(&bytes).await?;
        output.flush().await
    })
    .await
    .context("Pilsner SSH write timed out")??;
    Ok(())
}

/// Keep partial headers and bodies across cancellation of the read by select.
struct Reader<R> {
    input: R,
    header: [u8; 4],
    position: usize,
    body: Vec<u8>,
    body_pos: usize,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            header: [0; 4],
            position: 0,
            body: Vec::new(),
            body_pos: 0,
        }
    }

    async fn next(&mut self) -> Result<Option<Value>> {
        while self.position < 4 {
            let n = self.input.read(&mut self.header[self.position..]).await?;
            if n == 0 {
                ensure!(self.position == 0, "truncated Pilsner SSH frame header");
                return Ok(None);
            }
            self.position += n;
        }
        let size = u32::from_be_bytes(self.header) as usize;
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
        Ok(Some(serde_json::from_slice(&self.body).map_err(|_| {
            anyhow::anyhow!("invalid Pilsner SSH JSON frame")
        })?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(receive.next().await.unwrap(), Some(json!({})));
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
