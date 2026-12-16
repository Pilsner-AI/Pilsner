//! Set up a local daemon using the same locks and readiness checks as daemon start.
use super::{Failure, Outcome, deadline, unscoped};
use crate::{
    agent_lifecycle::Format,
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use clap::Args;
use serde_json::json;
use std::{path::Path, time::Duration};

#[derive(Args)]
pub(crate) struct Options {
    /// Readiness deadline in seconds (default: 30).
    #[arg(long, value_parser = deadline)]
    timeout: Option<Duration>,
}

pub(crate) async fn execute(
    home: &Path,
    remote: bool,
    has_key: bool,
    options: Options,
    format: Format,
) -> Result<()> {
    let result = if remote {
        Err(Failure(
            "ONBOARD_LOCAL_ONLY",
            "Onboarding requires a local Pilsner home. Remove --host or PILSNER_HOST.",
        ))
    } else if !unscoped() || std::env::var_os("PILSNER_AGENT_SERVER_ID").is_some() {
        Err(Failure(
            "ONBOARD_SCOPE",
            "Run onboarding outside an agent or workspace launch.",
        ))
    } else if has_key {
        Err(Failure("ONBOARD_KEY", "Onboarding does not accept --key."))
    } else if let Some(path) = home.to_str() {
        setup(home, options)
            .await
            .map(|(ready, started)| (path, ready, started))
    } else {
        Err(super::UNSAFE)
    };
    let (path, ready, started) = result.map_err(|Failure(code, message)| {
        if matches!(format.output, Output::Table) {
            anyhow!("{message}")
        } else {
            RenderedError(structured(
                format.output,
                &json!({"error":{"code":code,"message":message}}),
            ))
            .into()
        }
    })?;
    let pilsner_daemon::Endpoint { pid, listen, .. } = ready.endpoint;
    let log = home.join(super::LOG);
    if format.quiet {
        println!("{pid}");
    } else if matches!(format.output, Output::Table) {
        let action = if started {
            "Pilsner is ready"
        } else {
            "Pilsner is already running"
        };
        println!(
            "{action} at {listen} (PID {pid}).\nHome: {}\nLogs: {}\nUse the same --home with `pilsner daemon status` to check the connection, or `pilsner project create` from a project directory.",
            path.escape_debug(),
            log.to_string_lossy().escape_debug(),
        );
    } else {
        println!(
            "{}",
            structured(
                format.output,
                &json!({
                    "action":if started {"started"} else {"already_running"},
                    "home":path,"listen":listen,"pid":pid,"logPath":log,
                    "connection":{"type":"local_home","statusCommand":["pilsner","--home",path,"daemon","status"]},
                    "projectCommand":["pilsner","--home",path,"project","create"],
                }),
            )
        );
    }
    Ok(())
}

#[cfg(unix)]
async fn setup(home: &Path, options: Options) -> Outcome<(super::Ready, bool)> {
    use super::{Launch, Listener, UNSAFE, check_file, check_home, lock, start_local, wait_ready};
    use pilsner_daemon::{Config, config_home::Home, init_home};
    use std::net::SocketAddr;
    use tokio::time::Instant;

    const CONFIG: Failure = Failure(
        "ONBOARD_CONFIG_UNAVAILABLE",
        "Could not safely read or initialize config.json. Check its contents and retry after other configuration commands finish.",
    );
    const LISTENER: Failure = Failure(
        "ONBOARD_LOOPBACK_REQUIRED",
        "Onboarding requires a loopback-only daemon listener.",
    );
    const DYNAMIC_LISTEN: &str = "127.0.0.1:0";
    let listener_error = |error: Failure| {
        if error.0 == super::DESKTOP_LISTENER.0 {
            LISTENER
        } else {
            error
        }
    };

    let end = Instant::now() + options.timeout.unwrap_or(Duration::from_secs(30));
    check_home(home).map_err(|_| UNSAFE)?;
    for file in [
        "data/pilsner.db",
        "data/pilsner.db-wal",
        "data/pilsner.db-shm",
        "data/pilsner.db-journal",
    ] {
        check_file(&home.join(file)).map_err(|_| UNSAFE)?;
    }
    init_home(home).map_err(|_| UNSAFE)?;
    let _lifecycle_lock = lock(home)?;
    if let Some(ready) = wait_ready(home, end, Listener::Loopback)
        .await
        .map_err(listener_error)?
    {
        return Ok((ready, false));
    }

    let config_home = Home::open(home).map_err(|_| UNSAFE)?.ok_or(UNSAFE)?;
    // Keep config editors out until the child has loaded the checked settings.
    let _config_lock = config_home.lock().map_err(|_| CONFIG)?;
    let explicit_listener = match config_home.read().map_err(|_| CONFIG)? {
        Some(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .map_err(|_| CONFIG)?
            .get("listen")
            .is_some(),
        None => {
            let document = format!("{{\n  \"listen\": \"{DYNAMIC_LISTEN}\"\n}}\n");
            config_home
                .replace(document.as_bytes())
                .map_err(|_| CONFIG)?;
            true
        }
    };
    let config = Config::read(home).map_err(|_| CONFIG)?;
    let listen = if explicit_listener {
        &config.listen
    } else {
        DYNAMIC_LISTEN
    };
    if !listen
        .parse::<SocketAddr>()
        .is_ok_and(|addr| addr.ip().is_loopback())
    {
        return Err(LISTENER);
    }
    if config.relay_url.is_some() {
        return Err(Failure(
            "ONBOARD_RELAY_CONFIGURED",
            "This home is configured for a relay. Use daemon start to start it with its existing settings, or choose a separate local home.",
        ));
    }
    let launch = Launch {
        listen: (!explicit_listener).then(|| DYNAMIC_LISTEN.to_owned()),
        web: None,
    };
    start_local(home, launch, end, None, Listener::Loopback)
        .await
        .map_err(listener_error)
}

#[cfg(not(unix))]
async fn setup(_: &Path, options: Options) -> Outcome<(super::Ready, bool)> {
    let _ = options.timeout;
    Err(Failure(
        "ONBOARD_UNSUPPORTED",
        "Safe local onboarding is unavailable on this platform.",
    ))
}
