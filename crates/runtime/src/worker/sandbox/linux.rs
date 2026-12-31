use super::{Sandbox, WorkerError, WorkerProgram};
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Path,
};
use tokio::process::Command;

const BWRAP: &str = "/usr/bin/bwrap";
const TMP_BYTES: &str = "67108864";
const WORKER: &str = "/runtime/worker";
const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
const ERRNO_NO: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
const ERRNO_UNIMPLEMENTED: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;

#[cfg(target_arch = "x86_64")]
const LIB_DIR: &str = "/usr/lib/x86_64-linux-gnu";
#[cfg(target_arch = "aarch64")]
const LIB_DIR: &str = "/usr/lib/aarch64-linux-gnu";

#[cfg(target_arch = "x86_64")]
const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";
#[cfg(target_arch = "aarch64")]
const LOADER: &str = "/lib/ld-linux-aarch64.so.1";

pub(super) fn build(
    program: &WorkerProgram,
    cwd: &Path,
    native_debug: bool,
) -> Result<Sandbox, WorkerError> {
    let metadata = fs::symlink_metadata(BWRAP)
        .map_err(|_| WorkerError::Sandbox("install the system /usr/bin/bwrap".into()))?;
    if !metadata.is_file() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(WorkerError::Sandbox(
            "/usr/bin/bwrap must be a root-owned regular file without group/world write access"
                .into(),
        ));
    }
    let profile = match native_debug {
        #[cfg(target_arch = "x86_64")]
        true => Filter::DebugBootstrap,
        #[cfg(not(target_arch = "x86_64"))]
        true => {
            return Err(WorkerError::Sandbox(
                "native debug requires Linux x86-64".into(),
            ));
        }
        false => Filter::Worker,
    };
    let filter = write_filter(profile)
        .map_err(|e| WorkerError::Sandbox(format!("could not prepare seccomp: {e}")))?;
    let filter_fd = filter.as_raw_fd();
    let info = memfd(c"pilsner-worker-info").map_err(WorkerError::Io)?;
    let mut mounts = Vec::new();
    reject_nested_mounts(cwd)?;
    reject_nested_mounts(Path::new(LIB_DIR))?;
    let mut cmd = Command::new(BWRAP);
    cmd.env_clear().kill_on_drop(true).args([
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--disable-userns",
        "--assert-userns-disabled",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--setenv",
        "PATH",
        "/runtime",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "XDG_CACHE_HOME",
        "/tmp",
        "--setenv",
        "XDG_CONFIG_HOME",
        "/tmp",
        "--setenv",
        "XDG_DATA_HOME",
        "/tmp",
        "--setenv",
        "LC_ALL",
        "C.UTF-8",
        "--setenv",
        "PYTHONDONTWRITEBYTECODE",
        "1",
        "--setenv",
        "PYTHONNOUSERSITE",
        "1",
        "--proc",
        "/proc",
        "--remount-ro",
        "/proc",
        "--size",
        TMP_BYTES,
        "--tmpfs",
        "/tmp",
        "--symlink",
        "/tmp",
        "/var/tmp",
        "--symlink",
        "/usr/lib",
        "/lib",
        "--ro-bind",
        LIB_DIR,
        LIB_DIR,
    ]);
    // Only these inert character devices are available. No writable devpts or
    // shared-memory filesystem is introduced outside the scratch budget.
    for device in ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"] {
        cmd.args(["--dev-bind", device, device]);
    }
    let loader = Path::new(LOADER);
    // On aarch64 /lib is a symlink to /usr/lib in the sandbox.
    let loader_target = if cfg!(target_arch = "aarch64") {
        Path::new("/usr/lib/ld-linux-aarch64.so.1")
    } else {
        loader
    };
    cmd.arg("--ro-bind").arg(loader).arg(loader_target);
    for mount in &program.runtime_mounts {
        reject_nested_mounts(&mount.source)?;
        if native_debug && mount.destination == Path::new("/runtime/debuggee") {
            copy_debuggee(&mut cmd, &mut mounts, &mount.source, &mount.destination)?;
        } else {
            bind_fd(&mut cmd, &mut mounts, &mount.source, &mount.destination)?;
        }
    }
    bind_fd(&mut cmd, &mut mounts, cwd, Path::new("/workspace"))?;
    bind_fd(
        &mut cmd,
        &mut mounts,
        &program.executable,
        Path::new(WORKER),
    )?;
    cmd.args(["--chdir", "/workspace", "--remount-ro", "/", "--info-fd"]);
    cmd.arg(info.as_raw_fd().to_string());
    cmd.arg("--seccomp")
        .arg(filter_fd.to_string())
        .args(["--", WORKER]);
    mounts.push(filter);
    let inherited: Vec<_> = mounts
        .iter()
        .chain([&info])
        .map(AsRawFd::as_raw_fd)
        .collect();
    // Only stdio and bubblewrap's explicit configuration descriptors cross exec.
    // Sources are pinned so renames cannot redirect an approved bind mount.
    unsafe {
        cmd.pre_exec(move || {
            if libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, CLOSE_RANGE_CLOEXEC) != 0
                || inherited
                    .iter()
                    .any(|fd| libc::fcntl(*fd, libc::F_SETFD, 0) != 0)
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            for (resource, value) in [
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_DATA, 512 * 1024 * 1024),
                (libc::RLIMIT_NOFILE, 128),
            ] {
                let limits = libc::rlimit {
                    rlim_cur: value,
                    rlim_max: value,
                };
                if libc::setrlimit(resource, &limits) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(Sandbox {
        command: cmd,
        _inherited_fds: mounts,
        info,
    })
}

fn bind_fd(
    command: &mut Command,
    keep: &mut Vec<File>,
    source: &Path,
    destination: &Path,
) -> Result<(), WorkerError> {
    let file = open_source(source, libc::O_PATH)?;
    command
        .arg("--ro-bind-fd")
        .arg(file.as_raw_fd().to_string())
        .arg(destination);
    keep.push(file);
    Ok(())
}

fn copy_debuggee(
    command: &mut Command,
    keep: &mut Vec<File>,
    source: &Path,
    destination: &Path,
) -> Result<(), WorkerError> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let source = open_source(source, libc::O_RDONLY | libc::O_NONBLOCK)?;
    let metadata = source.metadata().map_err(WorkerError::Io)?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(WorkerError::Invalid(
            "native debuggee must be a regular file no larger than 32 MiB".into(),
        ));
    }
    let mut image = memfd(c"pilsner-debuggee-input").map_err(WorkerError::Io)?;
    if io::copy(&mut source.take(LIMIT + 1), &mut image).map_err(WorkerError::Io)? > LIMIT {
        return Err(WorkerError::Invalid(
            "native debuggee exceeds 32 MiB".into(),
        ));
    }
    image.rewind().map_err(WorkerError::Io)?;
    // Bubblewrap copies from this descriptor into its private root. The
    // adapter validates the same immutable file its child will execute.
    command
        .args(["--perms", "0555", "--file"])
        .arg(image.as_raw_fd().to_string())
        .arg(destination);
    keep.push(image);
    Ok(())
}

fn open_source(source: &Path, flags: libc::c_int) -> Result<File, WorkerError> {
    let source = CString::new(source.as_os_str().as_bytes())
        .map_err(|_| WorkerError::Invalid("worker mount has an invalid host path".into()))?;
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let how = OpenHow {
        flags: (flags | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: 0x04 | 0x02, // RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS
    };
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            source.as_ptr(),
            &how,
            size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(WorkerError::Io(io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(fd as libc::c_int) })
}

fn reject_nested_mounts(source: &Path) -> Result<(), WorkerError> {
    use std::ffi::OsStr;
    let mounts = fs::read("/proc/self/mountinfo").map_err(WorkerError::Io)?;
    for line in mounts
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let path = line
            .split(|b| *b == b' ')
            .nth(4)
            .ok_or_else(|| WorkerError::Sandbox("malformed mount table".into()))?;
        let mut decoded = Vec::with_capacity(path.len());
        let mut index = 0;
        while index < path.len() {
            if path[index] == b'\\' {
                let octal = path
                    .get(index + 1..index + 4)
                    .filter(|bytes| {
                        bytes[0] <= b'3' && bytes.iter().all(|b| (b'0'..=b'7').contains(b))
                    })
                    .ok_or_else(|| WorkerError::Sandbox("malformed mount path".into()))?;
                decoded.push((octal[0] - b'0') * 64 + (octal[1] - b'0') * 8 + octal[2] - b'0');
                index += 4;
            } else {
                decoded.push(path[index]);
                index += 1;
            }
        }
        let mount = Path::new(OsStr::from_bytes(&decoded));
        if mount != source && mount.starts_with(source) {
            return Err(WorkerError::Invalid(
                "worker directory contains a nested host mount".into(),
            ));
        }
    }
    Ok(())
}

fn stmt(code: u32, k: u32) -> libc::sock_filter {
    jump(code, k, 0, 0)
}

fn jump(code: u32, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter {
        code: code as u16,
        k,
        jt,
        jf,
    }
}

#[derive(Clone, Copy)]
pub(in crate::worker) enum Filter {
    Worker,
    #[cfg(target_arch = "x86_64")]
    DebugBootstrap,
    #[cfg(target_arch = "x86_64")]
    DebugAdapter(u32),
    #[cfg(target_arch = "x86_64")]
    DebugTarget,
}

fn filter(profile: Filter) -> Vec<libc::sock_filter> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W};
    const LOAD: u32 = BPF_LD | BPF_W | BPF_ABS;
    const EQ: u32 = BPF_JMP | BPF_JEQ | BPF_K;
    const SET: u32 = BPF_JMP | BPF_JSET | BPF_K;
    const RETURN: u32 = BPF_RET | BPF_K;
    const ALLOW: u32 = libc::SECCOMP_RET_ALLOW;
    const KILL: u32 = libc::SECCOMP_RET_KILL_PROCESS;

    let mut code = vec![
        stmt(LOAD, 4), // seccomp_data.arch
        jump(EQ, AUDIT_ARCH, 1, 0),
        stmt(RETURN, KILL),
        stmt(LOAD, 0),                // seccomp_data.nr
        jump(SET, 0x4000_0000, 0, 1), // x86 x32 ABI
        stmt(RETURN, KILL),
    ];
    let blocked = [
        libc::SYS_socket,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_accept,
        libc::SYS_accept4,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_getfd,
        libc::SYS_open_by_handle_at,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_bpf,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_perf_event_open,
    ];
    for syscall in blocked {
        code.extend([jump(EQ, syscall as u32, 0, 1), stmt(RETURN, ERRNO_NO)]);
    }
    match profile {
        Filter::Worker => code.extend([
            jump(EQ, libc::SYS_ptrace as u32, 0, 1),
            stmt(RETURN, ERRNO_NO),
        ]),
        #[cfg(target_arch = "x86_64")]
        Filter::DebugBootstrap => {
            // These are the only trace operations used by the trusted
            // bootstrap and the adapter. No attach operation is permitted.
            let allowed = [
                libc::PTRACE_TRACEME,
                libc::PTRACE_GETREGS,
                libc::PTRACE_GETSIGINFO,
                libc::PTRACE_SETOPTIONS,
                libc::PTRACE_SINGLESTEP,
                libc::PTRACE_CONT,
            ];
            code.push(jump(
                EQ,
                libc::SYS_ptrace as u32,
                0,
                1 + allowed.len() as u8 * 2 + 1,
            ));
            code.push(stmt(LOAD, 16)); // seccomp_data.args[0], trace operation
            for operation in allowed {
                code.extend([jump(EQ, operation, 0, 1), stmt(RETURN, ALLOW)]);
            }
            code.push(stmt(RETURN, ERRNO_NO));
        }
        #[cfg(target_arch = "x86_64")]
        Filter::DebugTarget => code.extend([
            jump(EQ, libc::SYS_ptrace as u32, 0, 1),
            stmt(RETURN, ERRNO_NO),
        ]),
        #[cfg(target_arch = "x86_64")]
        Filter::DebugAdapter(pid) => code.extend([
            jump(EQ, libc::SYS_ptrace as u32, 0, 4),
            stmt(LOAD, 24), // seccomp_data.args[1], tracee PID
            jump(EQ, pid, 0, 1),
            stmt(RETURN, ALLOW),
            stmt(RETURN, ERRNO_NO),
        ]),
    }
    #[cfg(target_arch = "x86_64")]
    {
        code.extend([
            jump(EQ, libc::SYS_vfork as u32, 0, 1),
            stmt(RETURN, ERRNO_NO),
        ]);
        if !matches!(profile, Filter::DebugBootstrap) {
            code.extend([
                jump(EQ, libc::SYS_fork as u32, 0, 1),
                stmt(RETURN, ERRNO_NO),
            ]);
        }
        if matches!(profile, Filter::DebugAdapter(_)) {
            for syscall in [libc::SYS_execve, libc::SYS_execveat] {
                code.extend([jump(EQ, syscall as u32, 0, 1), stmt(RETURN, ERRNO_NO)]);
            }
        }
    }
    code.extend([
        // libc falls back to clone for threads when the kernel reports ENOSYS.
        jump(EQ, libc::SYS_clone3 as u32, 0, 1),
        stmt(RETURN, ERRNO_UNIMPLEMENTED),
    ]);
    match profile {
        Filter::Worker => code.extend([
            jump(EQ, libc::SYS_clone as u32, 0, 3),
            stmt(LOAD, 16), // seccomp_data.args[0] low word
            jump(SET, libc::CLONE_THREAD as u32, 1, 0),
            stmt(RETURN, ERRNO_NO),
        ]),
        #[cfg(target_arch = "x86_64")]
        _ => code.extend([
            jump(EQ, libc::SYS_clone as u32, 0, 1),
            stmt(RETURN, ERRNO_NO),
        ]),
    }
    code.push(stmt(RETURN, ALLOW));
    code
}

#[cfg(target_arch = "x86_64")]
pub(in crate::worker) fn install_filter(profile: Filter) -> io::Result<()> {
    set_filter(&filter(profile))
}

#[cfg(any(target_arch = "x86_64", test))]
fn set_filter(code: &[libc::sock_filter]) -> io::Result<()> {
    let filter = libc::sock_fprog {
        len: code.len() as u16,
        filter: code.as_ptr().cast_mut(),
    };
    if unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &filter) != 0
    } {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn memfd(name: &std::ffi::CStr) -> io::Result<File> {
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn write_filter(profile: Filter) -> io::Result<File> {
    let mut file = memfd(c"pilsner-worker-seccomp")?;
    for instruction in filter(profile) {
        file.write_all(&instruction.code.to_ne_bytes())?;
        file.write_all(&[instruction.jt, instruction.jf])?;
        file.write_all(&instruction.k.to_ne_bytes())?;
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn kernel_applies_network_and_process_filter_to_synthetic_worker() {
        let mut program = std::process::Command::new("/usr/bin/python3");
        // Only fixture code is run here. This checks the exact kernel filter
        // even when a development container cannot nest user namespaces.
        let probe = concat!(
            "import errno,os,socket,threading\n",
            "for family in (socket.AF_INET,socket.AF_UNIX):\n",
            " try: socket.socket(family)\n",
            " except OSError as e: assert e.errno==errno.EPERM\n",
            " else: raise AssertionError('socket creation permitted')\n",
            "try: os.posix_spawn('/usr/bin/true', ['/usr/bin/true'], {})\n",
            "except OSError as e: assert e.errno in (errno.EPERM,errno.ENOSYS)\n",
            "else: raise AssertionError('spawn permitted')\n",
            "try: os.fork()\n",
            "except OSError as e: assert e.errno==errno.EPERM\n",
            "else: os._exit(91)\n",
            "work=[]\n",
            "thread=threading.Thread(target=lambda: work.append(1))\n",
            "thread.start();thread.join();assert work==[1]\n",
            "print('filtered')\n",
        );
        program.env_clear().args(["-I", "-c", probe]);
        let code = filter(Filter::Worker);
        unsafe {
            program.pre_exec(move || set_filter(&code));
        }
        let output = program.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"filtered\n");
    }
}
