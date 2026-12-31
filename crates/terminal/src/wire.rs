use crate::{
    CreateTerminal, ScriptInfo, ScriptRunResult, TerminalActivityState, TerminalActivityUpdate,
    TerminalCapture, TerminalCaptureOptions, TerminalError, TerminalInfo, TerminalManager,
    TerminalOutput, TerminalReplay,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};

const VERSION: u32 = 1;
const FRAME_LIMIT: usize = 8 * 1024 * 1024;
const NETWORK_DEADLINE: Duration = Duration::from_secs(10);
const PREPARE_DEADLINE: Duration = Duration::from_secs(10);
const REGISTRATION_INTERVAL: Duration = Duration::from_secs(1);
const RECORD_LIMIT: u64 = 16 * 1024;

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(unix)]
type Listener = tokio::net::UnixListener;
#[cfg(windows)]
type Stream = tokio::net::TcpStream;
#[cfg(windows)]
type Listener = tokio::net::TcpListener;

pub(crate) mod bytes {
    use super::*;
    pub fn serialize<S: serde::Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WorkerDescriptor {
    pub version: u32,
    pub pid: u32,
    pub endpoint: String,
    token: String,
}

impl WorkerDescriptor {
    pub fn read(path: &Path) -> Result<Self, TerminalError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::symlink_metadata(path)?;
            if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
                return Err(TerminalError::Authentication);
            }
        }
        Self::from_reader(std::fs::File::open(path)?)
    }

    /// Parse an already-open, private registration without reopening its path.
    pub fn from_reader(reader: impl std::io::Read) -> Result<Self, TerminalError> {
        let mut record = Vec::new();
        std::io::Read::read_to_end(&mut reader.take(RECORD_LIMIT + 1), &mut record)?;
        if record.len() as u64 > RECORD_LIMIT {
            return Err(TerminalError::Protocol("oversized worker record".into()));
        }
        let descriptor: Self = serde_json::from_slice(&record).map_err(protocol)?;
        if descriptor.version != VERSION {
            return Err(TerminalError::Protocol(format!(
                "unsupported worker version {}",
                descriptor.version
            )));
        }
        if descriptor.pid == 0 {
            return Err(protocol("missing worker process identity"));
        }
        Ok(descriptor)
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.version == other.version
            && self.pid == other.pid
            && self.endpoint == other.endpoint
            && token_matches(&self.token, &other.token)
    }
}

impl std::fmt::Debug for WorkerDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerDescriptor")
            .field("version", &self.version)
            .field("pid", &self.pid)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct Hello {
    version: u32,
    token: String,
    #[serde(default, skip_serializing_if = "is_false")]
    script_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    script_inventory_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    script_wait_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_tools_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_activity_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_drain_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    input_mode_replay_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    grapheme_widths_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    palette_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    mouse_capability: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    input_stream_capability: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    Create {
        options: CreateTerminal,
    },
    CreateBound {
        options: CreateTerminal,
        workspace: String,
        name: Option<String>,
    },
    CaptureLines {
        id: String,
        options: TerminalCaptureOptions,
    },
    SendKeys {
        id: String,
        keys: String,
        literal: bool,
    },
    List,
    SetActivity {
        id: String,
        state: TerminalActivityState,
    },
    ClearAttention {
        id: String,
        finished_only: bool,
    },
    ObserveActivity,
    Input {
        id: String,
        #[serde(with = "bytes")]
        bytes: Vec<u8>,
    },
    Resize {
        id: String,
        rows: u16,
        cols: u16,
    },
    Palette {
        id: String,
        colors: crate::TerminalColors,
    },
    Mouse {
        id: String,
        event: crate::TerminalMouse,
    },
    Replay {
        id: String,
    },
    Observe {
        id: String,
    },
    Close {
        id: String,
        #[serde(default, skip_serializing_if = "is_false")]
        missing_ok: bool,
    },
    StartScript {
        workspace: String,
        name: String,
        port: Option<u16>,
        options: CreateTerminal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_key: Option<String>,
    },
    WaitScript {
        workspace: String,
        name: String,
        terminal_id: String,
        timeout_ms: u64,
    },
    ListScripts {
        workspace: String,
    },
    ScriptInventory,
    StopScript {
        workspace: String,
        name: String,
    },
    PrepareDrain,
    CommitDrain,
}

#[derive(Serialize, Deserialize)]
struct Capabilities {
    #[serde(default, skip_serializing_if = "is_false")]
    scripts: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    script_inventory: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    script_wait: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_tools: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_activity: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    terminal_drain: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    input_mode_replay: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    grapheme_widths: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    palette: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    mouse: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    input_stream: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Authenticated {
        #[serde(flatten)]
        capabilities: Capabilities,
    },
    Error {
        message: String,
    },
    AttentionCleared {
        changed: bool,
    },
    ActivityUpdate {
        update: TerminalActivityUpdate,
    },
    Created {
        terminal: TerminalInfo,
    },
    Captured {
        capture: TerminalCapture,
    },
    Listed {
        terminals: Vec<TerminalInfo>,
    },
    Replay {
        replay: TerminalReplay,
    },
    Output {
        output: TerminalOutput,
    },
    ScriptStarted {
        script: ScriptInfo,
    },
    ScriptResult {
        result: ScriptRunResult,
    },
    ScriptsListed {
        scripts: Vec<ScriptInfo>,
    },
    ScriptInventory {
        workspaces: BTreeMap<String, Vec<ScriptInfo>>,
    },
    ScriptAlreadyRunning {
        name: String,
    },
    ScriptNotFound {
        name: String,
    },
    InvalidScriptRegistration,
    DrainPrepared {
        terminals: Vec<TerminalInfo>,
        scripts: BTreeMap<String, Vec<ScriptInfo>>,
    },
    DrainCommitted,
    Ok,
}

fn protocol(err: impl std::fmt::Display) -> TerminalError {
    TerminalError::Protocol(err.to_string())
}

async fn send_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> Result<(), TerminalError> {
    let body = serde_json::to_vec(value).map_err(protocol)?;
    let size = u32::try_from(body.len()).map_err(protocol)?;
    if body.len() > FRAME_LIMIT {
        return Err(protocol("frame exceeds worker limit"));
    }
    timeout(NETWORK_DEADLINE, async {
        writer.write_u32(size).await?;
        writer.write_all(&body).await
    })
    .await
    .map_err(protocol)??;
    Ok(())
}

async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<T, TerminalError> {
    let size = reader.read_u32().await? as usize;
    if size > FRAME_LIMIT {
        return Err(protocol("frame exceeds worker limit"));
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(protocol)
}

#[derive(Clone, Debug)]
pub struct TerminalClient {
    descriptor: WorkerDescriptor,
    scripts: bool,
    script_inventory: bool,
    script_wait: bool,
    terminal_tools: bool,
    terminal_activity: bool,
    terminal_drain: bool,
    input_mode_replay: bool,
    grapheme_widths: bool,
    palette: bool,
    mouse: bool,
    input_stream: Option<Arc<tokio::sync::Mutex<Option<IdleInput>>>>,
}

#[derive(Debug)]
struct IdleInput {
    stream: Stream,
    sent: tokio::time::Instant,
}

/// A frozen roster on one authenticated socket. Dropping it aborts the reservation.
#[derive(Debug)]
pub struct PreparedDrain {
    pub terminals: Vec<TerminalInfo>,
    pub scripts: BTreeMap<String, Vec<ScriptInfo>>,
    connection: Stream,
}

impl PreparedDrain {
    /// Consume the reservation. An I/O error leaves the drain outcome unconfirmed.
    pub async fn commit(self) -> Result<(), TerminalError> {
        let mut stream = self.connection;
        let unconfirmed =
            |error: TerminalError| protocol(format!("terminal drain unconfirmed: {error}"));
        send_frame(&mut stream, &Request::CommitDrain)
            .await
            .map_err(unconfirmed)?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(|_| protocol("terminal drain confirmation timed out"))
            .map_err(unconfirmed)?
            .map_err(unconfirmed)?
        {
            Response::DrainCommitted => Ok(()),
            Response::Error { message } => Err(unconfirmed(protocol(message))),
            _ => Err(unconfirmed(protocol("invalid terminal drain confirmation"))),
        }
    }
}

impl TerminalClient {
    /// Attach to the published worker or start a detached worker and wait for
    /// its authenticated listener. Existing but unverifiable records are left
    /// untouched; callers may report them or recover by inspecting the host.
    pub async fn ensure(record: &Path, executable: &Path) -> Result<Self, TerminalError> {
        let record = record.to_owned();
        let path = record.clone();
        match tokio::task::spawn_blocking(move || WorkerDescriptor::read(&path))
            .await
            .map_err(protocol)?
        {
            Ok(descriptor) => return Self::connect(descriptor).await,
            Err(TerminalError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let mut launcher = tokio::process::Command::new(executable);
        launcher
            .args([
                std::ffi::OsStr::new("--launch"),
                std::ffi::OsStr::new("--record"),
                record.as_os_str(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let status = timeout(NETWORK_DEADLINE, launcher.status())
            .await
            .map_err(protocol)??;
        if !status.success() {
            return Err(protocol(format!(
                "terminal worker launcher failed ({status})"
            )));
        }
        timeout(NETWORK_DEADLINE, async {
            loop {
                let path = record.clone();
                match tokio::task::spawn_blocking(move || WorkerDescriptor::read(&path))
                    .await
                    .map_err(protocol)?
                {
                    Ok(descriptor) => return Self::connect(descriptor).await,
                    Err(TerminalError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    Err(error) => return Err(error),
                }
            }
        })
        .await
        .map_err(|_| protocol("terminal worker did not publish a ready record"))?
    }

    /// Observation, mutations and input never share a connection. Only a
    /// negotiated input stream can be reused across consecutive keystrokes.
    pub async fn connect(descriptor: WorkerDescriptor) -> Result<Self, TerminalError> {
        let mut client = Self {
            descriptor,
            scripts: false,
            script_inventory: false,
            script_wait: false,
            terminal_tools: false,
            terminal_activity: false,
            terminal_drain: false,
            input_mode_replay: false,
            grapheme_widths: false,
            palette: false,
            mouse: false,
            input_stream: None,
        };
        let (_, capabilities) = client.authenticate(true, true).await?;
        client.terminal_tools = capabilities.terminal_tools;
        client.terminal_activity = capabilities.terminal_activity;
        client.scripts = capabilities.scripts;
        client.script_inventory = capabilities.script_inventory;
        client.script_wait = capabilities.script_wait;
        client.terminal_drain = capabilities.terminal_drain;
        client.input_mode_replay = capabilities.input_mode_replay;
        client.grapheme_widths = capabilities.grapheme_widths;
        client.palette = capabilities.palette;
        client.mouse = capabilities.mouse;
        if capabilities.input_stream {
            client.input_stream = Some(Default::default());
        }
        Ok(client)
    }

    async fn open(&self) -> Result<Stream, TerminalError> {
        Ok(self.authenticate(false, false).await?.0)
    }

    async fn authenticate(
        &self,
        script_capability: bool,
        terminal_drain_capability: bool,
    ) -> Result<(Stream, Capabilities), TerminalError> {
        #[cfg(unix)]
        let connection = Stream::connect(&self.descriptor.endpoint);
        #[cfg(windows)]
        let connection = {
            let address: std::net::SocketAddr =
                self.descriptor.endpoint.parse().map_err(protocol)?;
            if !address.ip().is_loopback() {
                return Err(TerminalError::Authentication);
            }
            Stream::connect(address)
        };
        let mut stream = timeout(NETWORK_DEADLINE, connection)
            .await
            .map_err(protocol)??;
        send_frame(
            &mut stream,
            &Hello {
                version: self.descriptor.version,
                token: self.descriptor.token.clone(),
                script_capability,
                script_inventory_capability: script_capability,
                script_wait_capability: script_capability,
                terminal_tools_capability: script_capability,
                terminal_activity_capability: script_capability,
                terminal_drain_capability,
                input_mode_replay_capability: script_capability,
                grapheme_widths_capability: script_capability,
                palette_capability: script_capability,
                mouse_capability: script_capability,
                input_stream_capability: script_capability,
            },
        )
        .await?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(protocol)?
        {
            Ok(Response::Authenticated { capabilities }) => Ok((stream, capabilities)),
            _ => Err(TerminalError::Authentication),
        }
    }

    pub fn supports_drain(&self) -> bool {
        self.terminal_drain
    }

    pub fn supports_grapheme_widths(&self) -> bool {
        self.grapheme_widths
    }

    pub fn supports_input_mode_replay(&self) -> bool {
        self.input_mode_replay
    }

    /// Compare the exact live registration without exposing its credential.
    pub fn matches_registration(&self, path: &Path) -> bool {
        WorkerDescriptor::read(path).is_ok_and(|record| self.descriptor.matches(&record))
    }

    /// Reserve the current worker without replacing it or touching its terminals.
    pub async fn prepare_drain(&self) -> Result<PreparedDrain, TerminalError> {
        let unavailable = || protocol("the running terminal worker does not support drain");
        if !self.supports_drain() {
            return Err(unavailable());
        }
        let (mut connection, capabilities) = self.authenticate(false, true).await?;
        if !capabilities.terminal_drain {
            return Err(unavailable());
        }
        send_frame(&mut connection, &Request::PrepareDrain).await?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut connection))
            .await
            .map_err(protocol)??
        {
            Response::DrainPrepared { terminals, scripts } => Ok(PreparedDrain {
                terminals,
                scripts,
                connection,
            }),
            Response::Error { message } => Err(protocol(message)),
            _ => Err(protocol("invalid terminal drain preparation reply")),
        }
    }

    async fn request(&self, request: Request) -> Result<Response, TerminalError> {
        let mut stream = self.open().await?;
        send_frame(&mut stream, &request).await?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(protocol)??
        {
            Response::Error { message } => Err(protocol(message)),
            Response::ScriptAlreadyRunning { name } => {
                Err(TerminalError::ScriptAlreadyRunning(name))
            }
            Response::ScriptNotFound { name } => Err(TerminalError::ScriptNotFound(name)),
            Response::InvalidScriptRegistration => Err(TerminalError::ScriptRegistration),
            response => Ok(response),
        }
    }

    pub async fn create(&self, options: CreateTerminal) -> Result<TerminalInfo, TerminalError> {
        match self.request(Request::Create { options }).await? {
            Response::Created { terminal } => Ok(terminal),
            _ => Err(protocol("invalid create reply")),
        }
    }

    pub fn supports_terminal_activity(&self) -> bool {
        self.terminal_activity
    }

    fn check_terminal_activity(&self) -> Result<(), TerminalError> {
        if !self.terminal_activity {
            return Err(TerminalError::ActivityUnavailable);
        }
        Ok(())
    }

    pub async fn set_activity(
        &self,
        id: &str,
        state: TerminalActivityState,
    ) -> Result<(), TerminalError> {
        self.check_terminal_activity()?;
        self.mutation(Request::SetActivity {
            id: id.into(),
            state,
        })
        .await
    }

    pub async fn clear_attention(&self, id: &str) -> Result<bool, TerminalError> {
        self.clear_activity(id, false).await
    }

    pub async fn clear_finished_attention(&self, id: &str) -> Result<bool, TerminalError> {
        self.clear_activity(id, true).await
    }

    async fn clear_activity(&self, id: &str, finished_only: bool) -> Result<bool, TerminalError> {
        self.check_terminal_activity()?;
        match self
            .request(Request::ClearAttention {
                id: id.into(),
                finished_only,
            })
            .await?
        {
            Response::AttentionCleared { changed } => Ok(changed),
            _ => Err(protocol("invalid clear attention reply")),
        }
    }

    /// Subscribe before listing terminals to avoid missing changes during the list.
    /// On closure (including lag), subscribe again and refresh the list.
    pub async fn observe_activity(
        &self,
    ) -> Result<mpsc::Receiver<TerminalActivityUpdate>, TerminalError> {
        self.check_terminal_activity()?;
        let mut stream = self.open().await?;
        send_frame(&mut stream, &Request::ObserveActivity).await?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(protocol)??
        {
            Response::Ok => {}
            Response::Error { message } => return Err(protocol(message)),
            _ => return Err(protocol("invalid observe activity reply")),
        }
        let (send, receive) = mpsc::channel(128);
        tokio::spawn(async move {
            loop {
                let read = tokio::select! {
                    _ = send.closed() => break,
                    read = read_frame(&mut stream) => read,
                };
                let Ok(Response::ActivityUpdate { update }) = read else {
                    break;
                };
                if send.send(update).await.is_err() {
                    break;
                }
            }
        });
        Ok(receive)
    }

    pub fn supports_terminal_tools(&self) -> bool {
        self.terminal_tools
    }

    fn check_terminal_tools(&self) -> Result<(), TerminalError> {
        if self.terminal_tools {
            Ok(())
        } else {
            Err(TerminalError::ToolsUnavailable)
        }
    }

    pub async fn create_bound(
        &self,
        options: CreateTerminal,
        workspace: &str,
        name: Option<String>,
    ) -> Result<TerminalInfo, TerminalError> {
        self.check_terminal_tools()?;
        match self
            .request(Request::CreateBound {
                options,
                workspace: workspace.into(),
                name,
            })
            .await?
        {
            Response::Created { terminal } => Ok(terminal),
            _ => Err(protocol("invalid bound create reply")),
        }
    }

    pub async fn capture_lines(
        &self,
        id: &str,
        options: TerminalCaptureOptions,
    ) -> Result<TerminalCapture, TerminalError> {
        self.check_terminal_tools()?;
        match self
            .request(Request::CaptureLines {
                id: id.into(),
                options,
            })
            .await?
        {
            Response::Captured { capture } => Ok(capture),
            _ => Err(protocol("invalid capture lines reply")),
        }
    }

    pub async fn send_keys(
        &self,
        id: &str,
        keys: String,
        literal: bool,
    ) -> Result<(), TerminalError> {
        self.check_terminal_tools()?;
        self.mutation(Request::SendKeys {
            id: id.into(),
            keys,
            literal,
        })
        .await
    }

    pub async fn list(&self) -> Result<Vec<TerminalInfo>, TerminalError> {
        match self.request(Request::List).await? {
            Response::Listed { terminals } => Ok(terminals),
            _ => Err(protocol("invalid list reply")),
        }
    }

    /// Start one named script inside an existing, authorized workspace.
    pub async fn start_script(
        &self,
        workspace: &str,
        name: &str,
        port: Option<u16>,
        options: CreateTerminal,
    ) -> Result<ScriptInfo, TerminalError> {
        self.start_script_keyed(workspace, name, port, options, None)
            .await
    }

    /// Keep an explicit start receipt in the surviving worker's bounded cache.
    pub async fn start_script_keyed(
        &self,
        workspace: &str,
        name: &str,
        port: Option<u16>,
        options: CreateTerminal,
        operation_key: Option<&str>,
    ) -> Result<ScriptInfo, TerminalError> {
        self.script_capability()?;
        if operation_key.is_some() && !self.script_wait {
            return Err(TerminalError::ScriptWaitUnavailable);
        }
        match self
            .request(Request::StartScript {
                workspace: workspace.into(),
                name: name.into(),
                port,
                options,
                operation_key: operation_key.map(str::to_owned),
            })
            .await?
        {
            Response::ScriptStarted { script } => Ok(script),
            _ => Err(protocol("invalid script start reply")),
        }
    }

    pub fn supports_script_wait(&self) -> bool {
        self.script_wait
    }

    /// Observe an exact run; a zero timeout takes an immediate snapshot.
    pub async fn wait_script(
        &self,
        workspace: &str,
        name: &str,
        terminal_id: &str,
        timeout_ms: u64,
    ) -> Result<ScriptRunResult, TerminalError> {
        if !self.script_wait {
            return Err(TerminalError::ScriptWaitUnavailable);
        }
        match self
            .request(Request::WaitScript {
                workspace: workspace.into(),
                name: name.into(),
                terminal_id: terminal_id.into(),
                timeout_ms,
            })
            .await?
        {
            Response::ScriptResult { result } => Ok(result),
            _ => Err(protocol("invalid script wait reply")),
        }
    }

    /// List the latest run for each name, including exits, from the surviving worker.
    pub async fn list_scripts(&self, workspace: &str) -> Result<Vec<ScriptInfo>, TerminalError> {
        self.script_capability()?;
        match self
            .request(Request::ListScripts {
                workspace: workspace.into(),
            })
            .await?
        {
            Response::ScriptsListed { scripts } => Ok(scripts),
            _ => Err(protocol("invalid script list reply")),
        }
    }

    /// List script records in this worker, grouped by their registered workspace IDs.
    pub fn supports_script_inventory(&self) -> bool {
        self.script_inventory
    }

    /// Return the latest runs without walking the host's project directories.
    pub async fn script_inventory(
        &self,
    ) -> Result<BTreeMap<String, Vec<ScriptInfo>>, TerminalError> {
        if !self.script_inventory {
            return Err(TerminalError::ScriptUnavailable);
        }
        match self.request(Request::ScriptInventory).await? {
            Response::ScriptInventory { workspaces } => Ok(workspaces),
            _ => Err(protocol("invalid script inventory reply")),
        }
    }

    /// Stop the identified run, retaining its terminal output and exit status.
    pub async fn stop_script(&self, workspace: &str, name: &str) -> Result<(), TerminalError> {
        self.script_capability()?;
        self.mutation(Request::StopScript {
            workspace: workspace.into(),
            name: name.into(),
        })
        .await
    }

    fn script_capability(&self) -> Result<(), TerminalError> {
        if self.scripts {
            Ok(())
        } else {
            Err(TerminalError::ScriptUnavailable)
        }
    }

    pub async fn input(&self, id: &str, bytes: Vec<u8>) -> Result<(), TerminalError> {
        let request = Request::Input {
            id: id.into(),
            bytes,
        };
        let Some(channel) = &self.input_stream else {
            return self.mutation(request).await;
        };
        // Take ownership across the await: cancellation or a lost acknowledgement
        // discards the connection. Never replay input that might have reached a PTY.
        let mut idle = channel.lock().await;
        let mut stream = match idle.take() {
            Some(last) if last.sent.elapsed() < NETWORK_DEADLINE / 2 => last.stream,
            _ => {
                let (stream, caps) = self.authenticate(true, false).await?;
                if !caps.input_stream {
                    return Err(protocol("terminal input capability changed"));
                }
                stream
            }
        };
        let sent = tokio::time::Instant::now();
        send_frame(&mut stream, &request).await?;
        match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(protocol)??
        {
            Response::Ok => {
                *idle = Some(IdleInput { stream, sent });
                Ok(())
            }
            Response::Error { message } => Err(protocol(message)),
            _ => Err(protocol("invalid terminal input acknowledgement")),
        }
    }

    pub async fn resize(&self, id: &str, rows: u16, cols: u16) -> Result<(), TerminalError> {
        self.mutation(Request::Resize {
            id: id.into(),
            rows,
            cols,
        })
        .await
    }

    pub fn supports_palette(&self) -> bool {
        self.palette
    }

    pub async fn send_mouse(
        &self,
        id: &str,
        event: crate::TerminalMouse,
    ) -> Result<(), TerminalError> {
        if !self.mouse {
            // Previous workers ignored structured events. Clients can still send
            // escape sequences through the regular input path.
            return Ok(());
        }
        self.mutation(Request::Mouse {
            id: id.into(),
            event,
        })
        .await
    }

    pub async fn set_palette(
        &self,
        id: &str,
        colors: crate::TerminalColors,
    ) -> Result<(), TerminalError> {
        if !self.supports_palette() {
            return Err(protocol("worker does not support terminal palettes"));
        }
        self.mutation(Request::Palette {
            id: id.into(),
            colors,
        })
        .await
    }

    pub async fn close(&self, id: &str) -> Result<(), TerminalError> {
        self.mutation(Request::Close {
            id: id.into(),
            missing_ok: false,
        })
        .await
    }

    /// The graphical protocol treats a terminal already absent from the worker as closed.
    pub async fn close_if_present(&self, id: &str) -> Result<(), TerminalError> {
        self.mutation(Request::Close {
            id: id.into(),
            missing_ok: true,
        })
        .await
    }

    async fn mutation(&self, request: Request) -> Result<(), TerminalError> {
        match self.request(request).await? {
            Response::Ok => Ok(()),
            _ => Err(protocol("invalid mutation reply")),
        }
    }

    pub async fn replay(&self, id: &str) -> Result<TerminalReplay, TerminalError> {
        match self.request(Request::Replay { id: id.into() }).await? {
            Response::Replay { replay } => Ok(replay),
            _ => Err(protocol("invalid replay reply")),
        }
    }

    /// Atomic screen capture and live output. Reattach on channel closure or
    /// a worker disconnect; revisions identify the newest commit in the replay.
    pub async fn observe(
        &self,
        id: &str,
    ) -> Result<(TerminalReplay, mpsc::Receiver<TerminalOutput>), TerminalError> {
        let mut stream = self.open().await?;
        send_frame(&mut stream, &Request::Observe { id: id.into() }).await?;
        let replay = match timeout(NETWORK_DEADLINE, read_frame(&mut stream))
            .await
            .map_err(protocol)??
        {
            Response::Replay { replay } => replay,
            Response::Error { message } => return Err(protocol(message)),
            _ => return Err(protocol("invalid observe reply")),
        };
        let (send, receive) = mpsc::channel(128);
        tokio::spawn(async move {
            loop {
                let read = tokio::select! {
                    _ = send.closed() => break,
                    read = read_frame(&mut stream) => read,
                };
                if let Ok(Response::Output { output }) = read {
                    if send.send(output).await.is_err() {
                        break;
                    }
                } else {
                    break;
                }
            }
        });
        Ok((replay, receive))
    }
}

pub(crate) fn token_matches(expected: &str, incoming: &str) -> bool {
    if expected.len() != incoming.len() {
        return false;
    }
    expected
        .bytes()
        .zip(incoming.bytes())
        .fold(0, |diff, (a, b)| diff | (a ^ b))
        == 0
}

struct DrainCompletion {
    unpublished: oneshot::Sender<Result<(), TerminalError>>,
    replied: oneshot::Receiver<()>,
}

async fn handle(
    mut stream: Stream,
    token: &str,
    terminals: TerminalManager,
    drained: mpsc::Sender<DrainCompletion>,
) -> Result<(), TerminalError> {
    let hello: Hello = timeout(NETWORK_DEADLINE, read_frame(&mut stream))
        .await
        .map_err(protocol)??;
    if hello.version != VERSION || !token_matches(token, &hello.token) {
        return Err(TerminalError::Authentication);
    }
    send_frame(
        &mut stream,
        &Response::Authenticated {
            capabilities: Capabilities {
                scripts: hello.script_capability,
                script_inventory: hello.script_inventory_capability,
                script_wait: hello.script_wait_capability,
                terminal_tools: hello.terminal_tools_capability,
                terminal_activity: hello.terminal_activity_capability,
                terminal_drain: hello.terminal_drain_capability,
                input_mode_replay: hello.input_mode_replay_capability,
                grapheme_widths: hello.grapheme_widths_capability,
                palette: hello.palette_capability,
                mouse: hello.mouse_capability,
                input_stream: hello.input_stream_capability,
            },
        },
    )
    .await?;
    let request: Request = timeout(NETWORK_DEADLINE, read_frame(&mut stream))
        .await
        .map_err(protocol)??;
    let result = match request {
        Request::PrepareDrain if hello.terminal_drain_capability => {
            match terminals.prepare_drain() {
                Ok(drain) => {
                    // The deadline covers delivering the snapshot and waiting for commit.
                    let followup = timeout(PREPARE_DEADLINE, async {
                        send_frame(
                            &mut stream,
                            &Response::DrainPrepared {
                                terminals: drain.terminals.clone(),
                                scripts: drain.scripts.clone(),
                            },
                        )
                        .await?;
                        read_frame::<Request>(&mut stream).await
                    })
                    .await
                    .map_err(protocol)??;
                    if !matches!(followup, Request::CommitDrain) {
                        drop(drain);
                        Err(protocol("expected drain commit on this connection"))
                    } else {
                        match drain.commit().await {
                            Ok(()) => {
                                let (unpublished, ready) = oneshot::channel();
                                let (replied, reply_attempt) = oneshot::channel();
                                drained
                                    .send(DrainCompletion {
                                        unpublished,
                                        replied: reply_attempt,
                                    })
                                    .await
                                    .map_err(protocol)?;
                                let confirmation = async {
                                    ready.await.map_err(protocol)??;
                                    send_frame(&mut stream, &Response::DrainCommitted).await?;
                                    timeout(NETWORK_DEADLINE, stream.shutdown())
                                        .await
                                        .map_err(protocol)??;
                                    Ok(())
                                }
                                .await;
                                let _ = replied.send(());
                                return confirmation;
                            }
                            Err(error) => Err(error),
                        }
                    }
                }
                Err(error) => Err(error),
            }
        }
        Request::PrepareDrain => Err(protocol("terminal drain capability was not negotiated")),
        Request::CommitDrain => Err(protocol(
            "terminal drain was not prepared on this connection",
        )),
        Request::ObserveActivity => {
            let mut updates = terminals.subscribe_activity();
            send_frame(&mut stream, &Response::Ok).await?;
            let (mut reader, mut writer) = tokio::io::split(stream);
            let mut sentinel = [0u8; 1];
            loop {
                tokio::select! {
                    _ = reader.read(&mut sentinel) => return Ok(()),
                    event = updates.recv() => match event {
                        Ok(update) => send_frame(&mut writer, &Response::ActivityUpdate { update }).await?,
                        Err(_) => return Ok(()),
                    }
                }
            }
        }
        Request::SetActivity { id, state } => {
            terminals.set_activity(&id, state).map(|()| Response::Ok)
        }
        Request::ClearAttention { id, finished_only } => Ok(Response::AttentionCleared {
            changed: terminals.clear_attention(&id, finished_only),
        }),
        Request::Observe { id } => match terminals.observe(&id).await {
            Ok((replay, mut updates)) => {
                send_frame(&mut stream, &Response::Replay { replay }).await?;
                let (mut reader, mut writer) = tokio::io::split(stream);
                let mut sentinel = [0u8; 1];
                loop {
                    tokio::select! {
                        _ = reader.read(&mut sentinel) => return Ok(()),
                        output = updates.recv() => match output {
                            Ok(output) => send_frame(&mut writer, &Response::Output { output }).await?,
                            Err(_) => return Ok(()),
                        }
                    }
                }
            }
            Err(error) => Err(error),
        },
        Request::Create { options } => terminals
            .create(options)
            .await
            .map(|terminal| Response::Created { terminal }),
        Request::CreateBound {
            options,
            workspace,
            name,
        } => terminals
            .create_bound(options, workspace, name)
            .await
            .map(|terminal| Response::Created { terminal }),
        Request::CaptureLines { id, options } => terminals
            .capture_lines(&id, options)
            .await
            .map(|capture| Response::Captured { capture }),
        Request::SendKeys { id, keys, literal } => terminals
            .send_keys(&id, keys, literal)
            .await
            .map(|()| Response::Ok),
        Request::List => Ok(Response::Listed {
            terminals: terminals.list().await,
        }),
        Request::Input { id, bytes } if hello.input_stream_capability => {
            let mut input = (id, bytes);
            loop {
                if let Err(error) = terminals.input(&input.0, input.1).await {
                    break Err(error);
                }
                send_frame(&mut stream, &Response::Ok).await?;
                let next = timeout(NETWORK_DEADLINE, read_frame(&mut stream))
                    .await
                    .map_err(protocol)??;
                let Request::Input { id, bytes } = next else {
                    return Err(protocol("expected terminal input on this connection"));
                };
                input = (id, bytes);
            }
        }
        Request::Input { id, bytes } => terminals.input(&id, bytes).await.map(|()| Response::Ok),
        Request::Resize { id, rows, cols } => terminals
            .resize(&id, rows, cols)
            .await
            .map(|()| Response::Ok),
        Request::Palette { id, colors } => terminals
            .set_palette(&id, colors)
            .await
            .map(|()| Response::Ok),
        Request::Mouse { id, event } => terminals
            .send_mouse(&id, event)
            .await
            .map(|()| Response::Ok),
        Request::Replay { id } => terminals
            .replay(&id)
            .await
            .map(|replay| Response::Replay { replay }),
        Request::Close { id, missing_ok } => match terminals.close(&id).await {
            Ok(()) => Ok(Response::Ok),
            Err(TerminalError::NotFound(_)) if missing_ok => Ok(Response::Ok),
            Err(error) => Err(error),
        },
        Request::StartScript {
            workspace,
            name,
            port,
            options,
            operation_key,
        } => terminals
            .start_script(workspace, name, port, options, operation_key)
            .await
            .map(|script| Response::ScriptStarted { script }),
        Request::WaitScript {
            workspace,
            name,
            terminal_id,
            timeout_ms,
        } => {
            // Cancel the watch as soon as its caller disconnects.
            let mut extra = [0];
            tokio::select! {
                result = terminals.wait_script(workspace, name, terminal_id, timeout_ms) => {
                    result.map(|result| Response::ScriptResult { result })
                }
                _ = stream.read(&mut extra) => return Ok(()),
            }
        }
        Request::ListScripts { workspace } => terminals
            .list_scripts(&workspace)
            .map(|scripts| Response::ScriptsListed { scripts }),
        Request::ScriptInventory => Ok(Response::ScriptInventory {
            workspaces: terminals.script_inventory(),
        }),
        Request::StopScript { workspace, name } => terminals
            .stop_script(workspace, name)
            .await
            .map(|()| Response::Ok),
    };
    send_frame(
        &mut stream,
        &result.unwrap_or_else(|error| match error {
            TerminalError::ScriptAlreadyRunning(name) => Response::ScriptAlreadyRunning { name },
            TerminalError::ScriptNotFound(name) => Response::ScriptNotFound { name },
            TerminalError::ScriptRegistration => Response::InvalidScriptRegistration,
            _ => Response::Error {
                message: error.to_string(),
            },
        }),
    )
    .await
}

#[cfg(unix)]
fn private_directory(parent: &Path) -> Result<(), TerminalError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(parent) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(parent)?;
            if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
                return Err(TerminalError::Authentication);
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
fn private_directory(parent: &Path) -> Result<(), TerminalError> {
    // Use the caller's per-user profile directory. The record of a worker
    // contains its controller credential and must not be shared.
    std::fs::create_dir_all(parent)?;
    Ok(())
}

fn write_record(path: &Path, descriptor: &WorkerDescriptor) -> Result<(), TerminalError> {
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let temporary = path.with_file_name(format!(".worker-{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let result = (|| {
        #[cfg(unix)]
        if path
            .parent()
            .ok_or(TerminalError::Authentication)?
            .metadata()?
            .uid()
            != file.metadata()?.uid()
        {
            return Err(TerminalError::Authentication);
        }
        file.write_all(&serde_json::to_vec(&descriptor).map_err(protocol)?)?;
        // This capability expires with the listener. Atomic publication is
        // required for reconnects; a disk barrier cannot preserve a live PTY
        // across power loss and can stall the launcher's readiness handshake.
        drop(file);
        // Do not replace a record for another worker.
        std::fs::hard_link(&temporary, path)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temporary);
    result
}

struct Cleanup(Vec<PathBuf>);

impl Cleanup {
    fn remove(&mut self) -> Result<(), TerminalError> {
        for path in &self.0 {
            match std::fs::remove_file(path) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
        self.0.clear();
        Ok(())
    }
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct Registration {
    path: PathBuf,
    owner: WorkerDescriptor,
    retired: bool,
}

impl Registration {
    // A temporary I/O error isn't evidence that the registration changed.
    fn still_owned(&self) -> Option<bool> {
        match WorkerDescriptor::read(&self.path) {
            Ok(found) => Some(self.owner.matches(&found)),
            Err(TerminalError::Io(error)) if error.kind() != io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
        }
    }

    fn unpublish(&mut self) -> Result<(), TerminalError> {
        if self.still_owned() != Some(true) {
            return Err(protocol(
                "terminal worker registration changed before drain confirmation",
            ));
        }
        std::fs::remove_file(&self.path)?;
        self.retired = true;
        Ok(())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Automatic retirement never unlinks the shared registration path.
        if !self.retired && self.still_owned() == Some(true) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Run an isolated terminal worker until `stop` resolves or it is unregistered
/// and idle. Publish the registration after the private listener is ready.
pub async fn serve_worker(
    record: &Path,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), TerminalError> {
    let record = if record.is_absolute() {
        record.to_owned()
    } else {
        std::env::current_dir()?.join(record)
    };
    let parent = record
        .parent()
        .ok_or_else(|| protocol("worker record requires a parent directory"))?;
    private_directory(parent)?;
    // The daemon owns an exclusive lock while checking and draining this
    // runtime. No new listener can appear between its inventory and commit.
    #[cfg(unix)]
    let publishing = {
        let directory = std::fs::File::open(parent)?;
        directory
            .try_lock_shared()
            .map_err(|_| TerminalError::Retiring)?;
        directory
    };
    let mut cleanup = Cleanup(Vec::new());
    #[cfg(unix)]
    let (listener, endpoint) = {
        use std::os::unix::fs::PermissionsExt;
        let socket = parent.join(format!(
            "p-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        ));
        // Kept until the worker exits, including if its descriptor or socket
        // is unlinked while it still owns a PTY.
        use std::os::unix::fs::OpenOptionsExt;
        let marker = socket.with_extension("live");
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&marker)?;
        cleanup.0.push(marker);
        let listener = Listener::bind(&socket)?;
        cleanup.0.push(socket.clone());
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let endpoint = socket
            .to_str()
            .ok_or_else(|| protocol("worker socket path is not UTF-8"))?
            .to_owned();
        (listener, endpoint)
    };
    #[cfg(windows)]
    let (listener, endpoint) = {
        let listener = Listener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let endpoint = listener.local_addr()?.to_string();
        (listener, endpoint)
    };
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let owner = WorkerDescriptor {
        version: VERSION,
        pid: std::process::id(),
        endpoint,
        token: token.clone(),
    };
    let (manager, _activity_server) = crate::activity_http::serve().await?;
    #[cfg(unix)]
    let manager = manager.with_zsh_startup(crate::zsh::Startup::create(parent)?);
    write_record(&record, &owner)?;
    #[cfg(unix)]
    drop(publishing);
    let mut registration = Registration {
        path: record,
        owner,
        retired: false,
    };
    let mut registrations = tokio::time::interval_at(
        tokio::time::Instant::now() + REGISTRATION_INTERVAL,
        REGISTRATION_INTERVAL,
    );
    registrations.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let connections = Arc::new(Semaphore::new(128));
    let (drained, mut completion) = mpsc::channel::<DrainCompletion>(1);
    tokio::pin!(stop);
    loop {
        tokio::select! {
            Some(drain) = completion.recv() => {
                // Commit already sealed admission and reaped the children. Keep
                // the accepted socket open until the receipt is written.
                drop(listener);
                let unpublished = registration.unpublish().and_then(|()| cleanup.remove());
                let _ = drain.unpublished.send(unpublished);
                let _ = drain.replied.await;
                return Ok(());
            }
            _ = &mut stop => break,
            _ = registrations.tick() => {
                if registration.still_owned() == Some(false) && manager.retire_if_idle() {
                    registration.retired = true;
                    return Ok(());
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                if let Ok(permit) = connections.clone().try_acquire_owned() {
                    let token = token.clone();
                    let sessions = manager.clone();
                    let drained = drained.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = handle(stream, &token, sessions, drained).await;
                    });
                }
            }
        }
    }
    for session in manager.list().await {
        let _ = manager.close(&session.id).await;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn drain_does_not_acknowledge_until_registration_cleanup() {
        let (client, worker) = Stream::pair().unwrap();
        let (complete, mut completion) = mpsc::channel(1);
        let task = tokio::spawn(handle(worker, "fixture", TerminalManager::new(), complete));
        let mut client = client;
        send_frame(
            &mut client,
            &json!({
                "version": VERSION, "token":"fixture", "terminal_drain_capability":true
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            Response::Authenticated { .. }
        ));
        send_frame(&mut client, &Request::PrepareDrain)
            .await
            .unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            Response::DrainPrepared { .. }
        ));
        send_frame(&mut client, &Request::CommitDrain)
            .await
            .unwrap();
        let cleanup = completion.recv().await.unwrap();
        let mut byte = [0];
        assert_eq!(
            client.try_read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        cleanup.unpublished.send(Ok(())).unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            Response::DrainCommitted
        ));
        cleanup.replied.await.unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn input_reuses_acknowledged_channel_but_never_replays_uncertain_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("input-worker.sock");
        let listener = Listener::bind(&endpoint).unwrap();
        let worker = tokio::spawn(async move {
            for expected in [b"".as_slice(), b"ab", b"c"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let hello: Hello = read_frame(&mut stream).await.unwrap();
                assert!(hello.input_stream_capability);
                send_frame(
                    &mut stream,
                    &json!({"type":"authenticated","input_stream":true}),
                )
                .await
                .unwrap();
                for &byte in expected {
                    let Request::Input { id, bytes } = read_frame(&mut stream).await.unwrap()
                    else {
                        panic!("expected input");
                    };
                    assert_eq!(id, "t");
                    assert_eq!(bytes, [byte]);
                    if byte != b'b' {
                        send_frame(&mut stream, &Response::Ok).await.unwrap();
                    }
                }
                // The worker consumed 'b', but lost its acknowledgement.
            }
        });
        let client = TerminalClient::connect(WorkerDescriptor {
            version: VERSION,
            endpoint: endpoint.to_str().unwrap().to_owned(),
            pid: 1,
            token: "fixture".into(),
        })
        .await
        .unwrap();
        client.input("t", vec![b'a']).await.unwrap();
        assert!(client.input("t", vec![b'b']).await.is_err());
        client.input("t", vec![b'c']).await.unwrap();
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn new_client_preserves_legacy_terminal_access_without_sending_script_commands() {
        #[derive(Deserialize)]
        struct LegacyHello {
            version: u32,
            token: String,
        }
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("old-worker.sock");
        let listener = Listener::bind(&endpoint).unwrap();
        let worker = tokio::spawn(async move {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let greeting: LegacyHello = read_frame(&mut stream).await.unwrap();
                assert_eq!(greeting.version, 1);
                assert_eq!(greeting.token, "fixture");
                send_frame(&mut stream, &json!({"type":"authenticated"}))
                    .await
                    .unwrap();
                if i == 0 {
                    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                } else {
                    let request: Value = read_frame(&mut stream).await.unwrap();
                    assert_eq!(request, json!({"type":"list"}));
                    send_frame(&mut stream, &json!({"type":"listed","terminals":[]}))
                        .await
                        .unwrap();
                }
            }
        });
        let client = TerminalClient::connect(WorkerDescriptor {
            version: VERSION,
            endpoint: endpoint.to_str().unwrap().to_owned(),
            pid: 0,
            token: "fixture".into(),
        })
        .await
        .unwrap();
        assert!(matches!(
            client.list_scripts("workspace").await,
            Err(TerminalError::ScriptUnavailable)
        ));
        assert!(matches!(
            client.stop_script("workspace", "script").await,
            Err(TerminalError::ScriptUnavailable)
        ));
        assert!(matches!(
            client.script_inventory().await,
            Err(TerminalError::ScriptUnavailable)
        ));
        assert!(!client.supports_terminal_activity());
        assert!(!client.supports_input_mode_replay());
        assert!(!client.supports_grapheme_widths());
        assert!(!client.supports_palette());
        client
            .send_mouse(
                "terminal",
                crate::TerminalMouse {
                    row: 0,
                    col: 0,
                    button: 0,
                    action: crate::MouseAction::Down,
                },
            )
            .await
            .unwrap();
        assert!(!client.supports_drain());
        assert!(client.prepare_drain().await.is_err());
        assert!(matches!(
            client.clear_attention("terminal").await,
            Err(TerminalError::ActivityUnavailable)
        ));
        assert!(matches!(
            client
                .set_activity("terminal", TerminalActivityState::Working)
                .await,
            Err(TerminalError::ActivityUnavailable)
        ));
        assert!(matches!(
            client.observe_activity().await,
            Err(TerminalError::ActivityUnavailable)
        ));
        assert!(!client.supports_terminal_tools());
        assert!(matches!(
            client.send_keys("terminal", "Enter".into(), false).await,
            Err(TerminalError::ToolsUnavailable)
        ));
        assert!(client.list().await.unwrap().is_empty());
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn legacy_client_lists_terminals_on_an_activity_worker() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("new-worker.sock");
        let listener = Listener::bind(&endpoint).unwrap();
        let worker = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle(
                stream,
                "fixture",
                TerminalManager::new(),
                mpsc::channel(1).0,
            )
            .await
            .unwrap();
        });
        let mut stream = Stream::connect(&endpoint).await.unwrap();
        send_frame(&mut stream, &json!({"version":1,"token":"fixture"}))
            .await
            .unwrap();
        let reply: Value = read_frame(&mut stream).await.unwrap();
        assert_eq!(reply, json!({"type":"authenticated"}));
        send_frame(&mut stream, &json!({"type":"list"}))
            .await
            .unwrap();
        let reply: Value = read_frame(&mut stream).await.unwrap();
        assert_eq!(reply, json!({"type":"listed","terminals":[]}));
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn script_capable_worker_without_inventory_keeps_per_workspace_lists() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("legacy-scripts.sock");
        let listener = Listener::bind(&endpoint).unwrap();
        let worker = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let hello: Value = read_frame(&mut stream).await.unwrap();
            assert_eq!(hello["script_inventory_capability"], true);
            assert_eq!(hello["script_wait_capability"], true);
            send_frame(&mut stream, &json!({"type":"authenticated","scripts":true}))
                .await
                .unwrap();
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);

            let (mut stream, _) = listener.accept().await.unwrap();
            let _: Value = read_frame(&mut stream).await.unwrap();
            send_frame(&mut stream, &json!({"type":"authenticated"}))
                .await
                .unwrap();
            let request: Value = read_frame(&mut stream).await.unwrap();
            assert_eq!(
                request,
                json!({"type":"list_scripts","workspace":"workspace"})
            );
            send_frame(&mut stream, &json!({"type":"scripts_listed","scripts":[]}))
                .await
                .unwrap();
        });
        let client = TerminalClient::connect(WorkerDescriptor {
            version: VERSION,
            endpoint: endpoint.to_str().unwrap().to_owned(),
            pid: 0,
            token: "fixture".into(),
        })
        .await
        .unwrap();
        assert!(matches!(
            client.script_inventory().await,
            Err(TerminalError::ScriptUnavailable)
        ));
        assert!(matches!(
            client
                .wait_script(
                    "workspace",
                    "name",
                    "6ea9d3aa-e25a-42d1-966c-549a1edf1693",
                    20
                )
                .await,
            Err(TerminalError::ScriptWaitUnavailable)
        ));
        assert!(client.list_scripts("workspace").await.unwrap().is_empty());
        worker.await.unwrap();
    }
}
