use super::super::super::sandbox::{Filter, install_filter};
use super::{
    ADAPTER_ID, DebugBreakpoint, DebugBreakpointOutcome, DebugRegisters, FRAME, REGISTER_SCOPE,
    TARGET, source::SourceMap,
};
use crate::worker::{MAX_HEADER_BYTES, frame_length};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const INPUT_LIMIT: usize = 8 * 1024;
const IMAGE_LIMIT: u64 = 32 * 1024 * 1024;
const SOURCE_STEP_LIMIT: usize = 128;

pub(super) fn run() -> io::Result<()> {
    // Avoid using the bootstrap outside the sandbox, and prevent a same-UID
    // tracee from inspecting the adapter's /proc entries even with Yama off.
    if unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) != 1 } {
        return Err(invalid("sandbox required"));
    }
    sys(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) })?;
    let mut client = Client {
        input: io::stdin().lock(),
        output: io::stdout().lock(),
        seq: 0,
    };
    let init = client.read_expected("initialize", |args| args["adapterID"] == ADAPTER_ID)?;
    let register_scope = init["arguments"]["pilsnerRegisterScope"] == true;
    let source_locations = init["arguments"]["pilsnerSourceLocations"] == true;
    client.reply(
        &init,
        json!({ "supportsConfigurationDoneRequest": true, "supportsSteppingGranularity": true,
            "supportsTerminateDebuggee": true, "pilsnerRegisterScope": register_scope,
            "pilsnerSourceLocations": source_locations, "pilsnerSourceStep": source_locations,
            "pilsnerSourceBreakpoint": source_locations }),
    )?;
    client.event("initialized", json!({}))?;
    let launch = client.read_expected("launch", |args| args == &json!({"program": TARGET}))?;
    let mut child =
        Tracee::launch().map_err(|error| io::Error::other(format!("launch: {error}")))?;
    client.reply(&launch, json!({}))?;
    client.expect("configurationDone", empty, json!({}))?;
    let entry_registers = child.registers()?;
    let image = source_locations.then(debug_image).flatten();
    let source_map = image
        .as_deref()
        .and_then(|image| SourceMap::new(image, entry_registers.rip));
    child.stop(&mut client, "entry")?;
    client.inspect(
        &child,
        register_scope,
        &entry_registers,
        source_map.as_ref(),
    )?;
    let entry_source = source_map
        .as_ref()
        .and_then(|map| map.location(entry_registers.rip));
    let mut breakpoint = None;
    let step = client.read_expected("stepIn", |args| {
        if source_locations && args["granularity"] == "pilsnerBreakpoint" {
            breakpoint = serde_json::from_value::<DebugBreakpoint>(args["target"].clone())
                .ok()
                .filter(DebugBreakpoint::valid);
        }
        args["threadId"] == child.pid
            && (args["granularity"] == "instruction"
                || (args["granularity"] == "line" && entry_source.is_some())
                || breakpoint.is_some())
    })?;
    client.reply(&step, json!({}))?;
    let mut registers = entry_registers;
    let pending = if let Some(target) = breakpoint {
        let (outcome, pending) = search_breakpoint(
            &mut child,
            &mut client,
            &mut registers,
            source_map.as_ref(),
            &target,
        )?;
        if outcome == DebugBreakpointOutcome::Exited {
            return complete(&mut child, &mut client, pending);
        }
        client.event(
            "stopped",
            json!({
                "reason": "breakpoint", "threadId": child.pid, "allThreadsStopped": true,
                "pilsnerBreakpoint": outcome,
            }),
        )?;
        pending
    } else {
        step_source_or_instruction(
            &mut child,
            &mut client,
            &mut registers,
            source_map.as_ref(),
            entry_source.as_ref(),
            step["arguments"]["granularity"] == "line",
        )?;
        child.stop(&mut client, "step")?;
        None
    };
    client.inspect(&child, register_scope, &registers, source_map.as_ref())?;
    client.expect(
        "continue",
        |args| args["threadId"] == child.pid,
        json!({"allThreadsContinued": true}),
    )?;
    complete(&mut child, &mut client, pending)
}

fn step_source_or_instruction(
    child: &mut Tracee,
    client: &mut Client<impl BufRead, impl Write>,
    registers: &mut libc::user_regs_struct,
    source_map: Option<&SourceMap<'_>>,
    entry_source: Option<&super::DebugSource>,
    source_step: bool,
) -> io::Result<()> {
    let limit = if source_step { SOURCE_STEP_LIMIT } else { 1 };
    for _ in 0..limit {
        child.trace(libc::PTRACE_SINGLESTEP, 0)?;
        let status = child.wait(client)?;
        if !trap_stop(status) || (source_step && !child.instruction_trap()?) {
            return Err(invalid("debuggee did not stop after one instruction"));
        }
        *registers = child.registers()?;
        // Never search beyond a mapping gap or a different file. Only the
        // host can decide if the boundary is another authorized source line.
        if !source_step
            || source_map
                .and_then(|map| map.location(registers.rip))
                .as_ref()
                != entry_source
        {
            break;
        }
    }
    Ok(())
}

fn trap_stop(status: i32) -> bool {
    libc::WIFSTOPPED(status) && libc::WSTOPSIG(status) == libc::SIGTRAP && status >> 16 == 0
}

fn search_breakpoint(
    child: &mut Tracee,
    client: &mut Client<impl BufRead, impl Write>,
    registers: &mut libc::user_regs_struct,
    map: Option<&SourceMap<'_>>,
    target: &DebugBreakpoint,
) -> io::Result<(DebugBreakpointOutcome, Option<i32>)> {
    use DebugBreakpointOutcome::{Exited, Hit, Interrupted, Limit, Unmapped};
    let Some(map) = map else {
        return Ok((Unmapped, None));
    };
    for step in 0..=SOURCE_STEP_LIMIT {
        if map
            .location(registers.rip)
            .is_some_and(|source| target.matches(&source))
        {
            return Ok((Hit, None));
        }
        if step == SOURCE_STEP_LIMIT {
            break;
        }
        child.trace(libc::PTRACE_SINGLESTEP, 0)?;
        let status = child.wait(client)?;
        if libc::WIFEXITED(status)
            || libc::WIFSIGNALED(status)
            || status >> 16 == libc::PTRACE_EVENT_EXEC
        {
            return Ok((Exited, Some(status)));
        }
        if !libc::WIFSTOPPED(status) || status >> 16 != 0 {
            return Err(invalid("unexpected tracee breakpoint status"));
        }
        *registers = child.registers()?;
        if !trap_stop(status) || !child.instruction_trap()? {
            return Ok((Interrupted, Some(status)));
        }
    }
    Ok((Limit, None))
}

fn complete(
    child: &mut Tracee,
    client: &mut Client<impl BufRead, impl Write>,
    mut pending: Option<i32>,
) -> io::Result<()> {
    if pending.is_none() {
        child.trace(libc::PTRACE_CONT, 0)?;
    }
    let (code, outcome) = loop {
        let status = match pending.take() {
            Some(status) => status,
            None => child.wait(client)?,
        };
        if libc::WIFEXITED(status) {
            break (libc::WEXITSTATUS(status), "exited");
        }
        if libc::WIFSIGNALED(status) {
            break (128 + libc::WTERMSIG(status), "signaled");
        }
        if status >> 16 == libc::PTRACE_EVENT_EXEC {
            child.kill()?;
            break (128 + libc::SIGKILL, "replacedExecutable");
        }
        if !libc::WIFSTOPPED(status) {
            return Err(invalid("unexpected tracee wait status"));
        }
        child.trace(libc::PTRACE_CONT, libc::WSTOPSIG(status) as usize)?;
    };
    child.drain(client)?;
    client.event(
        "exited",
        json!({"exitCode": code, "pilsnerOutcome": outcome}),
    )?;
    client.event("terminated", json!({}))?;
    client.expect("disconnect", empty, json!({}))
}

fn empty(value: &Value) -> bool {
    value.as_object().is_some_and(serde_json::Map::is_empty)
}

fn debug_image() -> Option<Vec<u8>> {
    let image = File::open(TARGET).ok()?;
    let len = image.metadata().ok()?.len();
    if len > IMAGE_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len as usize).ok()?;
    image.take(IMAGE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == len).then_some(bytes)
}

struct Client<I, O> {
    input: I,
    output: O,
    seq: u32,
}

impl<I: BufRead, O: Write> Client<I, O> {
    fn read_expected(
        &mut self,
        command: &str,
        valid: impl FnOnce(&Value) -> bool,
    ) -> io::Result<Value> {
        let mut header = Vec::with_capacity(MAX_HEADER_BYTES);
        while !header.ends_with(b"\r\n\r\n") {
            if header.len() == MAX_HEADER_BYTES {
                return Err(invalid("oversized input header"));
            }
            let mut byte = [0];
            self.input.read_exact(&mut byte)?;
            header.push(byte[0]);
        }
        let length = frame_length(&header[..header.len() - 4]).map_err(io::Error::other)?;
        if length > INPUT_LIMIT {
            return Err(invalid("oversized input frame"));
        }
        let mut buffer = vec![0; length];
        self.input.read_exact(&mut buffer)?;
        let frame: Value = serde_json::from_slice(&buffer)?;
        if frame["type"] != "request"
            || frame["command"] != command
            || !frame["seq"].as_u64().is_some_and(|seq| seq > 0)
            || !valid(&frame["arguments"])
        {
            return Err(invalid("unexpected debug request"));
        }
        Ok(frame)
    }

    fn expect(
        &mut self,
        command: &str,
        valid: impl FnOnce(&Value) -> bool,
        body: Value,
    ) -> io::Result<()> {
        let request = self.read_expected(command, valid)?;
        self.reply(&request, body)
    }

    fn send(&mut self, mut frame: Value) -> io::Result<()> {
        self.seq += 1;
        frame["seq"] = json!(self.seq);
        let body = serde_json::to_vec(&frame)?;
        write!(self.output, "Content-Length: {}\r\n\r\n", body.len())?;
        self.output.write_all(&body)?;
        self.output.flush()
    }

    fn reply(&mut self, request: &Value, body: Value) -> io::Result<()> {
        self.send(json!({
            "type": "response", "request_seq": request["seq"], "command": request["command"],
            "success": true, "body": body
        }))
    }

    fn event(&mut self, event: &str, body: Value) -> io::Result<()> {
        self.send(json!({"type": "event", "event": event, "body": body}))
    }

    fn inspect(
        &mut self,
        child: &Tracee,
        register_scope: bool,
        registers: &libc::user_regs_struct,
        source_map: Option<&SourceMap<'_>>,
    ) -> io::Result<()> {
        self.expect(
            "threads",
            empty,
            json!({"threads": [{"id": child.pid, "name": "debuggee"}]}),
        )?;
        let ip = registers.rip;
        let mut frame = json!({"id": FRAME, "name": format!("{ip:#x}"),
            "line": 0, "column": 0, "instructionPointerReference": format!("{ip:#x}")});
        if let Some(source) = source_map.and_then(|map| map.location(ip)) {
            frame["source"] = json!({ "path": source.path });
            frame["line"] = json!(source.line);
        }
        self.expect(
            "stackTrace",
            |args| args["threadId"] == child.pid && args["levels"] == 1,
            json!({"stackFrames": [frame], "totalFrames": 1 }),
        )?;
        if register_scope {
            self.expect(
                "scopes",
                |args| *args == json!({"frameId":FRAME}),
                json!({"scopes":[{"name":"Registers","presentationHint":"registers",
                    "variablesReference":REGISTER_SCOPE,"expensive":false}]}),
            )?;
            let values = DebugRegisters([
                registers.rax,
                registers.rbx,
                registers.rcx,
                registers.rdx,
                registers.rsi,
                registers.rdi,
                registers.rbp,
                registers.rsp,
                registers.r8,
                registers.r9,
                registers.r10,
                registers.r11,
                registers.r12,
                registers.r13,
                registers.r14,
                registers.r15,
                registers.rip,
            ]);
            let variables: Vec<_> = values.iter().map(|(name,value)| {
                json!({"name":name,"value":format!("{value:#018x}"),"variablesReference":0})
            }).collect();
            self.expect(
                "variables",
                |args| *args == json!({"variablesReference":REGISTER_SCOPE}),
                json!({"variables":variables}),
            )?;
        }
        Ok(())
    }
}

struct Tracee {
    pid: libc::pid_t,
    log: File,
    exited: bool,
}

impl Tracee {
    fn launch() -> io::Result<Self> {
        check_target().map_err(|error| io::Error::other(format!("prepare executable: {error}")))?;
        let argv = [c"/runtime/debuggee".as_ptr(), std::ptr::null()];
        let mut fds = [-1; 2];
        sys(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) })?;
        let log = unsafe { File::from_raw_fd(fds[0]) };
        let writer = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        sys(unsafe { libc::fcntl(log.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
        // Only the trusted bootstrap forks. Before user instructions can
        // execute, both sides seal themselves with additive seccomp filters.
        // The helper is single-threaded; no libc fork hooks or thread
        // creation are needed for this one child.
        let pid = sys(unsafe { libc::syscall(libc::SYS_fork) } as libc::c_int)?;
        if pid == 0 {
            let started = (|| -> io::Result<()> {
                let null = sys(unsafe {
                    libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC)
                })
                .map_err(|error| io::Error::other(format!("open /dev/null: {error}")))?;
                sys(unsafe { libc::dup2(null, 0) })?;
                sys(unsafe { libc::dup2(writer.as_raw_fd(), 1) })?;
                sys(unsafe { libc::dup2(writer.as_raw_fd(), 2) })?;
                sys(unsafe { libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) } as libc::c_int)
                    .map_err(|error| io::Error::other(format!("trace child: {error}")))?;
                install_filter(Filter::DebugTarget)
                    .map_err(|error| io::Error::other(format!("seal child seccomp: {error}")))?;
                let env = [
                    c"HOME=/tmp".as_ptr(),
                    c"TMPDIR=/tmp".as_ptr(),
                    c"LC_ALL=C.UTF-8".as_ptr(),
                    std::ptr::null(),
                ];
                unsafe { libc::execve(c"/runtime/debuggee".as_ptr(), argv.as_ptr(), env.as_ptr()) };
                Err(io::Error::other(format!(
                    "exec sandbox image: {}",
                    io::Error::last_os_error()
                )))
            })();
            if let Err(error) = started {
                eprintln!("could not start debuggee: {error}");
            }
            unsafe { libc::_exit(126) };
        }
        drop(writer);
        let mut child = Self {
            pid,
            log,
            exited: false,
        };
        install_filter(Filter::DebugAdapter(pid as u32))?;
        let initial = child.wait_status(0)?.expect("blocking wait");
        if !libc::WIFSTOPPED(initial) || libc::WSTOPSIG(initial) != libc::SIGTRAP {
            let mut diagnostic = String::new();
            child.log.read_to_string(&mut diagnostic)?;
            return Err(io::Error::other(format!(
                "debuggee did not stop at exec ({initial}): {diagnostic}"
            )));
        }
        // The initial exec trap precedes target execution. Reject later
        // executable replacement and kill the target if the tracer dies.
        child.trace(
            libc::PTRACE_SETOPTIONS,
            (libc::PTRACE_O_EXITKILL | libc::PTRACE_O_TRACEEXEC) as usize,
        )?;
        Ok(child)
    }

    fn trace(&self, operation: libc::c_uint, data: usize) -> io::Result<()> {
        sys(unsafe { libc::ptrace(operation, self.pid, 0, data) } as libc::c_int)?;
        Ok(())
    }

    fn registers(&self) -> io::Result<libc::user_regs_struct> {
        let mut regs = std::mem::MaybeUninit::<libc::user_regs_struct>::uninit();
        self.trace(libc::PTRACE_GETREGS, regs.as_mut_ptr() as usize)?;
        Ok(unsafe { regs.assume_init() })
    }

    fn instruction_trap(&self) -> io::Result<bool> {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        self.trace(libc::PTRACE_GETSIGINFO, info.as_mut_ptr() as usize)?;
        Ok(unsafe { info.assume_init() }.si_code == libc::TRAP_TRACE)
    }

    fn stop(&self, client: &mut Client<impl BufRead, impl Write>, reason: &str) -> io::Result<()> {
        client.event(
            "stopped",
            json!({"reason": reason, "threadId": self.pid, "allThreadsStopped": true}),
        )
    }

    fn wait_status(&mut self, options: libc::c_int) -> io::Result<Option<i32>> {
        loop {
            let mut status = 0;
            match sys(unsafe { libc::waitpid(self.pid, &mut status, options) }) {
                Ok(0) => return Ok(None),
                Ok(_) => {
                    self.exited = libc::WIFEXITED(status) || libc::WIFSIGNALED(status);
                    return Ok(Some(status));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn wait(&mut self, client: &mut Client<impl BufRead, impl Write>) -> io::Result<i32> {
        loop {
            if let Some(status) = self.wait_status(libc::WNOHANG)? {
                return Ok(status);
            }
            if !self.pump_log(client)? {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    fn pump_log(&mut self, client: &mut Client<impl BufRead, impl Write>) -> io::Result<bool> {
        let mut data = [0; 4096];
        match self.log.read(&mut data) {
            Ok(0) => Ok(false),
            Ok(length) => {
                client.event("output", json!({"category": "console", "output": String::from_utf8_lossy(&data[..length])}))?;
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn drain(&mut self, client: &mut Client<impl BufRead, impl Write>) -> io::Result<()> {
        while self.pump_log(client)? {}
        Ok(())
    }

    fn kill(&mut self) -> io::Result<()> {
        if !self.exited {
            sys(unsafe { libc::kill(self.pid, libc::SIGKILL) })?;
            self.wait_status(0)?;
        }
        Ok(())
    }
}

fn check_target() -> io::Result<()> {
    let mut image = File::open(TARGET)?;
    let metadata = image.metadata()?;
    if !metadata.is_file() {
        return Err(invalid("debuggee must be a regular file"));
    }
    let mut header = [0; 64];
    image.read_exact(&mut header)?;
    let word = |offset| u16::from_le_bytes([header[offset], header[offset + 1]]);
    let table = u64::from_le_bytes(header[32..40].try_into().expect("header size"));
    let count = u64::from(word(56));
    if &header[..6] != b"\x7fELF\x02\x01"
        || !matches!(word(16), 2 | 3)
        || word(18) != 62
        || word(54) != 56
        || !(1..=128).contains(&count)
        || table < 64
        || table
            .checked_add(56 * count)
            .is_none_or(|end| end > metadata.len())
    {
        return Err(invalid("invalid x86-64 debuggee ELF headers"));
    }
    image.seek(SeekFrom::Start(table))?;
    let mut entry = [0; 56];
    for _ in 0..count {
        image.read_exact(&mut entry)?;
        if u32::from_le_bytes(entry[..4].try_into().expect("program header size")) == 3 {
            // PT_INTERP
            return Err(invalid("debuggee must be statically linked"));
        }
    }
    Ok(())
}

impl Drop for Tracee {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

fn sys(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
