//! Linux pidfd binding for explicit stop escalation.
use super::{Failure, Outcome};

pub(super) const UNSUPPORTED: Failure = Failure(
    "DAEMON_FORCE_UNSUPPORTED",
    "Forced stop requires Linux process handles. Use a graceful local stop.",
);
pub(super) const UNVERIFIED: Failure = Failure(
    "DAEMON_FORCE_UNVERIFIED",
    "Could not verify the acknowledged daemon process for a forced stop.",
);

#[cfg(target_os = "linux")]
pub(super) use linux::Target;

#[cfg(not(target_os = "linux"))]
pub(super) struct Target;

#[cfg(not(target_os = "linux"))]
impl Target {
    pub(super) fn capture(_: &std::path::Path, _: &pilsner_daemon::Endpoint) -> Outcome<Self> {
        Err(UNSUPPORTED)
    }

    pub(super) fn kill(&self, _: &std::path::Path, _: &pilsner_daemon::Endpoint) -> Outcome<()> {
        Err(UNSUPPORTED)
    }

    pub(super) fn exited(&self) -> Outcome<bool> {
        Err(UNSUPPORTED)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Outcome, UNVERIFIED};
    use pilsner_daemon::Endpoint;
    use std::{
        fs::{self, File},
        io::{BufRead, BufReader, Read},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::MetadataExt,
        },
        path::Path,
    };

    pub(in super::super) struct Target(OwnedFd);

    impl Target {
        pub(in super::super) fn capture(home: &Path, endpoint: &Endpoint) -> Outcome<Self> {
            let pid = i32::try_from(endpoint.pid)
                .ok()
                .filter(|pid| *pid > 1 && endpoint.pid != std::process::id())
                .ok_or(UNVERIFIED)?;
            // Hold a kernel reference across acknowledgement and the grace deadline.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
            if fd < 0 {
                return Err(UNVERIFIED);
            }
            let target = Self(unsafe { OwnedFd::from_raw_fd(fd as i32) });
            if !verified(home, endpoint.pid) {
                return Err(UNVERIFIED);
            }
            Ok(target)
        }

        pub(in super::super) fn kill(&self, home: &Path, endpoint: &Endpoint) -> Outcome<()> {
            if !verified(home, endpoint.pid) {
                return Err(UNVERIFIED);
            }
            let status = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.0.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0u32,
                )
            };
            if status < 0 { Err(UNVERIFIED) } else { Ok(()) }
        }

        pub(in super::super) fn exited(&self) -> Outcome<bool> {
            let mut fd = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
                return Err(UNVERIFIED);
            }
            Ok(fd.revents & libc::POLLIN != 0)
        }
    }

    fn verified(home: &Path, pid: u32) -> bool {
        let identity = |path: &Path| fs::metadata(path).map(|m| (m.dev(), m.ino()));
        let image = std::path::PathBuf::from(format!("/proc/{pid}/exe"));
        let Ok(expected) = identity(Path::new("/proc/self/exe")) else {
            return false;
        };
        if identity(&image).ok() != Some(expected) {
            return false;
        }
        let Ok(lock) = fs::symlink_metadata(home.join("runtime/host.lock")) else {
            return false;
        };
        if !lock.is_file() || lock.nlink() != 1 {
            return false;
        }
        let Ok(table) = File::open("/proc/locks") else {
            return false;
        };
        BufReader::new(table.take(2 * 1024 * 1024))
            .lines()
            .map_while(Result::ok)
            .any(|line| {
                let mut fields = line.split_ascii_whitespace();
                let _ = fields.next();
                if fields.next() != Some("FLOCK")
                    || fields.next() != Some("ADVISORY")
                    || fields.next() != Some("WRITE")
                    || fields.next().and_then(|s| s.parse::<u32>().ok()) != Some(pid)
                {
                    return false;
                }
                let Some(device) = fields.next() else {
                    return false;
                };
                let mut pieces = device.split(':');
                let major = pieces.next().and_then(|s| u32::from_str_radix(s, 16).ok());
                let minor = pieces.next().and_then(|s| u32::from_str_radix(s, 16).ok());
                let inode = pieces.next().and_then(|s| s.parse::<u64>().ok());
                major == Some(libc::major(lock.dev()))
                    && minor == Some(libc::minor(lock.dev()))
                    && inode == Some(lock.ino())
            })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            process::{Command, Stdio},
            thread::sleep,
            time::{Duration, Instant},
        };

        const FIXTURE: &str = "PILSNER_FORCE_TEST_LOCK";

        #[test]
        fn hold_temporary_lock() {
            let Some(home) = std::env::var_os(FIXTURE) else {
                return;
            };
            let home = std::path::PathBuf::from(home);
            let lock = File::create(home.join("runtime/host.lock")).unwrap();
            lock.try_lock().unwrap();
            fs::write(home.join("ready"), b"ready").unwrap();
            sleep(Duration::from_secs(20));
        }

        #[test]
        fn pidfd_targets_only_the_exact_locked_synthetic_process() {
            let home = tempfile::tempdir().unwrap();
            fs::create_dir(home.path().join("runtime")).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "daemon_lifecycle::force::linux::tests::hold_temporary_lock",
                ])
                .env(FIXTURE, home.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !home.path().join("ready").exists() && Instant::now() < deadline {
                sleep(Duration::from_millis(10));
            }
            let ep = Endpoint {
                listen: "127.0.0.1:42".into(),
                pid: child.id(),
                server_id: "fixture".into(),
                log_path: None,
            };
            let foreign_home = tempfile::tempdir().unwrap();
            assert!(Target::capture(foreign_home.path(), &ep).is_err());
            let target = Target::capture(home.path(), &ep).expect("verified fixture pidfd");
            assert!(!target.exited().unwrap());
            assert!(target.kill(foreign_home.path(), &ep).is_err());
            assert!(child.try_wait().unwrap().is_none());
            target.kill(home.path(), &ep).unwrap();
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
            assert!(target.exited().unwrap());
            assert!(target.kill(home.path(), &ep).is_err());
        }
    }
}
