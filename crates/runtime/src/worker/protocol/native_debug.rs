//! A native DAP session for one explicitly admitted, single-threaded Linux ELF.
//! The generic DAP session and its process limit are independent of this profile.

mod adapter;
mod source;

use super::*;
use crate::worker::canonical_source;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Component, PathBuf},
};

const TARGET: &str = "/runtime/debuggee";
const ADAPTER_ID: &str = "pilsner-native";
const FRAME: u64 = 1;
const REGISTER_SCOPE: u64 = 2;
const MAX_SOURCE_PATH: usize = 4096;
const REGISTER_NAMES: [&str; 17] = [
    "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15", "rip",
];

/// Host-selected native worker and executable. Construct only after the caller
/// has authorized execution of this specific artifact in the selected workspace.
pub struct NativeDebugProgram(WorkerProgram);

impl NativeDebugProgram {
    pub fn new(
        worker: impl AsRef<Path>,
        executable: impl AsRef<Path>,
    ) -> Result<Self, WorkerError> {
        let executable = canonical_source(executable.as_ref())?;
        let mut header = [0; 20];
        if !executable.is_file()
            || File::open(&executable)
                .and_then(|mut file| file.read_exact(&mut header))
                .is_err()
            || &header[..6] != b"\x7fELF\x02\x01"
            || !matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3)
            || u16::from_le_bytes([header[18], header[19]]) != 62
        {
            return Err(WorkerError::Invalid(
                "native debug requires a host-selected x86-64 Linux ELF".into(),
            ));
        }
        let worker = WorkerProgram::new(WorkerKind::Debugger, worker)?
            .with_runtime_mount(executable, TARGET)?;
        Ok(Self(worker))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebugOutcome {
    Exited(i32),
    Signaled(i32),
    ReplacedExecutable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugStop {
    pub thread_id: u32,
    pub instruction_pointer: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registers: Option<DebugRegisters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<DebugSource>,
}

/// An untrusted hint from the executable. Callers must scope it to
/// an authorized source file before exposing it to a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugSource {
    pub path: String,
    pub line: u32,
}

impl DebugSource {
    fn from_parts(path: &str, line: u32) -> Option<Self> {
        ((1..=MAX_SOURCE_PATH).contains(&path.len())
            && !path.chars().any(char::is_control)
            && line > 0)
            .then(|| Self {
                path: path.to_owned(),
                line,
            })
    }
}

/// One source line already authorized by the host, relative to its workspace.
/// The root is used only for lexical DWARF matching; it is never mounted.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DebugBreakpoint {
    source: DebugSource,
    root: String,
}

impl DebugBreakpoint {
    pub fn new(root: &Path, path: &str, line: u32) -> Result<Self, WorkerError> {
        let target = DebugSource::from_parts(path, line)
            .zip(root.to_str())
            .map(|(source, root)| Self {
                source,
                root: root.into(),
            })
            .filter(Self::valid)
            .filter(|target| serde_json::to_vec(target).is_ok_and(|bytes| bytes.len() <= 7 * 1024));
        target.ok_or_else(|| WorkerError::Invalid("invalid native breakpoint source".into()))
    }

    fn valid(&self) -> bool {
        let path = Path::new(&self.source.path);
        Path::new(&self.root).is_absolute()
            && DebugSource::from_parts(&self.root, self.source.line).is_some()
            && DebugSource::from_parts(&self.source.path, self.source.line).is_some()
            && path.extension().is_some_and(|ext| ext == "rs")
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            && !self.source.path.contains([':', '\\'])
            && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
    }

    fn matches(&self, source: &DebugSource) -> bool {
        if source.line != self.source.line {
            return false;
        }
        let path = Path::new(&source.path);
        let relative = if path.is_absolute() {
            let Ok(relative) = path.strip_prefix(&self.root) else {
                return false;
            };
            relative
        } else {
            path
        };
        relative
            .components()
            .filter(|part| *part != Component::CurDir)
            .eq(Path::new(&self.source.path).components())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebugBreakpointOutcome {
    Hit,
    Limit,
    Exited,
    Interrupted,
    Unmapped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugRegisters([u64; REGISTER_NAMES.len()]);

impl DebugRegisters {
    pub fn iter(self) -> impl Iterator<Item = (&'static str, u64)> {
        REGISTER_NAMES.into_iter().zip(self.0)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDebugResult {
    pub entry: DebugStop,
    pub stepped: DebugStop,
    /// A line search was armed. The host must still authorize the resulting
    /// location before reporting that it reached a different source line.
    #[serde(default)]
    pub source_step: bool,
    /// Before a second stop, the entry is the only available snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoint: Option<DebugBreakpointOutcome>,
    pub outcome: DebugOutcome,
    pub output: String,
    pub worker: WorkerResult,
}

/// Stop the admitted debuggee at entry, inspect its registers, step one
/// instruction, then continue to exit. No arbitrary DAP commands or attach
/// are exposed. Output and all protocol traffic share the session budgets.
pub async fn run_native_debug(
    program: &NativeDebugProgram,
    request: WorkerRequest,
    cwd: impl AsRef<Path>,
) -> Result<NativeDebugResult, WorkerError> {
    run_native_debug_with_source_step(program, request, cwd, |_| async { false }).await
}

/// Search for the next mapped line only if the host authorizes the entry
/// source. A missing mapping, denied source, or older worker uses one
/// instruction. The search and the authorization share the session deadline.
pub async fn run_native_debug_with_source_step<F, Permit>(
    program: &NativeDebugProgram,
    request: WorkerRequest,
    cwd: impl AsRef<Path>,
    permit_source: Permit,
) -> Result<NativeDebugResult, WorkerError>
where
    F: Future<Output = bool>,
    Permit: FnOnce(DebugSource) -> F,
{
    run(program, request, cwd.as_ref(), permit_source, None).await
}

/// Run from entry toward one pre-authorized line, without patching the image.
pub async fn run_native_debug_to_breakpoint(
    program: &NativeDebugProgram,
    request: WorkerRequest,
    cwd: impl AsRef<Path>,
    breakpoint: DebugBreakpoint,
) -> Result<NativeDebugResult, WorkerError> {
    run(
        program,
        request,
        cwd.as_ref(),
        |_| async { false },
        Some(breakpoint),
    )
    .await
}

async fn run<F: Future<Output = bool>>(
    program: &NativeDebugProgram,
    request: WorkerRequest,
    cwd: &Path,
    permit_source: impl FnOnce(DebugSource) -> F,
    breakpoint: Option<DebugBreakpoint>,
) -> Result<NativeDebugResult, WorkerError> {
    // Native debug is the only two-process profile. Reuse all generic
    // admission checks, including kind, command, environment, and network.
    if request.limits.process_count != 2 || !request.args.is_empty() {
        return Err(WorkerError::Invalid(
            "native debug requires exactly two processes and no adapter arguments".into(),
        ));
    }
    let mut validation = request.clone();
    validation.limits.process_count = 1;
    validate(&program.0, &validation)?;
    let cwd = workspace_root(cwd)?;
    let mut sandbox = Sandbox::for_native_debug(&program.0, &cwd)?;
    let deadline = Instant::now() + Duration::from_millis(request.limits.wall_clock_ms);
    let child = spawn(&mut sandbox.command)?;
    let session = Session::new(request, child, deadline, move || sandbox.was_initialized());
    lifecycle(session, deadline, permit_source, breakpoint).await
}

async fn lifecycle<F: Future<Output = bool>>(
    session: Session,
    deadline: Instant,
    permit_source: impl FnOnce(DebugSource) -> F,
    breakpoint: Option<DebugBreakpoint>,
) -> Result<NativeDebugResult, WorkerError> {
    let (DapSession(mut session), capabilities) =
        DapSession::initialize_with_options(session, ADAPTER_ID, true).await?;
    let register_scope = capabilities["pilsnerRegisterScope"] == true;
    let source_locations = capabilities["pilsnerSourceLocations"] == true;
    if breakpoint.is_some()
        && (!source_locations || capabilities["pilsnerSourceBreakpoint"] != true)
    {
        return Err(WorkerError::UnsupportedNativeBreakpoint);
    }
    if capabilities["supportsConfigurationDoneRequest"] != true {
        return Err(WorkerError::Protocol(
            "native debug adapter cannot configure",
        ));
    }
    let mut output = String::new();
    expect_event(&mut session, "initialized", &mut output).await?;
    request(&mut session, "launch", json!({ "program": TARGET })).await?;
    request(&mut session, "configurationDone", json!({})).await?;
    let entry = stopped(
        &mut session,
        "entry",
        &mut output,
        register_scope,
        source_locations,
    )
    .await?;
    let mut source_step = false;
    let mut breakpoint_outcome = None;
    let mut stepped = entry.clone();
    let exit =
        if let Some(target) = breakpoint {
            request(&mut session, "stepIn", json!({
            "threadId": entry.thread_id, "granularity": "pilsnerBreakpoint", "target": target
        })).await?;
            let event = next_event(&mut session, &mut output).await?;
            if event["event"] == "exited" {
                breakpoint_outcome = Some(DebugBreakpointOutcome::Exited);
                event["body"].clone()
            } else {
                let body = &event["body"];
                if event["event"] != "stopped" || body["reason"] != "breakpoint" {
                    return Err(WorkerError::Protocol("unexpected native breakpoint event"));
                }
                let status = serde_json::from_value::<DebugBreakpointOutcome>(
                    body["pilsnerBreakpoint"].clone(),
                )
                .ok()
                .filter(|status| *status != DebugBreakpointOutcome::Exited)
                .ok_or(WorkerError::Protocol("invalid native breakpoint outcome"))?;
                breakpoint_outcome = Some(status);
                stepped =
                    inspect_stop(&mut session, body, register_scope, source_locations).await?;
                if status == DebugBreakpointOutcome::Hit
                    && !stepped
                        .source
                        .as_ref()
                        .is_some_and(|source| target.matches(source))
                {
                    return Err(WorkerError::Protocol(
                        "native breakpoint stop did not match target",
                    ));
                }
                resume(&mut session, &entry, &stepped, &mut output).await?
            }
        } else {
            if capabilities["pilsnerSourceStep"] == true
                && let Some(source) = entry.source.clone()
            {
                source_step = tokio::time::timeout_at(deadline, permit_source(source))
                    .await
                    .map_err(|_| WorkerError::TimedOut)?;
            }
            request(
                &mut session,
                "stepIn",
                json!({ "threadId": entry.thread_id,
                "granularity": if source_step { "line" } else { "instruction" } }),
            )
            .await?;
            stepped = stopped(
                &mut session,
                "step",
                &mut output,
                register_scope,
                source_locations,
            )
            .await?;
            resume(&mut session, &entry, &stepped, &mut output).await?
        };
    let code = serde_json::from_value::<i32>(exit["exitCode"].clone())
        .map_err(|_| WorkerError::Protocol("invalid native debug exit code"))?;
    let outcome = match exit["pilsnerOutcome"].as_str() {
        Some("exited") if (0..=255).contains(&code) => DebugOutcome::Exited(code),
        Some("signaled") if (129..=192).contains(&code) => DebugOutcome::Signaled(code - 128),
        Some("replacedExecutable") if code == 128 + libc::SIGKILL => {
            DebugOutcome::ReplacedExecutable
        }
        _ => return Err(WorkerError::Protocol("invalid native debug outcome")),
    };
    expect_event(&mut session, "terminated", &mut output).await?;
    let worker = DapSession(session).disconnect().await?;
    Ok(NativeDebugResult {
        entry,
        stepped,
        source_step,
        breakpoint: breakpoint_outcome,
        outcome,
        output,
        worker,
    })
}

async fn resume(
    session: &mut Session,
    entry: &DebugStop,
    stepped: &DebugStop,
    output: &mut String,
) -> Result<Value, WorkerError> {
    if stepped.thread_id != entry.thread_id {
        return Err(WorkerError::Protocol("native debug changed threads"));
    }
    request(
        session,
        "continue",
        json!({ "threadId": stepped.thread_id }),
    )
    .await?;
    expect_event(session, "exited", output).await
}

async fn request(session: &mut Session, command: &str, args: Value) -> Result<Value, WorkerError> {
    let response = session.request(command, args).await?;
    if response["success"] != true {
        return Err(WorkerError::Protocol("native debug operation was refused"));
    }
    Ok(response["body"].clone())
}

async fn expect_event(
    session: &mut Session,
    event: &str,
    output: &mut String,
) -> Result<Value, WorkerError> {
    let received = next_event(session, output).await?;
    if received["event"] != event {
        return Err(WorkerError::Protocol("unexpected native debug event"));
    }
    Ok(received["body"].clone())
}

async fn next_event(session: &mut Session, output: &mut String) -> Result<Value, WorkerError> {
    loop {
        let received = session.next_event().await?;
        if received["event"] != "output" {
            return Ok(received);
        }
        if received["body"]["category"] != "console" {
            return Err(WorkerError::Protocol("unexpected native debug event"));
        }
        output.push_str(
            received["body"]["output"]
                .as_str()
                .ok_or(WorkerError::Protocol("invalid native debug output"))?,
        );
    }
}

async fn stopped(
    session: &mut Session,
    reason: &str,
    output: &mut String,
    register_scope: bool,
    source_locations: bool,
) -> Result<DebugStop, WorkerError> {
    let body = expect_event(session, "stopped", output).await?;
    if body["reason"] != reason {
        return Err(WorkerError::Protocol("unexpected native debug stop reason"));
    }
    inspect_stop(session, &body, register_scope, source_locations).await
}

async fn inspect_stop(
    session: &mut Session,
    body: &Value,
    register_scope: bool,
    source_locations: bool,
) -> Result<DebugStop, WorkerError> {
    let thread_id = serde_json::from_value::<u32>(body["threadId"].clone())
        .ok()
        .filter(|id| *id > 0)
        .ok_or(WorkerError::Protocol("invalid native debug thread"))?;
    let response = request(session, "threads", json!({})).await?;
    response["threads"]
        .as_array()
        .filter(|threads| threads.len() == 1 && threads[0]["id"] == thread_id)
        .ok_or(WorkerError::Protocol(
            "native debug thread did not match stop",
        ))?;
    let frames = request(
        session,
        "stackTrace",
        json!({ "threadId": thread_id, "levels": 1 }),
    )
    .await?;
    let frame = frames["stackFrames"]
        .as_array()
        .filter(|frames| frames.len() == 1 && frames[0]["id"] == FRAME)
        .map(|frames| &frames[0])
        .ok_or(WorkerError::Protocol("invalid native debug stack frame"))?;
    let instruction_pointer = frame["instructionPointerReference"]
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .filter(|pc| *pc > 0)
        .ok_or(WorkerError::Protocol(
            "invalid native debug instruction pointer",
        ))?;
    let registers = if register_scope {
        let scopes = request(session, "scopes", json!({"frameId": FRAME})).await?;
        let scope = scopes["scopes"]
            .as_array()
            .filter(|scopes| {
                scopes.len() == 1
                    && scopes[0]["variablesReference"] == REGISTER_SCOPE
                    && scopes[0]["presentationHint"] == "registers"
            })
            .ok_or(WorkerError::Protocol("invalid native debug register scope"))?;
        let vars = request(
            session,
            "variables",
            json!({"variablesReference":scope[0]["variablesReference"]}),
        )
        .await?;
        Some(read_registers(&vars, instruction_pointer)?)
    } else {
        None
    };
    Ok(DebugStop {
        thread_id,
        instruction_pointer,
        registers,
        source: source_locations.then(|| read_source(frame)).flatten(),
    })
}

fn read_source(frame: &Value) -> Option<DebugSource> {
    DebugSource::from_parts(
        frame["source"]["path"].as_str()?,
        frame["line"].as_u64()?.try_into().ok()?,
    )
}

fn read_registers(body: &Value, pc: u64) -> Result<DebugRegisters, WorkerError> {
    let error = || WorkerError::Protocol("invalid native debug register values");
    let variables = body["variables"]
        .as_array()
        .filter(|values| values.len() == REGISTER_NAMES.len())
        .ok_or_else(error)?;
    let mut values = [0; REGISTER_NAMES.len()];
    for ((value, name), register) in values.iter_mut().zip(REGISTER_NAMES).zip(variables) {
        if register["name"] != name || register["variablesReference"] != 0 {
            return Err(error());
        }
        let hex = register["value"]
            .as_str()
            .and_then(|v| v.strip_prefix("0x"))
            .filter(|v| v.len() == 16 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .ok_or_else(error)?;
        *value = u64::from_str_radix(hex, 16).map_err(|_| error())?;
    }
    if values.last() != Some(&pc) {
        return Err(error());
    }
    Ok(DebugRegisters(values))
}

/// Executable entry point; an ordinary install should invoke it via the sandbox only.
#[doc(hidden)]
pub fn native_debug_worker_main() -> std::process::ExitCode {
    match adapter::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("native debug worker: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_snapshot_checks_names_values_and_stop_address() {
        let variables: Vec<_> = REGISTER_NAMES
            .into_iter()
            .map(|name| json!({"name":name,"value":"0x0000000000400000","variablesReference":0}))
            .collect();
        let snapshot = json!({"variables":variables});
        assert_eq!(
            read_registers(&snapshot, 0x400000).unwrap().iter().count(),
            17
        );
        assert!(read_registers(&snapshot, 0x400001).is_err());
        for (field, invalid) in [
            ("name", json!("environ")),
            ("value", json!("0x40")),
            ("variablesReference", json!(3)),
        ] {
            let mut malformed = snapshot.clone();
            malformed["variables"][0][field] = invalid;
            assert!(read_registers(&malformed, 0x400000).is_err());
        }
    }

    #[test]
    fn source_is_optional_and_requires_a_bounded_path_and_one_based_line() {
        let frame = |path: &str, line| json!({"source": {"path": path}, "line": line});
        assert_eq!(
            read_source(&frame("src/main.rs", 25)),
            DebugSource::from_parts("src/main.rs", 25)
        );
        assert!(read_source(&json!({"line": 6})).is_none());
        for bad in [
            frame("", 1),
            frame("src/main.rs\n", 1),
            frame(&"a".repeat(MAX_SOURCE_PATH + 1), 1),
            frame("src/main.rs", 0),
        ] {
            assert!(read_source(&bad).is_none());
        }
        assert!(
            read_source(&json!({"source": {"path": "src/main.rs"}, "line": u64::MAX})).is_none()
        );
    }

    #[test]
    fn breakpoint_matches_only_the_authorized_workspace_path_and_line() {
        let root = Path::new("/workspace");
        let target = DebugBreakpoint::new(root, "src/main.rs", 15).unwrap();
        for path in ["./src/main.rs", "src/main.rs", "/workspace/src/main.rs"] {
            assert!(target.matches(&DebugSource::from_parts(path, 15).unwrap()));
        }
        for path in [
            "other/main.rs",
            "../src/main.rs",
            "/elsewhere/src/main.rs",
            "/workspace-other/src/main.rs",
        ] {
            assert!(!target.matches(&DebugSource::from_parts(path, 15).unwrap()));
        }
        assert!(!target.matches(&DebugSource::from_parts("src/main.rs", 16).unwrap()));
        for path in [
            "./src/main.rs",
            "src//main.rs",
            "src/../main.rs",
            "/workspace/src/main.rs",
            "main.c",
        ] {
            assert!(DebugBreakpoint::new(root, path, 15).is_err(), "{path}");
        }
    }
}
