//! Linux worker execution. A host chooses the executable and runtime mounts;
//! untrusted requests choose only bounded arguments to that named program.

mod protocol;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod real_tools;
mod sandbox;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use protocol::native_debug::{
    DebugBreakpoint, DebugBreakpointOutcome, DebugOutcome, DebugRegisters, DebugSource, DebugStop,
    NativeDebugProgram, NativeDebugResult, native_debug_worker_main, run_native_debug,
    run_native_debug_to_breakpoint, run_native_debug_with_source_step,
};
pub use protocol::{DapSession, LspSession};

use pilsner_domain::worker::{WorkerKind, WorkerRequest, WorkerResult};
use serde_json::Value;
use std::{
    io,
    path::{Component, Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const MAX_MOUNTS: usize = 16;
const MAX_PROTOCOL_FRAMES: usize = 256;
const MAX_HEADER_BYTES: usize = 1024;

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("invalid worker request: {0}")]
    Invalid(String),
    #[error("worker sandbox unavailable: {0}")]
    Sandbox(String),
    #[error("worker could not start: {0}")]
    Spawn(#[source] io::Error),
    #[error("worker I/O failed: {0}")]
    Io(#[source] io::Error),
    #[error("worker output exceeded its budget")]
    OutputLimit,
    #[error("invalid worker protocol: {0}")]
    Protocol(&'static str),
    #[error("native debug adapter stopped before completing the exchange: {0}")]
    NativeDebugExited(String),
    #[error("native debug adapter does not support source breakpoints")]
    UnsupportedNativeBreakpoint,
    #[error("worker session reached its wall-clock limit")]
    TimedOut,
}

#[derive(Debug)]
struct RuntimeMount {
    source: PathBuf,
    destination: PathBuf,
}

/// Trusted host configuration for one kind of worker. Never construct this
/// from workspace files, a capability manifest, or an untrusted wire request.
#[derive(Debug)]
pub struct WorkerProgram {
    kind: WorkerKind,
    command: PathBuf,
    executable: PathBuf,
    runtime_mounts: Vec<RuntimeMount>,
}

impl WorkerProgram {
    pub fn new(kind: WorkerKind, executable: impl AsRef<Path>) -> Result<Self, WorkerError> {
        let command = executable.as_ref();
        let executable = canonical_source(command)?;
        if !executable.is_file() {
            return Err(WorkerError::Invalid(
                "worker executable must be a regular file".into(),
            ));
        }
        Ok(Self {
            kind,
            command: command.to_owned(),
            executable,
            runtime_mounts: Vec::new(),
        })
    }

    /// Expose an explicitly approved runtime asset read-only. Destination must
    /// be directly below /runtime or an exact Python standard-library path.
    pub fn with_runtime_mount(
        mut self,
        source: impl AsRef<Path>,
        destination: impl AsRef<Path>,
    ) -> Result<Self, WorkerError> {
        let source = canonical_source(source.as_ref())?;
        let destination = destination.as_ref();
        let leaf = destination
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let runtime_asset = destination.parent() == Some(Path::new("/runtime"))
            && leaf != "worker"
            && !leaf.is_empty()
            && leaf
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c));
        let python_stdlib = self.executable.file_name().and_then(|value| value.to_str())
            == Some(leaf)
            && destination.parent() == Some(Path::new("/usr/lib"))
            && leaf.strip_prefix("python3.").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit())
            })
            && source == destination;
        if self.runtime_mounts.len() >= MAX_MOUNTS
            || !(runtime_asset || python_stdlib)
            || self
                .runtime_mounts
                .iter()
                .any(|item| item.destination == destination)
            || !(source.is_file() || source.is_dir())
        {
            return Err(WorkerError::Invalid("invalid worker runtime mount".into()));
        }
        self.runtime_mounts.push(RuntimeMount {
            source,
            destination: destination.to_owned(),
        });
        Ok(self)
    }
}

fn canonical_source(source: &Path) -> Result<PathBuf, WorkerError> {
    if !source.is_absolute()
        || source
            .components()
            .any(|segment| matches!(segment, Component::ParentDir))
    {
        return Err(WorkerError::Invalid(
            "worker mount must be an absolute host path".into(),
        ));
    }
    let resolved = source.canonicalize().map_err(WorkerError::Io)?;
    if resolved == Path::new("/") {
        return Err(WorkerError::Invalid(
            "worker cannot mount the host root".into(),
        ));
    }
    Ok(resolved)
}

fn workspace_root(cwd: &Path) -> Result<PathBuf, WorkerError> {
    let cwd = canonical_source(cwd)?;
    let is_home = std::env::var_os("HOME")
        .and_then(|home| Path::new(&home).canonicalize().ok())
        .is_some_and(|home| home.starts_with(&cwd));
    if !cwd.is_dir()
        || is_home
        || [
            "/dev", "/etc", "/home", "/proc", "/root", "/run", "/sys", "/usr",
        ]
        .into_iter()
        .any(|dir| cwd == Path::new(dir) || (dir != "/home" && cwd.starts_with(dir)))
    {
        return Err(WorkerError::Invalid(
            "use a specific workspace directory, not a system or home directory".into(),
        ));
    }
    Ok(cwd)
}

fn validate(program: &WorkerProgram, request: &WorkerRequest) -> Result<(), WorkerError> {
    request
        .validate()
        .map_err(|error| WorkerError::Invalid(error.to_string()))?;
    if request.kind != program.kind || Path::new(&request.command) != program.command {
        return Err(WorkerError::Invalid(
            "worker request does not match the host-selected program".into(),
        ));
    }
    if request.limits.network
        || request.limits.process_count != 1
        || !request.environment_keys.is_empty()
    {
        return Err(WorkerError::Invalid(
            "sandbox supports one process with threads, no network, and no inherited environment"
                .into(),
        ));
    }
    Ok(())
}

fn protocol(kind: WorkerKind) -> bool {
    matches!(kind, WorkerKind::LanguageServer | WorkerKind::Debugger)
}

/// Execute a Python or Bun worker. The caller supplies the authorized
/// workspace directory; it is visible read-only at /workspace.
pub async fn run_worker(
    program: &WorkerProgram,
    request: WorkerRequest,
    cwd: impl AsRef<Path>,
) -> Result<WorkerResult, WorkerError> {
    if protocol(request.kind) {
        return Err(WorkerError::Invalid(
            "language tools require framed stdio".into(),
        ));
    }
    let (result, _) = execute(program, request, cwd.as_ref(), None).await?;
    Ok(result)
}

/// Bounded LSP/DAP stdio exchange. Requests are sent in order and stdin
/// closes after the batch. This does not keep an editor session alive.
pub async fn run_protocol_worker(
    program: &WorkerProgram,
    request: WorkerRequest,
    cwd: impl AsRef<Path>,
    messages: &[Value],
) -> Result<(WorkerResult, Vec<Value>), WorkerError> {
    validate(program, &request)?;
    if !protocol(request.kind) {
        return Err(WorkerError::Invalid(
            "framed stdio requires a language tool".into(),
        ));
    }
    let input = encode_frames(request.kind, messages, request.limits.output_bytes as usize)?;
    let kind = request.kind;
    let (result, output) = execute(program, request, cwd.as_ref(), Some(input)).await?;
    let messages = decode_frames(kind, &output)?;
    Ok((result, messages))
}

async fn execute(
    program: &WorkerProgram,
    request: WorkerRequest,
    cwd: &Path,
    input: Option<Vec<u8>>,
) -> Result<(WorkerResult, Vec<u8>), WorkerError> {
    validate(program, &request)?;
    let cwd = workspace_root(cwd)?;
    let mut sandbox = sandbox::Sandbox::new(program, &cwd)?;
    let framed = input.is_some();
    let mut child = sandbox
        .command
        .args(&request.args)
        .stdin(if framed {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(WorkerError::Spawn)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped worker stdout");
    let stderr = child.stderr.take().expect("piped worker stderr");
    let budget = AtomicUsize::new(request.limits.output_bytes as usize);

    let write_input = async {
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            match stdin.write_all(&input).await {
                Ok(()) => {}
                // A failed sandbox or adapter may close stdin before consuming it.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
                Err(e) => return Err(WorkerError::Io(e)),
            }
        }
        Ok(())
    };
    let execution = timeout(Duration::from_millis(request.limits.wall_clock_ms), async {
        tokio::try_join!(
            async { child.wait().await.map_err(WorkerError::Io) },
            read_limited(stdout, &budget),
            read_limited(stderr, &budget),
            write_input
        )
    })
    .await;

    let (status, output, stderr) = match execution {
        Ok(Ok((status, stdout, stderr, ()))) => (Some(status), stdout, stderr),
        failed => {
            // Bubblewrap owns the PID namespace. Killing it tears down every
            // remaining process; kill_on_drop also covers caller cancellation.
            let _ = child.kill().await;
            let _ = child.wait().await;
            match failed {
                Ok(Err(error)) => return Err(error),
                Err(_) => (None, Vec::new(), Vec::new()),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    };
    if status.is_some() && !sandbox.was_initialized() {
        // Bubblewrap's pre-exec diagnostics are size-bounded by the same read.
        return Err(WorkerError::Sandbox(
            String::from_utf8_lossy(&stderr).trim().to_owned(),
        ));
    }
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let stdout = if framed {
        String::new()
    } else {
        String::from_utf8_lossy(&output).into_owned()
    };
    if stdout.len().saturating_add(stderr.len()) > request.limits.output_bytes as usize {
        return Err(WorkerError::OutputLimit);
    }
    let result = WorkerResult {
        request_id: request.id,
        status: match status {
            Some(status) if status.success() => "completed",
            Some(_) => "failed",
            None => "timed_out",
        }
        .into(),
        exit_code: status.and_then(|exit: ExitStatus| exit.code()),
        stdout,
        stderr,
        artifacts: Vec::new(),
    };
    result
        .validate(&request.limits)
        .map_err(|error| WorkerError::Invalid(error.to_string()))?;
    Ok((result, output))
}

async fn read_limited<R: AsyncRead + Unpin>(
    mut reader: R,
    budget: &AtomicUsize,
) -> Result<Vec<u8>, WorkerError> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        let read = reader.read(&mut buffer).await.map_err(WorkerError::Io)?;
        if read == 0 {
            return Ok(output);
        }
        charge_budget(budget, read)?;
        output.extend_from_slice(&buffer[..read]);
    }
}

fn charge_budget(budget: &AtomicUsize, bytes: usize) -> Result<(), WorkerError> {
    budget
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
            left.checked_sub(bytes)
        })
        .map(|_| ())
        .map_err(|_| WorkerError::OutputLimit)
}

fn validate_message(kind: WorkerKind, message: &Value, incoming: bool) -> Result<(), WorkerError> {
    let non_empty = |field: &str| {
        message[field]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    };
    let dap = || message["seq"].as_u64().is_some_and(|value| value > 0);
    let valid = match kind {
        WorkerKind::LanguageServer => {
            message["jsonrpc"] == "2.0"
                && (non_empty("method")
                    || (incoming
                        && message.get("id").is_some()
                        && (message.get("result").is_some() ^ message.get("error").is_some())))
        }
        WorkerKind::Debugger if dap() => match message["type"].as_str() {
            Some("request") => non_empty("command"),
            Some("event") if incoming => non_empty("event"),
            Some("response") if incoming => {
                non_empty("command")
                    && message["request_seq"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
                    && message["success"].is_boolean()
            }
            _ => false,
        },
        _ => false,
    };
    if !valid {
        return Err(WorkerError::Protocol(
            "message does not match the worker protocol",
        ));
    }
    Ok(())
}

fn encode_frames(
    kind: WorkerKind,
    messages: &[Value],
    budget: usize,
) -> Result<Vec<u8>, WorkerError> {
    if messages.len() > MAX_PROTOCOL_FRAMES {
        return Err(WorkerError::Protocol("too many input messages"));
    }
    let mut output = Vec::new();
    for message in messages {
        validate_message(kind, message, false)?;
        encode_frame(message, budget, &mut output)?;
    }
    Ok(output)
}

fn encode_frame(message: &Value, budget: usize, output: &mut Vec<u8>) -> Result<(), WorkerError> {
    // Reserve a length line before serialization and enforce the limit
    // while writing rather than allocating a giant body.
    let mut body = BoundedBody {
        bytes: Vec::new(),
        max: budget.saturating_sub(output.len()).saturating_sub(32),
    };
    serde_json::to_writer(&mut body, message)
        .map_err(|_| WorkerError::Protocol("input message exceeds its budget"))?;
    output.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.bytes.len()).as_bytes());
    output.extend(body.bytes);
    Ok(())
}

struct BoundedBody {
    bytes: Vec<u8>,
    max: usize,
}

impl io::Write for BoundedBody {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.len() > self.max.saturating_sub(self.bytes.len()) {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decode_frames(kind: WorkerKind, mut data: &[u8]) -> Result<Vec<Value>, WorkerError> {
    let mut result = Vec::new();
    while !data.is_empty() {
        if result.len() == MAX_PROTOCOL_FRAMES {
            return Err(WorkerError::Protocol("too many output messages"));
        }
        let header_len = data[..data.len().min(MAX_HEADER_BYTES)]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or(WorkerError::Protocol("missing or oversized output header"))?;
        let length = frame_length(&data[..header_len])?;
        data = &data[header_len + 4..];
        let body = data
            .get(..length)
            .ok_or(WorkerError::Protocol("truncated output frame"))?;
        let message = serde_json::from_slice(body)
            .map_err(|_| WorkerError::Protocol("invalid JSON output"))?;
        validate_message(kind, &message, true)?;
        result.push(message);
        data = &data[length..];
    }
    Ok(result)
}

fn frame_length(header: &[u8]) -> Result<usize, WorkerError> {
    let header =
        std::str::from_utf8(header).map_err(|_| WorkerError::Protocol("invalid output header"))?;
    let mut length = None;
    for line in header.split("\r\n") {
        let (name, value) = line
            .split_once(':')
            .ok_or(WorkerError::Protocol("malformed output header"))?;
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            if length.is_some() || value.is_empty() || !value.bytes().all(|c| c.is_ascii_digit()) {
                return Err(WorkerError::Protocol("invalid or duplicate Content-Length"));
            }
            length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| WorkerError::Protocol("invalid Content-Length"))?,
            );
        }
    }
    length.ok_or(WorkerError::Protocol("missing Content-Length"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::worker::WorkerLimits;
    use serde_json::json;

    fn request(kind: WorkerKind, args: Vec<String>) -> WorkerRequest {
        WorkerRequest {
            id: "worker-test".into(),
            workspace_id: "workspace-test".into(),
            kind,
            command: "/usr/bin/python3".into(),
            args,
            environment_keys: Vec::new(),
            limits: WorkerLimits::default(),
        }
    }

    #[test]
    fn explicit_program_and_supported_isolation_are_required() {
        let executable = std::env::current_exe().unwrap();
        let program = WorkerProgram::new(WorkerKind::Python, &executable).unwrap();
        let mut request = request(WorkerKind::Python, vec![]);
        request.command = executable.to_str().unwrap().into();
        assert!(validate(&program, &request).is_ok());
        request.limits.network = true;
        assert!(validate(&program, &request).is_err());
        request.limits.network = false;
        request.limits.process_count = 2;
        assert!(validate(&program, &request).is_err());
        request.limits.process_count = 1;
        request.environment_keys.push("PATH".into());
        assert!(validate(&program, &request).is_err());
        request.environment_keys.clear();
        request.command = "/usr/bin/false".into();
        assert!(validate(&program, &request).is_err());
        assert!(workspace_root(Path::new("/")).is_err());
        assert!(program.with_runtime_mount("/usr", "/").is_err());
    }

    #[test]
    fn validates_bounded_lsp_and_dap_messages() {
        let lsp = json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{}});
        let dap = json!({"seq":1,"type":"request","command":"initialize","arguments":{}});
        for (kind, message) in [
            (WorkerKind::LanguageServer, lsp),
            (WorkerKind::Debugger, dap),
        ] {
            let encoded = encode_frames(kind, std::slice::from_ref(&message), 1024).unwrap();
            assert_eq!(
                decode_frames(kind, &encoded).unwrap(),
                vec![message.clone()]
            );
            assert!(encode_frames(kind, &[message], 48).is_err());
            assert!(decode_frames(kind, &encoded[..encoded.len() - 1]).is_err());
        }
        assert!(
            decode_frames(
                WorkerKind::Debugger,
                b"Content-Length: 1\r\nContent-Length: 1\r\n\r\n0"
            )
            .is_err()
        );
        assert!(decode_frames(WorkerKind::LanguageServer, &[b'x'; 2048]).is_err());
    }

    #[tokio::test]
    async fn combined_output_budget_rejects_oversize() {
        let budget = AtomicUsize::new(8);
        assert_eq!(read_limited(&b"1234"[..], &budget).await.unwrap(), b"1234");
        assert!(matches!(
            read_limited(&b"56789"[..], &budget).await,
            Err(WorkerError::OutputLimit)
        ));
    }

    #[cfg(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn linux_sandbox_isolation_and_cleanup() {
        let base = tempfile::tempdir().unwrap();
        let cwd = base.path().join("workspace");
        std::fs::create_dir(&cwd).unwrap();
        let secret = base.path().join("synthetic-secret");
        std::fs::write(&secret, "outside is private").unwrap();
        std::fs::write(cwd.join("note.txt"), "workspace note").unwrap();
        std::os::unix::fs::symlink(&secret, cwd.join("outside")).unwrap();
        let python = Path::new("/usr/bin/python3");
        let executable = python.canonicalize().unwrap();
        let library = Path::new("/usr/lib").join(executable.file_name().unwrap());
        let program = WorkerProgram::new(WorkerKind::Python, python)
            .unwrap()
            .with_runtime_mount(&library, &library)
            .unwrap();
        let code = "import os,socket,pathlib; assert os.getcwd()=='/workspace'; assert pathlib.Path('note.txt').read_text()=='workspace note'; assert not pathlib.Path('outside').exists(); assert 'CARGO_HOME' not in os.environ; assert os.environ['HOME']=='/tmp'; assert not os.access('/workspace',os.W_OK); open('/tmp/output','w').write('ok'); assert os.statvfs('/tmp').f_blocks * os.statvfs('/tmp').f_frsize <= 64*1024*1024; print('sandbox active')";
        let result = run_worker(
            &program,
            request(
                WorkerKind::Python,
                vec!["-I".into(), "-c".into(), code.into()],
            ),
            &cwd,
        )
        .await;
        match result {
            Ok(result) => {
                assert_eq!(result.status, "completed", "{}", result.stderr);
                assert_eq!(result.stdout, "sandbox active\n");
            }
            Err(WorkerError::Sandbox(error))
                if std::env::var_os("PILSNER_REQUIRE_WORKER_SANDBOX").is_none() =>
            {
                eprintln!("sandbox unavailable (worker did not run): {error}");
                return;
            }
            other => panic!("expected working Linux sandbox, got {other:?}"),
        }
        assert!(!cwd.join("output").exists());

        let mut sleeping = request(
            WorkerKind::Python,
            vec![
                "-I".into(),
                "-c".into(),
                "import time; time.sleep(5)".into(),
            ],
        );
        sleeping.limits.wall_clock_ms = 100;
        let timeout_result = run_worker(&program, sleeping, &cwd).await.unwrap();
        assert_eq!(timeout_result.status, "timed_out");
        assert!(timeout_result.exit_code.is_none());

        let mut loud = request(
            WorkerKind::Python,
            vec!["-I".into(), "-c".into(), "print('x'*10000)".into()],
        );
        loud.limits.output_bytes = 128;
        assert!(matches!(
            run_worker(&program, loud, &cwd).await,
            Err(WorkerError::OutputLimit)
        ));
        let cases = [
            (
                WorkerKind::LanguageServer,
                json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
                json!({"jsonrpc":"2.0","id":1,"result":{}}),
            ),
            (
                WorkerKind::Debugger,
                json!({"seq":1,"type":"request","command":"initialize"}),
                json!({"seq":1,"type":"response","request_seq":1,"success":true,"command":"initialize"}),
            ),
        ];
        for (kind, request_frame, response_frame) in cases {
            let adapter = WorkerProgram::new(kind, python)
                .unwrap()
                .with_runtime_mount(&library, &library)
                .unwrap();
            let response_body = response_frame.to_string();
            let code = format!(
                "import sys; request=sys.stdin.buffer.read(); assert request.startswith(b'Content-Length: '); print('Content-Length: {}\\r\\n\\r\\n{}',end='')",
                response_body.len(),
                response_body
            );
            let (status, frames) = run_protocol_worker(
                &adapter,
                request(kind, vec!["-I".into(), "-c".into(), code]),
                &cwd,
                &[request_frame],
            )
            .await
            .unwrap();
            assert_eq!(status.status, "completed", "{}", status.stderr);
            assert_eq!(frames, vec![response_frame]);
        }
    }
}
