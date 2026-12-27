use std::{net::SocketAddr, process::ExitCode};

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = run().await {
        eprintln!("pilsner-relay: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut flags = std::env::args().skip(1);
    let bind: SocketAddr = match (flags.next(), flags.next(), flags.next()) {
        (None, None, None) => match std::env::var("PILSNER_RELAY_LISTEN") {
            Ok(value) => value.parse().map_err(|_| "invalid PILSNER_RELAY_LISTEN")?,
            Err(std::env::VarError::NotPresent) => "127.0.0.1:4000".parse()?,
            Err(_) => return Err("invalid PILSNER_RELAY_LISTEN".into()),
        },
        (Some(flag), Some(value), None) if flag == "--listen" => value.parse()?,
        (Some(flag), None, None) if matches!(flag.as_str(), "-V" | "--version") => {
            println!("pilsner-relay {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        (Some(flag), None, None) if matches!(flag.as_str(), "-h" | "--help") => {
            println!("usage: pilsner-relay [--listen <IP:PORT>]");
            return Ok(());
        }
        _ => return Err("usage: pilsner-relay [--listen <IP:PORT>]".into()),
    };
    let limits = pilsner_relay::Limits::from_env()?;
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("pilsner-relay listening on {}", listener.local_addr()?);
    axum::serve(listener, pilsner_relay::relay_with_limits(limits))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
