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
        (None, None, None) => std::env::var("PILSNER_RELAY_LISTEN")
            .unwrap_or_else(|_| "127.0.0.1:4000".into())
            .parse()?,
        (Some(flag), Some(value), None) if flag == "--listen" => value.parse()?,
        (Some(flag), None, None) if matches!(flag.as_str(), "-h" | "--help") => {
            println!("usage: pilsner-relay [--listen <IP:PORT>]");
            return Ok(());
        }
        _ => return Err("usage: pilsner-relay [--listen <IP:PORT>]".into()),
    };
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!("pilsner-relay listening on {}", listener.local_addr()?);
    axum::serve(listener, pilsner_relay::relay())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
