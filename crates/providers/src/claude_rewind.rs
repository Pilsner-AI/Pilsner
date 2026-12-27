//! Prove a Claude conversation boundary against the vendor transcript.
use crate::{
    LaunchRequest, ProviderError, claude_workflows::config_dir, process::provider_command,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

const MAX_TRANSCRIPT: u64 = 32 * 1024 * 1024;
const MAX_FILE: usize = 1024 * 1024;

type Result<T> = std::result::Result<T, ProviderError>;

fn invalid(reason: &'static str) -> ProviderError {
    ProviderError::Protocol(reason.into())
}

pub struct Boundary {
    path: PathBuf,
    cwd: PathBuf,
    source: String,
    original: Vec<u8>,
    messages: Vec<Value>,
    user_index: usize,
    target: String,
    native: Vec<Value>,
}

fn transcript(path: &Path) -> Result<Vec<u8>> {
    let file = path.symlink_metadata()?;
    if !file.is_file() || file.len() > MAX_TRANSCRIPT || fs::canonicalize(path)? != path {
        return Err(invalid("Claude transcript is outside its supported bounds"));
    }
    let handle = fs::File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = handle.metadata()?;
        if opened.ino() != file.ino() || opened.dev() != file.dev() || opened.nlink() != 1 {
            return Err(invalid("Claude transcript changed while opening"));
        }
    }
    let mut data = Vec::new();
    handle.take(MAX_TRANSCRIPT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_TRANSCRIPT {
        return Err(invalid("Claude transcript is too large"));
    }
    Ok(data)
}

impl Boundary {
    pub fn load(request: &LaunchRequest, prompts: &[String], retained: usize) -> Result<Self> {
        let source = request
            .session_id
            .clone()
            .ok_or_else(|| invalid("Claude session has not started"))?;
        if Uuid::parse_str(&source).is_err()
            || retained >= prompts.len()
            || fs::canonicalize(&request.cwd)? != request.cwd
        {
            return Err(invalid(
                "Claude rewind needs a canonical checkout and native session",
            ));
        }
        let cwd = request
            .cwd
            .to_str()
            .ok_or_else(|| invalid("Invalid Claude checkout"))?;
        let project: String = cwd
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        if project.len() > 180 {
            return Err(invalid(
                "Claude checkout exceeds the supported history path length",
            ));
        }
        let config =
            config_dir(request).ok_or_else(|| invalid("Claude config folder is unavailable"))?;
        if !config.is_absolute() {
            return Err(invalid("Claude config folder must be absolute"));
        }
        let path = fs::canonicalize(config)?
            .join("projects")
            .join(project)
            .join(format!("{source}.jsonl"));
        let original = transcript(&path)?;
        let mut native = Vec::new();
        let mut messages = Vec::new();
        let mut ids = BTreeSet::new();
        let mut ordering = Vec::new();
        let mut target = None;
        for raw in original
            .split(|b| *b == b'\n')
            .filter(|row| !row.is_empty())
        {
            let row: Value =
                serde_json::from_slice(raw).map_err(|_| invalid("Invalid Claude history row"))?;
            let kind = row["type"].as_str().unwrap_or_default();
            if matches!(kind, "user" | "assistant" | "attachment") && row["isSidechain"] == false {
                let id = row["uuid"]
                    .as_str()
                    .filter(|id| Uuid::parse_str(id).is_ok())
                    .ok_or_else(|| invalid("Invalid Claude history identity"))?;
                if row["cwd"] != cwd
                    || row["sessionId"] != source
                    || !ids.insert(id.to_owned())
                    || !row["parentUuid"].is_null()
                        && !row["parentUuid"]
                            .as_str()
                            .is_some_and(|id| ids.contains(id))
                    || row["attachment"]["type"] == "queued_command"
                    || row["isCompactSummary"] == true
                {
                    return Err(invalid(
                        "Claude history is not an unambiguous local conversation",
                    ));
                }
                if kind == "user" && row["isMeta"] != true {
                    let content = &row["message"]["content"];
                    let user = match content {
                        Value::String(text) => Some(text.as_str()),
                        Value::Array(blocks)
                            if blocks.iter().any(|b| b["type"] == "tool_result") =>
                        {
                            None
                        }
                        Value::Array(blocks)
                            if blocks.len() == 1 && blocks[0]["type"] == "text" =>
                        {
                            blocks[0]["text"].as_str()
                        }
                        _ => {
                            return Err(invalid(
                                "Claude rewind does not support this user content",
                            ));
                        }
                    };
                    if let Some(text) = user {
                        if ordering.len() == retained {
                            target = Some((messages.len(), id.to_owned()));
                        }
                        ordering.push(text.to_owned());
                    }
                }
                if kind != "attachment" && row["isMeta"] != true {
                    messages.push(row.clone());
                }
            }
            native.push(row);
        }
        if ordering != prompts {
            return Err(invalid("Claude and Pilsner prompt histories differ"));
        }
        let (user_index, target) =
            target.ok_or_else(|| invalid("Claude prompt boundary is missing"))?;
        if user_index != 0 && messages[user_index - 1]["type"] != "assistant" {
            return Err(invalid("Claude retained turn has not finished"));
        }
        Ok(Self {
            path,
            cwd: request.cwd.clone(),
            source,
            original,
            messages,
            user_index,
            target,
            native,
        })
    }

    pub fn unchanged(&self) -> Result<()> {
        if transcript(&self.path)? != self.original {
            return Err(invalid("Claude source changed during rewind"));
        }
        Ok(())
    }

    /// Create an independent native conversation without modifying the source.
    pub fn fork(&self) -> Result<Option<String>> {
        if self.user_index == 0 {
            return Ok(None);
        }
        let id = Uuid::new_v4().to_string();
        let mut output = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        let mut previous = Value::Null;
        for entry in &self.messages[..self.user_index] {
            let mut row = entry.clone();
            row["sessionId"] = json!(id);
            row["parentUuid"] = previous;
            previous = row["uuid"].clone();
            serde_json::to_writer(&mut output, &row)
                .map_err(|_| invalid("Cannot encode Claude branch"))?;
            output.write_all(b"\n")?;
        }
        output.as_file().sync_all()?;
        let destination = self.path.with_file_name(format!("{id}.jsonl"));
        output
            .persist_noclobber(&destination)
            .map_err(|err| err.error)?;
        #[cfg(unix)]
        fs::File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(Some(id))
    }

    fn created_files(&self) -> Result<BTreeMap<PathBuf, String>> {
        let mut expected = BTreeMap::new();
        let mut writes = BTreeSet::new();
        let mut completed = BTreeSet::new();
        for row in &self.messages[self.user_index..] {
            let Some(blocks) = row["message"]["content"].as_array() else {
                continue;
            };
            for block in blocks {
                if block["type"] == "tool_use" {
                    if block["name"] == "Read" {
                        continue;
                    }
                    let id = block["id"]
                        .as_str()
                        .ok_or_else(|| invalid("Invalid Claude file tool"))?;
                    let path = block["input"]["file_path"]
                        .as_str()
                        .map(PathBuf::from)
                        .ok_or_else(|| invalid("Claude file rewind only supports native Write"))?;
                    let text = block["input"]["content"]
                        .as_str()
                        .filter(|text| text.len() <= MAX_FILE)
                        .ok_or_else(|| {
                            invalid("Claude file rewind needs bounded native Write content")
                        })?;
                    if block["name"] != "Write"
                        || !path.starts_with(&self.cwd)
                        || path
                            .components()
                            .any(|part| matches!(part, std::path::Component::ParentDir))
                        || !path.parent().is_some_and(|parent| {
                            fs::canonicalize(parent).as_deref().ok() == Some(parent)
                        })
                        || path
                            .strip_prefix(&self.cwd)
                            .unwrap()
                            .components()
                            .any(|part| part.as_os_str() == ".git")
                    {
                        return Err(invalid("Claude file rewind refuses this tool or path"));
                    }
                    let relative = path
                        .strip_prefix(&self.cwd)
                        .unwrap()
                        .to_str()
                        .unwrap_or_default();
                    let created = self.native.iter().any(|entry| {
                        entry["type"] == "file-history-delta"
                            && entry["messageId"] == row["uuid"]
                            && entry["trackingPath"] == relative
                            && entry["backup"]["backupFileName"].is_null()
                            && entry["backup"]["version"] == 1
                            && entry["backup"]["realParentDir"].as_str()
                                == path.parent().and_then(Path::to_str)
                    });
                    if !created
                        || expected.insert(path, text.to_owned()).is_some()
                        || !writes.insert(id.to_owned())
                    {
                        return Err(invalid(
                            "Claude file rewind requires a verified file creation",
                        ));
                    }
                } else if block["type"] == "tool_result"
                    && block["is_error"] != true
                    && let Some(id) = block["tool_use_id"].as_str()
                {
                    completed.insert(id.to_owned());
                }
            }
        }
        if !writes.is_subset(&completed) {
            return Err(invalid("Claude file creation did not finish"));
        }
        Ok(expected)
    }

    pub fn verify_original_files(&self) -> Result<()> {
        for (path, expected) in self.created_files()? {
            if transcript(&path)? != expected.as_bytes() {
                return Err(invalid("A Claude file changed after its native write"));
            }
        }
        Ok(())
    }

    pub async fn restore_files(
        &self,
        request: &LaunchRequest,
    ) -> std::result::Result<(), RestoreError> {
        let expected = self.created_files().map_err(RestoreError::Rejected)?;
        self.verify_original_files()
            .map_err(RestoreError::Rejected)?;
        let mut native = Native::open(request, &self.source)
            .await
            .map_err(RestoreError::Rejected)?;
        let dry = native
            .rewind(&self.target, true)
            .await
            .map_err(RestoreError::Rejected)?;
        let changes = dry["filesChanged"].as_array().ok_or_else(|| {
            RestoreError::Rejected(invalid("Claude did not describe file changes"))
        })?;
        let candidates: BTreeSet<_> = changes
            .iter()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .collect();
        if dry["canRewind"] != true
            || candidates.len() != changes.len()
            || candidates != expected.keys().cloned().collect()
        {
            return Err(RestoreError::Rejected(invalid(
                "Claude native checkpoint paths do not match the reviewed writes",
            )));
        }
        self.verify_original_files()
            .map_err(RestoreError::Rejected)?;
        let restored = native
            .rewind(&self.target, false)
            .await
            .map_err(|_| RestoreError::Unknown)?;
        if restored["canRewind"] != true
            || restored["skippedLinks"].as_u64().unwrap_or(0) != 0
            || expected.keys().any(|path| {
                !path
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            })
        {
            return Err(RestoreError::Unknown);
        }
        Ok(())
    }
}

pub enum RestoreError {
    Rejected(ProviderError),
    Unknown,
}

struct Native {
    _child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
}

impl Native {
    async fn open(request: &LaunchRequest, source: &str) -> Result<Self> {
        let (mut cmd, _) = provider_command(request)?;
        cmd.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--resume",
            source,
        ])
        .env("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut native = Self {
            _child: child,
            input,
            output,
        };
        native
            .control("initialize", json!({"subtype":"initialize"}))
            .await?;
        Ok(native)
    }

    async fn rewind(&mut self, target: &str, dry: bool) -> Result<Value> {
        self.control(
            if dry { "preview" } else { "restore" },
            json!({
                "subtype":"rewind_files","user_message_id":target,"dry_run":dry
            }),
        )
        .await
    }

    async fn control(&mut self, id: &str, request: Value) -> Result<Value> {
        use tokio::io::AsyncReadExt;
        tokio::time::timeout(Duration::from_secs(15), async {
            self.input
                .write_all(
                    format!(
                        "{}\n",
                        json!({
                            "type":"control_request","request_id":id,"request":request
                        })
                    )
                    .as_bytes(),
                )
                .await?;
            self.input.flush().await?;
            for _ in 0..32 {
                let mut line = String::new();
                let bytes = (&mut self.output)
                    .take(MAX_FILE as u64)
                    .read_line(&mut line)
                    .await?;
                if bytes == 0 || bytes >= MAX_FILE {
                    break;
                }
                let frame: Value = serde_json::from_str(&line)
                    .map_err(|_| invalid("Invalid Claude control response"))?;
                if frame["type"] == "control_response" && frame["response"]["request_id"] == id {
                    if frame["response"]["subtype"] == "success" {
                        return Ok(frame["response"]["response"].clone());
                    }
                    break;
                }
            }
            Err(invalid("Claude did not confirm the rewind control request"))
        })
        .await
        .map_err(|_| invalid("Claude rewind control request timed out"))?
    }
}
