use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::Metadata,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    executable: PathBuf,
}

impl Input {
    pub(crate) fn valid(&self) -> bool {
        self.executable.is_absolute()
            && self.executable.file_name().is_some()
            && !self
                .executable
                .components()
                .any(|c| c == Component::ParentDir)
            && self
                .executable
                .to_str()
                .is_some_and(|path| path.len() <= 4096 && !path.chars().any(char::is_control))
    }
}

pub(crate) fn private_config(path: &Path, file: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = owner();
        let Some(data) = path.parent() else {
            return false;
        };
        file.uid() == uid
            && file.nlink() == 1
            && file.mode() & 0o077 == 0
            && std::fs::symlink_metadata(data)
                .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o022 == 0)
            && private_home(path).is_some()
    }
    #[cfg(not(unix))]
    {
        let _ = (path, file);
        false
    }
}

fn error(message: &str) -> Value {
    json!({"status":"error","error":message})
}

pub(crate) async fn fetch(input: &Input, config: &Path) -> Value {
    #[cfg(unix)]
    {
        let Some(home) = private_home(config) else {
            return error("Antigravity CLI requires a private owner host home.");
        };
        let Some(executable) = executable(&input.executable) else {
            return error("Antigravity CLI executable is unavailable or has unsafe permissions.");
        };
        match collect(&executable, &home, std::time::Duration::from_secs(18)).await {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(raw) => crate::normalize::normalize(crate::Source::Antigravity, &raw),
                Err(_) => error("Antigravity CLI usage output is not valid JSON."),
            },
            Err(message) => error(message),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (input, config);
        error("Antigravity CLI usage is unsupported on this host.")
    }
}

#[cfg(unix)]
fn owner() -> u32 {
    // SAFETY: geteuid takes no arguments and does not change process state.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn private_home(config: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let home = config.parent()?.parent()?;
    let meta = std::fs::symlink_metadata(home).ok()?;
    (meta.is_dir() && meta.uid() == owner() && meta.mode() & 0o077 == 0)
        .then(|| home.canonicalize().ok())
        .flatten()
}

#[cfg(unix)]
fn executable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let resolved = path.canonicalize().ok()?;
    let meta = resolved.metadata().ok()?;
    (meta.is_file()
        && (meta.uid() == 0 || meta.uid() == owner())
        && meta.mode() & 0o6022 == 0
        && meta.mode() & 0o111 != 0)
        .then_some(resolved)
}

#[cfg(unix)]
async fn collect(
    executable: &Path,
    home: &Path,
    deadline: std::time::Duration,
) -> Result<Vec<u8>, &'static str> {
    use std::{process::Stdio, time::Duration};
    use tokio::{io::AsyncReadExt, process::Command, time::timeout};

    const LIMIT: u64 = 1024 * 1024;
    const FAILED: &str = "Antigravity CLI usage command failed.";
    let mut child = Command::new(executable)
        .args(["-p", "/usage", "--output-format", "json"])
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let mut group = ProcessGroup(child.id().map(|pid| pid as libc::pid_t));
    let output = timeout(deadline, async {
        let mut bytes = Vec::new();
        let mut stdout = child.stdout.take().ok_or(FAILED)?;
        let mut chunk = [0_u8; 8192];
        loop {
            let read = stdout.read(&mut chunk).await.map_err(|_| FAILED)?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
            if bytes.len() as u64 > LIMIT {
                // Stop as soon as the bound is crossed. Waiting for the child
                // can turn a deterministic size refusal into a generic exit
                // failure when the producer inherits the stdout pipe.
                return Err("Antigravity CLI usage output exceeded 1 MiB.");
            }
        }
        let status = child.wait().await.map_err(|_| FAILED)?;
        group.0 = None;
        if status.success() {
            Ok(bytes)
        } else {
            Err(FAILED)
        }
    })
    .await
    .unwrap_or(Err("Antigravity CLI usage command timed out."));
    if group.0.is_some() {
        group.kill();
        let _ = timeout(Duration::from_secs(1), child.wait()).await;
    }
    output
}

#[cfg(unix)]
struct ProcessGroup(Option<libc::pid_t>);

#[cfg(unix)]
impl ProcessGroup {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            // SAFETY: the child leads its own process group and has not been reaped.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

    fn script(home: &Path, contents: &str) -> PathBuf {
        let path = home.join("agy");
        fs::write(&path, contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[tokio::test]
    async fn timeout_terminates_descendants_inheriting_stdout() {
        let home = tempfile::tempdir().unwrap();
        let program = script(
            home.path(),
            "#!/bin/sh\n(sleep 1; touch survived) &\ntouch launched\n",
        );
        assert_eq!(
            collect(&program, home.path(), Duration::from_millis(500)).await,
            Err("Antigravity CLI usage command timed out.")
        );
        assert!(home.path().join("launched").exists());
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!home.path().join("survived").exists());
    }

    #[tokio::test]
    async fn oversized_stdout_is_rejected_without_waiting_for_child_exit() {
        let home = tempfile::tempdir().unwrap();
        let program = script(
            home.path(),
            "#!/bin/sh\nhead -c 1048577 /dev/zero\nsleep 5\n",
        );
        assert_eq!(
            collect(&program, home.path(), Duration::from_secs(2)).await,
            Err("Antigravity CLI usage output exceeded 1 MiB.")
        );
    }
}
