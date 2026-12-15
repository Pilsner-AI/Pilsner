use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time::{Instant, sleep_until, timeout_at},
};

const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
const MAX_ERROR: u64 = 64 * 1024;
const BUSY_RETRY_MS: [u64; 4] = [5, 15, 40, 80];

pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

pub(crate) async fn run(
    executable: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    args: &[String],
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output> {
    ensure!(
        cwd.is_absolute(),
        "forge command requires an absolute working directory"
    );
    ensure!(
        executable.is_absolute(),
        "forge command must be an explicitly resolved absolute executable"
    );
    let mut cmd = Command::new(executable);
    cmd.current_dir(cwd)
        .env_clear()
        .envs(env)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GLAB_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let deadline = Instant::now() + timeout.min(Duration::from_secs(30));
    timeout_at(deadline, async {
        let mut child = spawn(&mut cmd, deadline).await?;
        let stdout = child.stdout.take().context("missing forge stdout")?;
        let stderr = child.stderr.take().context("missing forge stderr")?;
        let mut pipe = child.stdin.take();
        let write = async {
            if let (Some(mut pipe), Some(data)) = (pipe.take(), input) {
                pipe.write_all(data).await?;
                pipe.shutdown().await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        let (stdout, stderr, status, ()) = tokio::try_join!(
            read(stdout, MAX_OUTPUT),
            read(stderr, MAX_ERROR),
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
            write
        )?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    })
    .await
    .context("forge tool timed out; mutation outcome may be unknown")?
}

async fn spawn(cmd: &mut Command, deadline: Instant) -> Result<Child> {
    let mut delays = BUSY_RETRY_MS.into_iter();
    loop {
        ensure!(
            Instant::now() < deadline,
            "forge tool timed out before launch"
        );
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => {
                let Some(delay) = delays.next() else {
                    return Err(error).context("could not start configured forge tool");
                };
                // The kernel rejected exec; no tool code has run yet.
                sleep_until((Instant::now() + Duration::from_millis(delay)).min(deadline)).await;
            }
            Err(error) => return Err(error).context("could not start configured forge tool"),
        }
    }
}

async fn read(pipe: impl AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    pipe.take(limit + 1).read_to_end(&mut out).await?;
    ensure!(
        out.len() as u64 <= limit,
        "forge tool output exceeded limit"
    );
    Ok(out)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{
        fs,
        future::{Future, poll_fn},
        os::unix::fs::PermissionsExt,
        task::Poll,
    };

    fn executable(dir: &Path, exit: u8) -> std::path::PathBuf {
        let script = dir.join("fixture");
        fs::write(
            &script,
            format!("#!/bin/sh\nprintf 'ran\\n' >> calls\nexit {exit}\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        script
    }

    #[tokio::test]
    async fn busy_writer_retries_before_exec_and_failed_child_runs_once() {
        let dir = tempfile::tempdir().unwrap();
        let script = executable(dir.path(), 7);
        let writer = fs::OpenOptions::new().write(true).open(&script).unwrap();
        let env = BTreeMap::new();
        let mut result = std::pin::pin!(run(
            &script,
            dir.path(),
            &env,
            &[],
            None,
            Duration::from_secs(2)
        ));
        // The first poll attempts exec while the kernel still sees the writer.
        poll_fn(|cx| {
            assert!(result.as_mut().poll(cx).is_pending());
            assert!(!dir.path().join("calls").exists());
            Poll::Ready(())
        })
        .await;
        drop(writer);
        assert_eq!(result.await.unwrap().status.code(), Some(7));
        assert_eq!(
            fs::read_to_string(dir.path().join("calls")).unwrap(),
            "ran\n"
        );
    }

    #[tokio::test]
    async fn busy_writer_respects_deadline_and_other_spawn_errors_are_returned() {
        let dir = tempfile::tempdir().unwrap();
        let script = executable(dir.path(), 0);
        let writer = fs::OpenOptions::new().write(true).open(&script).unwrap();
        let env = BTreeMap::new();
        let error = run(
            &script,
            dir.path(),
            &env,
            &[],
            None,
            Duration::from_millis(1),
        )
        .await
        .err()
        .unwrap();
        assert!(error.to_string().contains("timed out"));
        assert!(!dir.path().join("calls").exists());
        drop(writer);

        let missing = dir.path().join("missing");
        let mut result = std::pin::pin!(run(
            &missing,
            dir.path(),
            &env,
            &[],
            None,
            Duration::from_secs(2)
        ));
        let error = poll_fn(|cx| match result.as_mut().poll(cx) {
            Poll::Ready(result) => Poll::Ready(result.err().unwrap()),
            Poll::Pending => panic!("a missing executable must not wait for retry"),
        })
        .await;
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            ErrorKind::NotFound
        );
    }
}
