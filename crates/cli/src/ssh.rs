//! CLI entry points for the OpenSSH transport.
use anyhow::{Result, ensure};
use pilsner_client::{Client, SshTarget, serve_ssh_stdio};
use std::{
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
};

pub(crate) async fn connect(uri: &str) -> Result<Client> {
    let target = SshTarget::parse(uri)?;
    let binary = std::env::var_os("PILSNER_SSH_EXECUTABLE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("ssh"));
    Client::connect_ssh(&target, &binary).await
}

pub(crate) async fn serve(home: &Path) -> Result<()> {
    ensure!(
        std::env::var_os("PILSNER_HOST").is_none(),
        "SSH stdio must use its local daemon"
    );
    let client = super::connect(home, None).await?;
    // Tokio's stdio reader cannot cancel an outstanding blocking read during
    // runtime shutdown. Keep OS pipes on disposable, bounded pump threads.
    let (mut stdin_pipe, stdin) = tokio::io::duplex(16 * 1024);
    let (stdout, mut stdout_pipe) = tokio::io::duplex(16 * 1024);
    let runtime = tokio::runtime::Handle::current();
    let input_runtime = runtime.clone();
    std::thread::Builder::new()
        .name("pilsner-ssh-stdin".into())
        .spawn(move || {
            use tokio::io::AsyncWriteExt;
            let mut input = io::stdin().lock();
            let mut bytes = [0; 16 * 1024];
            while let Ok(n) = input.read(&mut bytes) {
                if n == 0
                    || input_runtime
                        .block_on(stdin_pipe.write_all(&bytes[..n]))
                        .is_err()
                {
                    break;
                }
            }
        })?;
    let (finished, wait) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("pilsner-ssh-stdout".into())
        .spawn(move || {
            use tokio::io::AsyncReadExt;
            let mut output = io::stdout().lock();
            let mut bytes = [0; 16 * 1024];
            let result = loop {
                match runtime.block_on(stdout_pipe.read(&mut bytes)) {
                    Ok(0) => break output.flush(),
                    Ok(n) => {
                        if let Err(error) =
                            output.write_all(&bytes[..n]).and_then(|()| output.flush())
                        {
                            break Err(error);
                        }
                    }
                    Err(error) => break Err(error),
                }
            };
            let _ = finished.send(result);
        })?;
    let outcome = serve_ssh_stdio(client, stdin, stdout).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), wait).await;
    outcome
}
