use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_REPLY: u64 = 512 * 1024;

/// Calls the local CLI without a shell. Remote host environment settings never
/// override the selected home.
#[derive(Clone)]
pub struct LocalCli {
    binary: PathBuf,
    home: PathBuf,
    timeout: Duration,
}

impl LocalCli {
    pub fn new(binary: PathBuf, home: impl AsRef<Path>, timeout: Duration) -> Result<Self> {
        Ok(Self {
            binary,
            home: std::path::absolute(home)?,
            timeout,
        })
    }

    pub async fn request(&self, method: &str, args: &Value, key: &str) -> Result<Value> {
        let mut child = Command::new(&self.binary)
            .arg("--home")
            .arg(&self.home)
            .args(["--json", "--key", key, "rpc", method, &args.to_string()])
            .env_remove("PILSNER_HOST")
            .env_remove("PILSNER_PASSWORD")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("start local Pilsner command")?;
        let mut stdout = child
            .stdout
            .take()
            .context("missing command stdout")?
            .take(MAX_REPLY + 1);
        let pending = async {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output).await?;
            ensure!(
                output.len() as u64 <= MAX_REPLY,
                "local Pilsner response too large"
            );
            let status = child.wait().await?;
            ensure!(status.success(), "local Pilsner command failed ({status})");
            serde_json::from_slice(&output)
                .map_err(|_| anyhow::anyhow!("invalid local Pilsner JSON response"))
        };
        tokio::time::timeout(self.timeout, pending)
            .await
            .context("local Pilsner command timed out")?
    }
}

pub fn default_home() -> Result<PathBuf> {
    std::env::home_dir()
        .map(|p| p.join(".pilsner"))
        .context("specify --home")
}
