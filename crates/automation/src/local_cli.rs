use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{Instant, timeout_at},
};

const MAX_REPLY: u64 = 512 * 1024;

/// Calls the local CLI without a shell. Remote host environment settings never
/// override the selected home.
#[derive(Clone)]
pub struct LocalCli {
    binary: PathBuf,
    home: PathBuf,
    timeout: Duration,
    schedule_timeout: Duration,
}

impl LocalCli {
    pub fn new(binary: PathBuf, home: impl AsRef<Path>, timeout: Duration) -> Result<Self> {
        Ok(Self {
            binary,
            home: std::path::absolute(home)?,
            timeout,
            schedule_timeout: timeout,
        })
    }

    /// A scheduled checkout may use the full 60-second host RPC window.
    /// Leave room for the child to connect, close and return its receipt.
    pub fn for_host(binary: PathBuf, home: impl AsRef<Path>) -> Result<Self> {
        let mut cli = Self::new(binary, home, Duration::from_secs(10))?;
        cli.schedule_timeout = Duration::from_secs(90);
        Ok(cli)
    }

    pub async fn request(&self, method: &str, args: &Value, key: &str) -> Result<Value> {
        self.call(method, args, key, false).await
    }

    /// Pass JSON parameters on stdin so they do not appear in process arguments.
    pub async fn request_private(&self, method: &str, args: &Value, key: &str) -> Result<Value> {
        self.call(method, args, key, true).await
    }

    async fn call(&self, method: &str, args: &Value, key: &str, private: bool) -> Result<Value> {
        let mut command = Command::new(&self.binary);
        command
            .arg("--home")
            .arg(&self.home)
            .args(["--json", "--key", key, "rpc", method])
            .env_remove("PILSNER_HOST")
            .env_remove("PILSNER_PASSWORD")
            .env_remove("PILSNER_CHILD_DELEGATION_TOKEN")
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let input = if private {
            command.arg("-").stdin(Stdio::piped());
            Some(
                serde_json::to_vec(args)
                    .map_err(|_| anyhow::anyhow!("could not encode local Pilsner request"))?,
            )
        } else {
            command.arg(args.to_string()).stdin(Stdio::null());
            None
        };
        let scheduled_checkout = method == "schedule.tools.run-once"
            || (method == "agent.create" && args["scheduleRun"]["isolation"] == "worktree");
        let deadline = Instant::now()
            + if scheduled_checkout {
                self.schedule_timeout
            } else {
                self.timeout
            };
        let mut child = command.spawn().context("start local Pilsner command")?;
        let pending = async {
            let stdin = child.stdin.take();
            let mut stdout = child
                .stdout
                .take()
                .context("missing command stdout")?
                .take(MAX_REPLY + 1);
            let write = async move {
                if let Some(input) = input {
                    let mut stdin = stdin.context("missing command stdin")?;
                    stdin
                        .write_all(&input)
                        .await
                        .context("could not write local Pilsner request")?;
                }
                Ok::<(), anyhow::Error>(())
            };
            let read = async move {
                let mut output = Vec::new();
                stdout.read_to_end(&mut output).await?;
                ensure!(
                    output.len() as u64 <= MAX_REPLY,
                    "local Pilsner response too large"
                );
                Ok(output)
            };
            let (_, output) = tokio::try_join!(write, read)?;
            let status = child.wait().await?;
            ensure!(status.success(), "local Pilsner command failed ({status})");
            serde_json::from_slice(&output)
                .map_err(|_| anyhow::anyhow!("invalid local Pilsner JSON response"))
        };
        let result = timeout_at(deadline, pending)
            .await
            .context("local Pilsner command timed out")
            .and_then(|result| result);
        if result.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }
}

pub fn default_home() -> Result<PathBuf> {
    std::env::home_dir()
        .map(|p| p.join(".pilsner"))
        .context("specify --home")
}
