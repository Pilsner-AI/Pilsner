use std::{path::PathBuf, process::ExitCode};

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let record = match (args.next(), args.next(), args.next()) {
        (Some(flag), Some(path), None) if flag == "--record" => PathBuf::from(path),
        _ => {
            eprintln!("usage: pilsner-terminal-worker --record <private-worker-record>");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = pilsner_terminal::serve_worker(&record, shutdown()).await {
        eprintln!("terminal worker: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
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
