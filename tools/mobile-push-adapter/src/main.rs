#[cfg(not(unix))]
compile_error!("the mobile push adapter requires a Unix domain socket");

mod provider;
mod service;

#[cfg(test)]
mod connected_test;

use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = start().await {
        // Deliberately log only static text. Provider errors may embed credentials or tokens.
        eprintln!("mobile push adapter: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn start() -> Result<(), &'static str> {
    let mut args = env::args_os().skip(1);
    let profile = PathBuf::from(
        args.next()
            .ok_or("usage: pilsner-mobile-push-adapter ABSOLUTE_PROFILE_JSON")?,
    );
    if args.next().is_some() {
        return Err("usage: pilsner-mobile-push-adapter ABSOLUTE_PROFILE_JSON");
    }
    let home = PathBuf::from(env::var_os("PILSNER_HOME").ok_or("set PILSNER_HOME explicitly")?);
    if !home.is_absolute() || !profile.is_absolute() {
        return Err("profile and PILSNER_HOME must be absolute paths");
    }
    // Set before creating the endpoint. The process never changes it again.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let providers = provider::Providers::load(&profile)?;
    run(&home.join("identity"), providers).await
}

async fn run(directory: &Path, providers: provider::Providers) -> Result<(), &'static str> {
    let socket = service::Endpoint::bind(directory)?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|_| "could not listen for termination")?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|_| "could not listen for interruption")?;
    tokio::select! {
        result = service::serve(&socket, providers) => result,
        _ = terminate.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
    }
}
