use std::{
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let launch = args.next_if(|arg| arg == "--launch").is_some();
    let record = match (args.next(), args.next(), args.next()) {
        (Some(flag), None, None) if !launch && (flag == "--version" || flag == "-V") => {
            println!("pilsner-terminal-worker {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        (Some(flag), Some(path), None) if flag == "--record" => PathBuf::from(path),
        _ => {
            eprintln!("usage: pilsner-terminal-worker [--launch] --record <private-worker-record>");
            return ExitCode::FAILURE;
        }
    };
    if launch {
        if let Err(error) = launch_detached(&record) {
            eprintln!("terminal worker launcher: {error}");
            return ExitCode::FAILURE;
        }
    } else if let Err(error) = pilsner_terminal::serve_worker(&record, shutdown()).await {
        eprintln!("terminal worker: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn launch_detached(record: &Path) -> std::io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--record")
        .arg(record)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // setsid is async-signal-safe and makes terminal hangups and group
        // cancellation from the controller independent of the worker.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        command.creation_flags(0x00000008 | 0x00000200);
    }
    command.spawn()?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
