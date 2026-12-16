use anyhow::Result;
use clap::Parser;
use std::{path::PathBuf, sync::Arc};

#[derive(Parser)]
#[command(about = "Run a Pilsner development host with an operator-controlled deployment policy")]
struct Cli {
    #[arg(long)]
    home: PathBuf,
    #[arg(long)]
    deployment: PathBuf,
    #[arg(long)]
    listen: Option<String>,
    #[arg(long)]
    web: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Cli::parse();
    let policy = pilsner_managed_host::Deployment::open(&args.deployment)
        .map_err(|_| anyhow::anyhow!("Could not open the managed host deployment"))?;
    pilsner_daemon::install_operational_tracing()?;
    pilsner_daemon::serve_with_policy(args.home, args.listen, args.web, Arc::new(policy))
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Could not run the managed daemon. Check its configuration and storage."
            )
        })
}
