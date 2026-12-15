use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
const MAX_ERROR: u64 = 64 * 1024;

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
    let mut child = cmd
        .spawn()
        .context("could not start configured forge tool")?;
    let stdout = child.stdout.take().context("missing forge stdout")?;
    let stderr = child.stderr.take().context("missing forge stderr")?;
    let mut pipe = child.stdin.take();
    tokio::time::timeout(timeout.min(Duration::from_secs(30)), async {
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

async fn read(pipe: impl AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    pipe.take(limit + 1).read_to_end(&mut out).await?;
    ensure!(
        out.len() as u64 <= limit,
        "forge tool output exceeded limit"
    );
    Ok(out)
}
