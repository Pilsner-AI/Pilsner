//! Bounded, interactive stdio sessions. Only the sandbox supervisor can
//! create a production transport.

use super::{
    MAX_HEADER_BYTES, MAX_PROTOCOL_FRAMES, WorkerError, WorkerProgram, charge_budget, encode_frame,
    frame_length, read_limited, sandbox::Sandbox, validate, validate_message, workspace_root,
};
use pilsner_domain::worker::{WorkerKind, WorkerRequest, WorkerResult};
use serde_json::{Value, json};
use std::{collections::VecDeque, io, path::Path, process::Stdio, sync::atomic::AtomicUsize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
    time::{Duration, Instant, timeout_at},
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) mod native_debug;

#[cfg(all(
    test,
    target_os = "linux",
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests;

/// A single language server in the worker sandbox. The caller authorizes the
/// workspace and executable arguments. Use sandbox paths/URIs (e.g.
/// `file:///workspace/src/main.rs`) rather than host paths in messages.
pub struct LspSession(Session);

impl LspSession {
    /// Run the initialize handshake. Returns the server's initialize result,
    /// including capabilities. A server cannot select a different workspace.
    pub async fn start(
        program: &WorkerProgram,
        request: WorkerRequest,
        cwd: impl AsRef<Path>,
    ) -> Result<(Self, Value), WorkerError> {
        Self::initialize(Session::start(
            program,
            request,
            cwd.as_ref(),
            WorkerKind::LanguageServer,
        )?)
        .await
    }

    async fn initialize(mut session: Session) -> Result<(Self, Value), WorkerError> {
        let reply = session
            .request(
                "initialize",
                json!({
                    "processId": null,
                    "rootUri": "file:///workspace",
                    "capabilities": {},
                    "workspaceFolders": [{ "uri": "file:///workspace", "name": "workspace" }]
                }),
            )
            .await?;
        if !reply["result"]["capabilities"].is_object() {
            return Err(WorkerError::Protocol(
                "language server refused initialization",
            ));
        }
        session.notify("initialized", json!({}))?;
        Ok((Self(session), reply["result"].clone()))
    }

    /// Send a request and return its correlated JSON-RPC response, including
    /// any server error. Notifications received while waiting remain queued.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, WorkerError> {
        check_method(method, &["initialize", "initialized", "shutdown", "exit"])?;
        self.0.request(method, params).await
    }

    pub fn notify(&mut self, method: &str, params: Value) -> Result<(), WorkerError> {
        check_method(method, &["initialize", "initialized", "shutdown", "exit"])?;
        self.0.notify(method, params)
    }

    pub async fn next_notification(&mut self) -> Result<Value, WorkerError> {
        self.0.next_event().await
    }

    /// Send shutdown and exit, then collect the process status and bounded
    /// diagnostics. Dropping the session instead cancels and kills the worker.
    pub async fn shutdown(mut self) -> Result<WorkerResult, WorkerError> {
        let reply = self.0.request("shutdown", Value::Null).await?;
        if reply.get("result") != Some(&Value::Null) {
            return Err(WorkerError::Protocol("language server refused shutdown"));
        }
        self.0.notify("exit", Value::Null)?;
        self.0.finish().await
    }
}

/// A Debug Adapter Protocol session with a host-selected adapter. Reverse
/// requests are refused. The sandbox does not permit starting a debuggee
/// subprocess; an adapter must operate within its own process.
pub struct DapSession(Session);

impl DapSession {
    /// Initialize the adapter and return its capabilities.
    pub async fn start(
        program: &WorkerProgram,
        request: WorkerRequest,
        cwd: impl AsRef<Path>,
        adapter_id: &str,
    ) -> Result<(Self, Value), WorkerError> {
        check_method(adapter_id, &[])?;
        Self::initialize(
            Session::start(program, request, cwd.as_ref(), WorkerKind::Debugger)?,
            adapter_id,
        )
        .await
    }

    async fn initialize(session: Session, adapter_id: &str) -> Result<(Self, Value), WorkerError> {
        Self::initialize_with_options(session, adapter_id, false).await
    }

    async fn initialize_with_options(
        mut session: Session,
        adapter_id: &str,
        native_details: bool,
    ) -> Result<(Self, Value), WorkerError> {
        let mut options = json!({
                    "adapterID": adapter_id,
                    "clientID": "pilsner",
                    "linesStartAt1": true,
                    "columnsStartAt1": true,
                    "pathFormat": "path",
                    "supportsRunInTerminalRequest": false
        });
        if native_details {
            options["pilsnerRegisterScope"] = json!(true);
            options["pilsnerSourceLocations"] = json!(true);
        }
        let reply = session.request("initialize", options).await?;
        if reply["success"] != true {
            return Err(WorkerError::Protocol(
                "debug adapter refused initialization",
            ));
        }
        Ok((Self(session), reply["body"].clone()))
    }

    /// Send a request and return its correlated DAP response, including any
    /// adapter error. Events received while waiting remain queued.
    pub async fn request(&mut self, command: &str, arguments: Value) -> Result<Value, WorkerError> {
        check_method(command, &["initialize", "disconnect"])?;
        self.0.request(command, arguments).await
    }

    pub async fn next_event(&mut self) -> Result<Value, WorkerError> {
        self.0.next_event().await
    }

    pub async fn disconnect(mut self) -> Result<WorkerResult, WorkerError> {
        let reply = self.0.request("disconnect", json!({})).await?;
        if reply["success"] != true {
            return Err(WorkerError::Protocol("debug adapter refused disconnect"));
        }
        self.0.finish().await
    }
}

fn check_method(method: &str, reserved: &[&str]) -> Result<(), WorkerError> {
    if method.is_empty()
        || method.len() > 256
        || method.chars().any(char::is_control)
        || reserved.contains(&method)
    {
        return Err(WorkerError::Invalid(
            "invalid or reserved protocol operation".into(),
        ));
    }
    Ok(())
}

struct Session {
    kind: WorkerKind,
    transport: Option<Transport>,
    next_id: u64,
    events: VecDeque<Value>,
}

impl Session {
    fn start(
        program: &WorkerProgram,
        request: WorkerRequest,
        cwd: &Path,
        kind: WorkerKind,
    ) -> Result<Self, WorkerError> {
        validate(program, &request)?;
        if request.kind != kind {
            return Err(WorkerError::Invalid(
                "worker kind does not match the adapter".into(),
            ));
        }
        let cwd = workspace_root(cwd)?;
        let mut sandbox = Sandbox::new(program, &cwd)?;
        let deadline = Instant::now() + Duration::from_millis(request.limits.wall_clock_ms);
        let child = spawn(sandbox.command.args(&request.args))?;
        Ok(Self::new(request, child, deadline, move || {
            sandbox.was_initialized()
        }))
    }

    fn new(
        request: WorkerRequest,
        child: Child,
        deadline: Instant,
        initialized: impl FnOnce() -> bool + Send + 'static,
    ) -> Self {
        let kind = request.kind;
        Self {
            kind,
            transport: Some(Transport::new(request, child, deadline, initialized)),
            next_id: 1,
            events: VecDeque::new(),
        }
    }

    fn take_transport(&mut self) -> Result<Transport, WorkerError> {
        self.transport
            .take()
            .ok_or(WorkerError::Protocol("worker session is closed"))
    }

    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, WorkerError> {
        // A canceled or failed round drops the transport. A later caller
        // cannot mistake its eventual response for a different request.
        let mut transport = self.take_transport()?;
        let id = self.id();
        let message = match self.kind {
            WorkerKind::LanguageServer => lsp_message(Some(id), method, params),
            WorkerKind::Debugger => {
                json!({ "seq": id, "type": "request", "command": method, "arguments": params })
            }
            _ => unreachable!(),
        };
        transport.send(&message)?;
        loop {
            let incoming = transport.receive().await?;
            match self.classify(&mut transport, &incoming)? {
                Incoming::Event => self.events.push_back(incoming),
                Incoming::ReverseRequest => {}
                Incoming::Response => {
                    let matched = match self.kind {
                        WorkerKind::LanguageServer => incoming["id"] == id,
                        WorkerKind::Debugger => {
                            incoming["request_seq"] == id && incoming["command"] == method
                        }
                        _ => unreachable!(),
                    };
                    if !matched {
                        return Err(WorkerError::Protocol(
                            "worker response did not match request",
                        ));
                    }
                    self.transport = Some(transport);
                    return Ok(incoming);
                }
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), WorkerError> {
        let mut transport = self.take_transport()?;
        transport.send(&lsp_message(None, method, params))?;
        self.transport = Some(transport);
        Ok(())
    }

    async fn next_event(&mut self) -> Result<Value, WorkerError> {
        let mut transport = self.take_transport()?;
        transport.check_deadline()?;
        if let Some(event) = self.events.pop_front() {
            self.transport = Some(transport);
            return Ok(event);
        }
        loop {
            let incoming = transport.receive().await?;
            match self.classify(&mut transport, &incoming)? {
                Incoming::Event => {
                    self.transport = Some(transport);
                    return Ok(incoming);
                }
                Incoming::ReverseRequest => {}
                Incoming::Response => {
                    return Err(WorkerError::Protocol("unsolicited worker response"));
                }
            }
        }
    }

    fn classify(
        &mut self,
        transport: &mut Transport,
        incoming: &Value,
    ) -> Result<Incoming, WorkerError> {
        match self.kind {
            WorkerKind::LanguageServer if incoming.get("method").is_some() => {
                let Some(id) = incoming.get("id") else {
                    return Ok(Incoming::Event);
                };
                if !(id.is_string() || id.as_i64().is_some()) {
                    return Err(WorkerError::Protocol("invalid language server request ID"));
                }
                // Do not execute workspace edits, commands or other host
                // actions requested by the server.
                transport.send(&json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": "Client method not supported" }
                }))?;
                Ok(Incoming::ReverseRequest)
            }
            WorkerKind::LanguageServer => Ok(Incoming::Response),
            WorkerKind::Debugger if incoming["type"] == "event" => Ok(Incoming::Event),
            WorkerKind::Debugger if incoming["type"] == "request" => {
                transport.send(&json!({
                    "seq": self.id(), "type": "response", "request_seq": incoming["seq"],
                    "command": incoming["command"], "success": false,
                    "message": "Client request not supported"
                }))?;
                Ok(Incoming::ReverseRequest)
            }
            WorkerKind::Debugger => Ok(Incoming::Response),
            _ => unreachable!(),
        }
    }

    async fn finish(mut self) -> Result<WorkerResult, WorkerError> {
        self.take_transport()?.finish().await
    }
}

enum Incoming {
    Response,
    Event,
    ReverseRequest,
}

fn lsp_message(id: Option<u64>, method: &str, params: Value) -> Value {
    let mut message = json!({ "jsonrpc": "2.0", "method": method });
    if let Some(id) = id {
        message["id"] = json!(id);
    }
    if !params.is_null() {
        message["params"] = params;
    }
    message
}

struct Transport {
    outgoing: Option<mpsc::UnboundedSender<Vec<u8>>>,
    incoming: mpsc::UnboundedReceiver<Value>,
    remaining_input: usize,
    sent: usize,
    deadline: Instant,
    task: JoinHandle<Result<WorkerResult, WorkerError>>,
    native_debug: bool,
}

impl Transport {
    fn new(
        request: WorkerRequest,
        child: Child,
        deadline: Instant,
        initialized: impl FnOnce() -> bool + Send + 'static,
    ) -> Self {
        let (outgoing, input) = mpsc::unbounded_channel();
        let (output, incoming) = mpsc::unbounded_channel();
        let remaining_input = request.limits.output_bytes as usize;
        let native_debug =
            request.kind == WorkerKind::Debugger && request.limits.process_count == 2;
        let task = tokio::spawn(supervise(
            request,
            child,
            deadline,
            initialized,
            input,
            output,
        ));
        Self {
            outgoing: Some(outgoing),
            incoming,
            remaining_input,
            sent: 0,
            deadline,
            task,
            native_debug,
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), WorkerError> {
        self.check_deadline()?;
        if self.sent == MAX_PROTOCOL_FRAMES {
            return Err(WorkerError::Protocol("too many input messages"));
        }
        let mut frame = Vec::new();
        encode_frame(message, self.remaining_input, &mut frame)?;
        self.remaining_input -= frame.len();
        self.sent += 1;
        // The lifetime byte and frame caps also bound pending channel data.
        // If the actor has exited, receive or finish will report its outcome.
        if let Some(outgoing) = &self.outgoing {
            let _ = outgoing.send(frame);
        }
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value, WorkerError> {
        if let Some(message) = self.incoming.recv().await {
            self.check_deadline()?;
            return Ok(message);
        }
        let result = self.finish().await?;
        if result.status == "timed_out" {
            return Err(WorkerError::TimedOut);
        }
        if self.native_debug && !result.stderr.is_empty() {
            return Err(WorkerError::NativeDebugExited(result.stderr));
        }
        Err(WorkerError::Protocol(
            "worker exited before sending the next message",
        ))
    }

    fn check_deadline(&self) -> Result<(), WorkerError> {
        if Instant::now() >= self.deadline {
            return Err(WorkerError::TimedOut);
        }
        Ok(())
    }

    async fn finish(&mut self) -> Result<WorkerResult, WorkerError> {
        self.outgoing.take();
        (&mut self.task)
            .await
            .map_err(|_| WorkerError::Protocol("worker supervisor stopped"))?
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        // The supervised child uses kill_on_drop. Bubblewrap also tears
        // down the PID namespace when its supervising process dies.
        self.task.abort();
    }
}

fn spawn(command: &mut Command) -> Result<Child, WorkerError> {
    command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(WorkerError::Spawn)
}

async fn supervise(
    request: WorkerRequest,
    mut child: Child,
    deadline: Instant,
    initialized: impl FnOnce() -> bool,
    input: mpsc::UnboundedReceiver<Vec<u8>>,
    output: mpsc::UnboundedSender<Value>,
) -> Result<WorkerResult, WorkerError> {
    let stdin = child.stdin.take().expect("piped worker stdin");
    let stdout = child.stdout.take().expect("piped worker stdout");
    let stderr = child.stderr.take().expect("piped worker stderr");
    let limit = request.limits.output_bytes as usize;
    let budget = AtomicUsize::new(limit);
    let execution = timeout_at(deadline, async {
        tokio::try_join!(
            async {
                tokio::select! {
                    status = child.wait() => status.map_err(WorkerError::Io),
                    written = write_frames(stdin, input) => {
                        written?;
                        child.wait().await.map_err(WorkerError::Io)
                    }
                }
            },
            read_frames(stdout, request.kind, &budget, &output),
            read_limited(stderr, &budget),
        )
    })
    .await;
    let (status, stderr) = match execution {
        Ok(Ok((status, (), stderr))) => (Some(status), stderr),
        failed => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            match failed {
                Ok(Err(error)) => return Err(error),
                Err(_) => (None, Vec::new()),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    };
    if status.is_some() && !initialized() {
        return Err(WorkerError::Sandbox(
            String::from_utf8_lossy(&stderr).trim().to_owned(),
        ));
    }
    let raw_stderr_len = stderr.len();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    // Invalid UTF-8 in stderr can expand after transcoding. Keep the same
    // shared cap for diagnostics and the raw frames that passed validation.
    let consumed = limit - budget.load(std::sync::atomic::Ordering::Relaxed);
    if status.is_some() && consumed - raw_stderr_len + stderr.len() > limit {
        return Err(WorkerError::OutputLimit);
    }
    Ok(WorkerResult {
        request_id: request.id,
        status: match status {
            Some(status) if status.success() => "completed",
            Some(_) => "failed",
            None => "timed_out",
        }
        .into(),
        exit_code: status.and_then(|status| status.code()),
        stdout: String::new(),
        stderr,
        artifacts: Vec::new(),
    })
}

async fn write_frames(
    mut writer: impl AsyncWrite + Unpin,
    mut input: mpsc::UnboundedReceiver<Vec<u8>>,
) -> Result<(), WorkerError> {
    while let Some(frame) = input.recv().await {
        match writer.write_all(&frame).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(WorkerError::Io(error)),
        }
    }
    writer.shutdown().await.map_err(WorkerError::Io)
}

async fn read_frames(
    reader: impl AsyncRead + Unpin,
    kind: WorkerKind,
    budget: &AtomicUsize,
    output: &mpsc::UnboundedSender<Value>,
) -> Result<(), WorkerError> {
    let mut reader = BufReader::new(reader);
    let mut count = 0;
    let mut header = Vec::with_capacity(MAX_HEADER_BYTES);
    loop {
        header.clear();
        loop {
            match reader.read_u8().await {
                Ok(byte) => header.push(byte),
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return if header.is_empty() {
                        Ok(())
                    } else {
                        Err(WorkerError::Protocol("truncated output header"))
                    };
                }
                Err(error) => return Err(WorkerError::Io(error)),
            }
            if header.ends_with(b"\r\n\r\n") {
                break;
            }
            if header.len() == MAX_HEADER_BYTES {
                return Err(WorkerError::Protocol("oversized output header"));
            }
        }
        if count == MAX_PROTOCOL_FRAMES {
            return Err(WorkerError::Protocol("too many output messages"));
        }
        let length = frame_length(&header[..header.len() - 4])?;
        let bytes = header
            .len()
            .checked_add(length)
            .ok_or(WorkerError::OutputLimit)?;
        charge_budget(budget, bytes)?;
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                WorkerError::Protocol("truncated output frame")
            } else {
                WorkerError::Io(error)
            }
        })?;
        let message = serde_json::from_slice(&body)
            .map_err(|_| WorkerError::Protocol("invalid JSON output"))?;
        validate_message(kind, &message, true)?;
        // JSON-RPC cannot use both request and response fields.
        if kind == WorkerKind::LanguageServer
            && message.get("method").is_some()
            && (message.get("result").is_some() || message.get("error").is_some())
        {
            return Err(WorkerError::Protocol("ambiguous JSON-RPC message"));
        }
        count += 1;
        if output.send(message).is_err() {
            return Ok(());
        }
    }
}
