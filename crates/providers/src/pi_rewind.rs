//! Verify Pi's native session branch without prompting the model.
use crate::{LaunchRequest, ProviderError, process::provider_command};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    time::timeout,
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_MESSAGES: usize = 512;
const MAX_ENTRIES: usize = 4096;
const DEADLINE: Duration = Duration::from_secs(10);

type Result<T> = std::result::Result<T, ProviderError>;

fn invalid(message: &'static str) -> ProviderError {
    ProviderError::Protocol(message.into())
}

pub enum PiRewind {
    Empty,
    Saved(String),
}

pub enum PiRewindOutcome {
    Confirmed(PiRewind),
    Rejected(ProviderError),
    Unknown,
}

fn env_path(request: &LaunchRequest, key: &str) -> Option<PathBuf> {
    request
        .env
        .get(key)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(key).map(PathBuf::from))
        .filter(|p| !p.as_os_str().is_empty())
}

async fn session_directory(request: &LaunchRequest) -> Result<PathBuf> {
    let mut found = None;
    let mut args = request.args.iter();
    while let Some(arg) = args.next() {
        let value = if arg == "--session-dir" {
            Some(
                args.next()
                    .ok_or_else(|| invalid("Pi session directory is missing"))?
                    .as_str(),
            )
        } else {
            arg.strip_prefix("--session-dir=")
        };
        if let Some(value) = value {
            if found.replace(PathBuf::from(value)).is_some() {
                return Err(invalid("Pi session directory is ambiguous"));
            }
        }
    }
    let path =
        if let Some(path) = found.or_else(|| env_path(request, "PI_CODING_AGENT_SESSION_DIR")) {
            path
        } else {
            let root = env_path(request, "PI_CODING_AGENT_DIR")
                .or_else(|| {
                    env_path(request, "HOME")
                        .or_else(|| env_path(request, "USERPROFILE"))
                        .map(|p| p.join(".pi/agent"))
                })
                .ok_or_else(|| invalid("Pi session account is unavailable"))?;
            let cwd = request
                .cwd
                .to_str()
                .ok_or_else(|| invalid("Invalid Pi checkout path"))?;
            let safe = cwd
                .strip_prefix(['/', '\\'])
                .unwrap_or(cwd)
                .replace(['/', '\\', ':'], "-");
            root.join("sessions").join(format!("--{safe}--"))
        };
    if !path.is_absolute() {
        return Err(invalid("Pi rewind requires an absolute session directory"));
    }
    Ok(tokio::fs::canonicalize(path).await?)
}

fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}

fn file_id(path: &Path) -> Option<&str> {
    let (time, id) = path.file_stem()?.to_str()?.rsplit_once('_')?;
    (!time.is_empty() && time.len() <= 64 && uuid(id)).then_some(id)
}

fn candidate(path: &Path, directory: &Path) -> Result<()> {
    if path.parent() != Some(directory)
        || path.extension().and_then(|s| s.to_str()) != Some("jsonl")
        || file_id(path).is_none()
    {
        return Err(invalid(
            "Pi session is outside the configured account or checkout",
        ));
    }
    Ok(())
}

struct Saved {
    id: String,
    bytes: Vec<u8>,
    messages: Vec<Value>,
    prompts: Vec<String>,
}

async fn read_saved(
    path: &Path,
    directory: &Path,
    cwd: &Path,
    parent: Option<&Path>,
) -> Result<Saved> {
    candidate(path, directory)?;
    let metadata = tokio::fs::symlink_metadata(path).await?;
    if !metadata.is_file()
        || metadata.len() > MAX_BYTES as u64
        || tokio::fs::canonicalize(path).await? != path
    {
        return Err(invalid("Pi session file is not a bounded regular file"));
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_BYTES || !bytes.ends_with(b"\n") {
        return Err(invalid("Pi session history is incomplete"));
    }
    let mut lines = bytes[..bytes.len() - 1].split(|b| *b == b'\n');
    let first = lines.next().unwrap_or_default();
    let header: Value =
        serde_json::from_slice(first).map_err(|_| invalid("Cannot read Pi session header"))?;
    let id = header["id"]
        .as_str()
        .filter(|id| uuid(id))
        .ok_or_else(|| invalid("Invalid Pi session ID"))?;
    if header["type"] != "session"
        || header["version"] != 3
        || header["cwd"].as_str().map(Path::new) != Some(cwd)
        || file_id(path) != Some(id)
        || parent
            .is_some_and(|parent| header["parentSession"].as_str().map(Path::new) != Some(parent))
    {
        return Err(invalid(
            "Pi session header does not match the expected account and checkout",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut previous = Value::Null;
    let mut messages = Vec::new();
    let mut prompts = Vec::new();
    for (index, line) in lines.enumerate() {
        if index == MAX_ENTRIES {
            return Err(invalid("Pi session has too many saved entries"));
        }
        let mut row: Value =
            serde_json::from_slice(line).map_err(|_| invalid("Malformed Pi session entry"))?;
        let kind = row["type"]
            .as_str()
            .filter(|kind| !kind.is_empty() && *kind != "session")
            .ok_or_else(|| invalid("Invalid Pi session entry type"))?;
        let entry = row["id"]
            .as_str()
            .filter(|entry| {
                !entry.is_empty()
                    && entry.len() <= 128
                    && entry
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    && seen.insert(entry.to_string())
            })
            .ok_or_else(|| invalid("Invalid Pi session entry identity"))?;
        if row.get("parentId") != Some(&previous) {
            return Err(invalid("Pi session has an ambiguous branch"));
        }
        previous = json!(entry);
        if kind == "message" {
            if row["message"]["role"] == "user" {
                prompts.push(entry.to_owned());
            }
            if messages.len() == MAX_MESSAGES || !row["message"].is_object() {
                return Err(invalid("Invalid Pi saved message history"));
            }
            messages.push(row["message"].take());
        }
    }
    Ok(Saved {
        id: id.into(),
        bytes,
        messages,
        prompts,
    })
}

struct Rpc {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    seq: u32,
}

impl Rpc {
    async fn start(request: &LaunchRequest, session: &Path, directory: &Path) -> Result<Self> {
        let (mut command, program) = provider_command(request)?;
        command
            .args([
                "--offline",
                "--no-extensions",
                "--no-skills",
                "--no-prompt-templates",
                "--no-themes",
                "--no-context-files",
                "--no-tools",
                "--mode",
                "rpc",
                "--session",
            ])
            .arg(session)
            .arg("--session-dir")
            .arg(directory);
        if let Some(model) = &request.model {
            command.arg("--model").arg(model);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| ProviderError::Spawn { program, source })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| invalid("Pi RPC stdin unavailable"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| invalid("Pi RPC stdout unavailable"))?,
        );
        Ok(Self {
            _child: child,
            stdin,
            stdout,
            seq: 0,
        })
    }

    async fn request(&mut self, kind: &str, fields: Value) -> Result<Value> {
        self.seq += 1;
        let id = format!("pilsner-rewind-{}", self.seq);
        let mut request = fields;
        request["type"] = json!(kind);
        request["id"] = json!(id);
        let mut encoded =
            serde_json::to_vec(&request).map_err(|_| invalid("Invalid Pi RPC request"))?;
        encoded.push(b'\n');
        timeout(DEADLINE, async {
            self.stdin.write_all(&encoded).await?;
            self.stdin.flush().await?;
            for _ in 0..32 {
                let mut line = Vec::new();
                let count = (&mut self.stdout)
                    .take(MAX_BYTES as u64 + 1)
                    .read_until(b'\n', &mut line)
                    .await?;
                if count == 0 || count > MAX_BYTES {
                    return Err(invalid("Pi RPC response is incomplete"));
                }
                let frame: Value = serde_json::from_slice(&line)
                    .map_err(|_| invalid("Invalid Pi RPC response"))?;
                if frame["type"] == "response" && frame["id"] == id {
                    if frame["command"] != kind || frame["success"] != true {
                        return Err(invalid("Pi rejected the native session request"));
                    }
                    return Ok(frame["data"].clone());
                }
            }
            Err(invalid("Pi did not acknowledge the native session request"))
        })
        .await
        .map_err(|_| ProviderError::Timeout)?
    }

    async fn state(&mut self) -> Result<(PathBuf, String)> {
        let state = self.request("get_state", json!({})).await?;
        let path = state["sessionFile"]
            .as_str()
            .map(PathBuf::from)
            .ok_or_else(|| invalid("Pi session path unavailable"))?;
        let id = state["sessionId"]
            .as_str()
            .filter(|id| uuid(id))
            .ok_or_else(|| invalid("Pi session ID unavailable"))?;
        if state["isStreaming"] != false {
            return Err(invalid("Pi session is not idle"));
        }
        Ok((path, id.into()))
    }

    async fn messages(&mut self) -> Result<Vec<Value>> {
        let reply = self.request("get_messages", json!({})).await?;
        reply["messages"]
            .as_array()
            .filter(|rows| rows.len() <= MAX_MESSAGES)
            .cloned()
            .ok_or_else(|| invalid("Pi native conversation exceeds the verification limit"))
    }
}

fn user_text(message: &Value) -> Option<String> {
    if let Some(content) = message["content"].as_str() {
        return Some(content.into());
    }
    let mut text = String::new();
    for part in message["content"].as_array()? {
        if part["type"] != "text" {
            return None;
        }
        text.push_str(part["text"].as_str()?);
    }
    Some(text)
}

fn prompt_slots(messages: &[Value], prompts: &[String]) -> Result<Vec<usize>> {
    let mut slots = Vec::new();
    let mut finished = true;
    for (i, message) in messages.iter().enumerate() {
        match message["role"].as_str() {
            Some("user") if finished && user_text(message).as_ref() == prompts.get(slots.len()) => {
                slots.push(i);
                finished = false;
            }
            Some("assistant")
                if !finished
                    && !slots.is_empty()
                    && matches!(message["stopReason"].as_str(), Some("stop" | "toolUse")) =>
            {
                finished = message["stopReason"] == "stop";
            }
            Some("toolResult") if !slots.is_empty() && !finished => {}
            _ => {
                return Err(invalid(
                    "Pi native history does not match the saved prompts",
                ));
            }
        }
    }
    if !finished || slots.len() != prompts.len() || slots.is_empty() {
        return Err(invalid(
            "Pi native history does not match the saved prompts",
        ));
    }
    Ok(slots)
}

struct Prepared {
    source: PathBuf,
    directory: PathBuf,
    saved: Saved,
    rpc: Rpc,
    slots: Vec<usize>,
}

async fn prepare(request: &LaunchRequest, prompts: &[String]) -> Result<Prepared> {
    let directory = session_directory(request).await?;
    let source = request
        .session_id
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| invalid("Pi session has not started"))?;
    let saved = read_saved(&source, &directory, &request.cwd, None).await?;
    let mut rpc = Rpc::start(request, &source, &directory).await?;
    if rpc.state().await? != (source.clone(), saved.id.clone()) {
        return Err(invalid("Pi opened a different native session"));
    }
    if rpc.messages().await? != saved.messages {
        return Err(invalid(
            "Pi active history does not match the saved native session",
        ));
    }
    let slots = prompt_slots(&saved.messages, prompts)?;
    Ok(Prepared {
        source,
        directory,
        saved,
        rpc,
        slots,
    })
}

pub async fn verify_pi_source(request: &LaunchRequest, prompts: &[String]) -> Result<()> {
    let Prepared {
        source,
        directory,
        saved,
        ..
    } = prepare(request, prompts).await?;
    if read_saved(&source, &directory, &request.cwd, None)
        .await?
        .bytes
        != saved.bytes
    {
        return Err(invalid("Pi source changed while verifying the session"));
    }
    Ok(())
}

pub async fn rewind_pi(
    request: &LaunchRequest,
    prompts: &[String],
    keep: usize,
) -> PiRewindOutcome {
    let mut submitted = false;
    let operation = async {
        let Prepared {
            source,
            directory,
            saved,
            mut rpc,
            slots,
        } = prepare(request, prompts).await?;
        let end = *slots
            .get(keep)
            .ok_or_else(|| invalid("Pi rewind target is not a prompt boundary"))?;
        let reply = rpc.request("get_fork_messages", json!({})).await?;
        let rows = reply["messages"]
            .as_array()
            .filter(|rows| rows.len() == prompts.len())
            .ok_or_else(|| invalid("Pi fork boundaries do not match the active history"))?;
        if rows.len() != saved.prompts.len()
            || rows
                .iter()
                .zip(prompts)
                .zip(&saved.prompts)
                .any(|((row, prompt), entry)| row["text"] != *prompt || row["entryId"] != *entry)
        {
            return Err(invalid(
                "Pi fork boundaries do not match the active history",
            ));
        }
        if read_saved(&source, &directory, &request.cwd, None)
            .await?
            .bytes
            != saved.bytes
        {
            return Err(invalid("Pi source changed before the fork"));
        }
        submitted = true;
        let reply = rpc
            .request("fork", json!({"entryId":rows[keep]["entryId"]}))
            .await?;
        if reply["cancelled"] != false || reply["text"] != prompts[keep] {
            return Err(invalid("Pi did not confirm the expected native fork"));
        }
        let (replacement, id) = rpc.state().await?;
        candidate(&replacement, &directory)?;
        if replacement == source
            || id == saved.id
            || rpc.messages().await? != saved.messages[..end]
            || read_saved(&source, &directory, &request.cwd, None)
                .await?
                .bytes
                != saved.bytes
        {
            return Err(invalid("Pi fork did not retain the expected history"));
        }
        if keep == 0 {
            // Pi defers writing branches without assistant messages. The host
            // resumes from an empty provider binding after this verified reset.
            return Ok(PiRewind::Empty);
        }
        let fork = read_saved(&replacement, &directory, &request.cwd, Some(&source)).await?;
        if fork.id != id || fork.messages != saved.messages[..end] {
            return Err(invalid("Pi fork was not saved with the expected identity"));
        }
        drop(rpc);
        let mut reopened = Rpc::start(request, &replacement, &directory).await?;
        if reopened.state().await? != (replacement.clone(), id)
            || reopened.messages().await? != saved.messages[..end]
        {
            return Err(invalid("Pi could not reopen the expected fork"));
        }
        Ok(PiRewind::Saved(
            replacement
                .to_str()
                .ok_or_else(|| invalid("Invalid Pi fork path"))?
                .into(),
        ))
    }
    .await;
    match operation {
        Ok(fork) => PiRewindOutcome::Confirmed(fork),
        Err(_) if submitted => PiRewindOutcome::Unknown,
        Err(error) => PiRewindOutcome::Rejected(error),
    }
}
