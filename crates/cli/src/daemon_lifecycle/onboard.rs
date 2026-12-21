//! Set up a local daemon using the same locks and readiness checks as daemon start.
use super::{Failure, Outcome, deadline, unscoped};
use crate::{
    agent_lifecycle::Format,
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use clap::Args;
use serde_json::json;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

const LISTENER: Failure = Failure(
    "ONBOARD_LOOPBACK_REQUIRED",
    "Onboarding requires a numeric loopback address and port, or a port alone.",
);
const LISTENER_CONFLICT: Failure = Failure(
    "ONBOARD_LISTENER_CONFLICT",
    "Use either --listen or --port, not both.",
);
#[cfg(unix)]
const LISTENER_MISMATCH: Failure = Failure(
    "ONBOARD_LISTENER_MISMATCH",
    "The requested listener differs from the running or saved listener. Use the existing listener or a separate local home.",
);

#[derive(Args)]
pub(crate) struct Options {
    /// Readiness deadline in seconds (default: 30).
    #[arg(long, value_parser = deadline)]
    timeout: Option<Duration>,
    /// Explicit loopback address and port, or a port alone. Use port 0 for an ephemeral port.
    #[arg(long)]
    listen: Option<String>,
    /// Explicit port on 127.0.0.1. Use 0 for an ephemeral port.
    #[arg(long)]
    port: Option<String>,
}

impl Options {
    fn requested_listener(&self) -> Outcome<Option<SocketAddr>> {
        let port = |raw: &str| -> Option<SocketAddr> {
            if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            Some(SocketAddr::from((
                Ipv4Addr::LOCALHOST,
                raw.parse::<u16>().ok()?,
            )))
        };
        match (self.listen.as_deref(), self.port.as_deref()) {
            (Some(_), Some(_)) => Err(LISTENER_CONFLICT),
            (None, None) => Ok(None),
            (None, Some(raw)) => port(raw).map(Some).ok_or(LISTENER),
            (Some(raw), None) => raw
                .parse::<SocketAddr>()
                .ok()
                .or_else(|| port(raw))
                .filter(|address| address.ip().is_loopback())
                .map(Some)
                .ok_or(LISTENER),
        }
    }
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
    use tokio::time::Instant;

    const CONFIG: Failure = Failure(
        "ONBOARD_CONFIG_UNAVAILABLE",
        "Could not safely read or initialize config.json. Check its contents and retry after other configuration commands finish.",
    );
    const DYNAMIC_LISTEN: &str = "127.0.0.1:0";
    let listener_error = |error: Failure| {
        if error.0 == super::DESKTOP_LISTENER.0 {
            LISTENER
        } else {
            error
        }
    };

    let requested = options.requested_listener()?;
    let verify_live_listener = |ready: &super::Ready| {
        if let Some(mut requested) = requested
            && !ready
                .endpoint
                .listen
                .parse::<SocketAddr>()
                .is_ok_and(|live| {
                    if requested.port() == 0 {
                        requested.set_port(live.port());
                    }
                    live == requested
                })
        {
            return Err(LISTENER_MISMATCH);
        }
        Ok(())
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
        verify_live_listener(&ready)?;
        return Ok((ready, false));
    }

    let config_home = Home::open(home).map_err(|_| UNSAFE)?.ok_or(UNSAFE)?;
    // Keep config editors out until the child has loaded the checked settings.
    let _config_lock = config_home.lock().map_err(|_| CONFIG)?;
    let requested_text = requested.map(|address| address.to_string());
    let explicit_listener = match config_home.read().map_err(|_| CONFIG)? {
        Some(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .map_err(|_| CONFIG)?
            .get("listen")
            .is_some(),
        None => {
            let default = requested_text.as_deref().unwrap_or(DYNAMIC_LISTEN);
            let document = format!("{{\n  \"listen\": \"{default}\"\n}}\n");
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
        requested_text.as_deref().unwrap_or(DYNAMIC_LISTEN)
    };
    let address = listen
        .parse::<SocketAddr>()
        .ok()
        .filter(|addr| addr.ip().is_loopback())
        .ok_or(LISTENER)?;
    if explicit_listener && requested.is_some_and(|wanted| wanted != address) {
        return Err(LISTENER_MISMATCH);
    }
    if config.relay_url.is_some() {
        return Err(Failure(
            "ONBOARD_RELAY_CONFIGURED",
            "This home is configured for a relay. Use daemon start to start it with its existing settings, or choose a separate local home.",
        ));
    }
    let launch = Launch {
        listen: (!explicit_listener).then(|| listen.to_owned()),
        web: None,
    };
    let result = start_local(home, launch, end, None, Listener::Loopback)
        .await
        .map_err(listener_error)?;
    verify_live_listener(&result.0)?;
    Ok(result)
}

#[cfg(not(unix))]
async fn setup(_: &Path, options: Options) -> Outcome<(super::Ready, bool)> {
    options.requested_listener()?;
    let _ = options.timeout;
    Err(Failure(
        "ONBOARD_UNSUPPORTED",
        "Safe local onboarding is unavailable on this platform.",
    ))
}
