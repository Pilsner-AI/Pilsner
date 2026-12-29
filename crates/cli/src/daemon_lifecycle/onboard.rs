//! Set up a local daemon using the same locks and readiness checks as daemon start.
use super::{Failure, Outcome, deadline, unscoped};
use crate::{
    agent_lifecycle::Format,
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use clap::{Args, ValueEnum};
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
#[cfg(unix)]
const RELAY_RESTART: Failure = Failure(
    "ONBOARD_RELAY_RESTART_REQUIRED",
    "The running daemon uses different relay settings. Stop it, then rerun onboarding with the requested relay flag.",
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
    /// Start with the relayUrl configured in config.json. No relay URL is chosen automatically.
    #[arg(long, conflicts_with = "no_relay")]
    relay: bool,
    /// Disable relay connections while retaining any saved relayUrl. Stop a running relay first.
    #[arg(long)]
    no_relay: bool,
    /// Disable automatic injection of bundled MCP tools into new agent launches.
    #[arg(long)]
    no_mcp: bool,
    /// Enable or disable speech using configured local commands. Ask preserves a saved choice.
    #[arg(long, value_enum)]
    voice: Option<Voice>,
    /// Allow these comma-separated HTTP hostnames, .domain suffixes, or true for any hostname.
    #[arg(long, visible_alias = "allowed-hosts")]
    hostnames: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Voice {
    Ask,
    Enable,
    Disable,
}

impl Options {
    fn relay_choice(&self) -> Option<bool> {
        if self.relay {
            Some(true)
        } else if self.no_relay {
            Some(false)
        } else {
            None
        }
    }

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
    let relay = options.relay;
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
        setup(
            home,
            options,
            matches!(format.output, Output::Table) && !format.quiet,
        )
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
    let pilsner_daemon::Endpoint {
        pid,
        listen,
        log_path,
        ..
    } = ready.endpoint;
    if format.quiet {
        println!("{pid}");
    } else if matches!(format.output, Output::Table) {
        let action = if started {
            "Pilsner\u{2122} is ready"
        } else {
            "Pilsner is already running"
        };
        println!(
            "{action} at {listen} (PID {pid}).\nHome: {}\nLogs: {}\nUse the same --home with `pilsner daemon status` to check the connection, or `pilsner project create` from a project directory.",
            path.escape_debug(),
            super::log_display(log_path.as_deref()),
        );
        if relay {
            println!(
                "Use the same --home with `pilsner daemon pair --relay --scope observe` to issue a read-only invitation."
            );
        }
    } else {
        let mut report = json!({
            "action":if started {"started"} else {"already_running"},
            "home":path,"listen":listen,"pid":pid,"logPath":log_path,
            "connection":{"type":"local_home","statusCommand":["pilsner","--home",path,"daemon","status"]},
            "projectCommand":["pilsner","--home",path,"project","create"],
        });
        if relay {
            report["pairCommand"] = json!([
                "pilsner", "--home", path, "daemon", "pair", "--relay", "--scope", "observe"
            ]);
        }
        println!("{}", structured(format.output, &report));
    }
    Ok(())
}

#[cfg(unix)]
async fn setup(home: &Path, options: Options, interactive: bool) -> Outcome<(super::Ready, bool)> {
    use super::{Launch, Listener, UNSAFE, check_file, check_home, lock, start_local, wait_ready};
    use pilsner_daemon::{Config, config_home::Home, init_home};
    use pilsner_host_links::RelayEndpoint;
    use tokio::time::Instant;

    const CONFIG: Failure = Failure(
        "ONBOARD_CONFIG_UNAVAILABLE",
        "Could not safely read or initialize config.json. Check its contents and retry after other configuration commands finish.",
    );
    const DYNAMIC_LISTEN: &str = "127.0.0.1:0";
    const HOSTNAMES: Failure = Failure(
        "ONBOARD_INVALID_HOSTNAMES",
        "Supply comma-separated hostnames, .domain suffixes, or true, without schemes, ports, or paths.",
    );
    let listener_error = |error: Failure| {
        if error.0 == super::DESKTOP_LISTENER.0 {
            LISTENER
        } else {
            error
        }
    };

    let requested = options.requested_listener()?;
    let relay_choice = options.relay_choice();
    let hostnames = options
        .hostnames
        .as_deref()
        .map(|raw| pilsner_daemon::parse_hostnames(raw).map_err(|_| HOSTNAMES))
        .transpose()?;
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
    let ready = wait_ready(home, end, Listener::Loopback)
        .await
        .map_err(listener_error)?;
    if let Some(ready) = &ready {
        verify_live_listener(ready)?;
    }
    if relay_choice.is_none()
        && !options.no_mcp
        && options.voice.is_none()
        && hostnames.is_none()
        && let Some(ready) = ready
    {
        return Ok((ready, false));
    }

    let config_home = Home::open(home).map_err(|_| UNSAFE)?.ok_or(UNSAFE)?;
    // Keep config editors out until the child has loaded the checked settings.
    let _config_lock = config_home.lock().map_err(|_| CONFIG)?;
    let requested_text = requested.map(|address| address.to_string());
    let saved = config_home.read().map_err(|_| CONFIG)?;
    let default = requested_text.as_deref().unwrap_or(DYNAMIC_LISTEN);
    let mut document: serde_json::Value = match &saved {
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| CONFIG)?,
        None => json!({"listen": default}),
    };
    let explicit_listener = document.get("listen").is_some();
    let config = Config::read(home).map_err(|_| CONFIG)?;
    let listen = if saved.is_some() && explicit_listener {
        &config.listen
    } else {
        default
    };
    if ready.is_none() {
        let address = listen
            .parse::<SocketAddr>()
            .ok()
            .filter(|addr| addr.ip().is_loopback())
            .ok_or(LISTENER)?;
        if explicit_listener && requested.is_some_and(|wanted| wanted != address) {
            return Err(LISTENER_MISMATCH);
        }
    }
    let desired_relay = match relay_choice {
        Some(true) => {
            let url = config.relay_url.as_deref().ok_or(Failure(
                "ONBOARD_RELAY_URL_REQUIRED",
                "--relay needs a Pilsner relayUrl in config.json. Set it with pilsner daemon config set before onboarding.",
            ))?;
            Some(RelayEndpoint::parse(url).map_err(|_| CONFIG)?)
        }
        Some(false) => None,
        None if ready.is_none() && config.relay_enabled && config.relay_url.is_some() => {
            return Err(Failure(
                "ONBOARD_RELAY_CONFIGURED",
                "This home is configured for a relay. Use --relay to start it with that relay, or --no-relay to disable relay connections.",
            ));
        }
        None => None,
    };
    let verify_live_relay = |ready: &super::Ready| {
        if relay_choice.is_some() {
            let matches = crate::daemon_pair::live_relay_matches(&ready.client, desired_relay.as_ref()).map_err(|_| Failure(
                "ONBOARD_RELAY_UNVERIFIED",
                "Cannot verify the running daemon's relay settings. Update the daemon, stop it, and rerun onboarding.",
            ))?;
            if !matches {
                return Err(RELAY_RESTART);
            }
        }
        Ok(())
    };
    if let Some(ready) = &ready {
        verify_live_relay(ready)?;
    }
    let voice = voice_choice(options.voice, interactive, &config, &document)?;
    let tools = options.no_mcp.then(|| {
        let mut tools = document.get("tools").cloned().unwrap_or_else(|| json!({}));
        tools["enabled"] = json!(false);
        tools
    });
    let mut changed = false;
    let mut set = |key: &str, value: serde_json::Value| {
        if document.get(key) != Some(&value) {
            document[key] = value;
            changed = true;
        }
    };
    let relay_changed = relay_choice.is_some_and(|enabled| enabled != config.relay_enabled);
    if let Some(enabled) = relay_choice.filter(|_| relay_changed) {
        set("relayEnabled", json!(enabled));
    }
    let reload = voice.is_some() || hostnames.is_some() || tools.is_some();
    if let Some(tools) = tools {
        set("tools", tools);
    }
    if let Some(hostnames) = hostnames {
        set("hostnames", hostnames);
    }
    if let Some(voice) = voice {
        set("speechEnabled", json!(voice));
        if voice {
            set("voiceInput", json!(true));
        }
    }
    if saved.is_none() || changed {
        let mut bytes = serde_json::to_vec_pretty(&document).map_err(|_| CONFIG)?;
        bytes.push(b'\n');
        config_home.replace(&bytes).map_err(|_| CONFIG)?;
    }
    if let Some(mut ready) = ready {
        if reload {
            tokio::time::timeout_at(end, ready.client.request("reload", json!({})))
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|reply| reply["reloaded"] == true)
                .ok_or(Failure(
                    "ONBOARD_CONFIG_SAVED_RELOAD_FAILED",
                    "Settings were saved, but the daemon did not confirm reload. Run daemon reload to apply them.",
                ))?;
        }
        return Ok((ready, false));
    }
    let launch = Launch {
        listen: (!explicit_listener).then(|| listen.to_owned()),
        web: None,
        options: Default::default(),
    };
    let result = start_local(home, launch, end, None, Listener::Loopback)
        .await
        .map_err(listener_error)?;
    verify_live_listener(&result.0)?;
    verify_live_relay(&result.0)?;
    Ok(result)
}

#[cfg(not(unix))]
async fn setup(_: &Path, options: Options, _: bool) -> Outcome<(super::Ready, bool)> {
    options.requested_listener()?;
    let _ = (
        options.timeout,
        options.relay_choice(),
        options.voice,
        options.hostnames,
        options.no_mcp,
    );
    Err(Failure(
        "ONBOARD_UNSUPPORTED",
        "Safe local onboarding is unavailable on this platform.",
    ))
}

#[cfg(unix)]
fn voice_choice(
    option: Option<Voice>,
    interactive: bool,
    config: &pilsner_daemon::Config,
    document: &serde_json::Value,
) -> Outcome<Option<bool>> {
    use std::io::{IsTerminal, Write};

    let configured = config.speech_commands_configured();
    match option {
        Some(Voice::Enable) if !configured => Err(Failure(
            "ONBOARD_VOICE_COMMANDS_REQUIRED",
            "Configure both local voice and dictation commands in config.json before using --voice enable.",
        )),
        Some(Voice::Enable) => Ok(Some(true)),
        Some(Voice::Disable) => Ok(Some(false)),
        Some(Voice::Ask)
            if configured
                && interactive
                && document.get("speechEnabled").is_none()
                && document.get("voiceInput").is_none()
                && std::io::stdin().is_terminal()
                && std::io::stdout().is_terminal() =>
        {
            const CANCELLED: Failure = Failure(
                "ONBOARD_VOICE_SELECTION_FAILED",
                "Could not read a voice selection. Retry with --voice enable or --voice disable.",
            );
            let mut input = String::new();
            print!("Enable voice with the configured local speech commands? [y/N] ");
            std::io::stdout().flush().map_err(|_| CANCELLED)?;
            let size = std::io::stdin()
                .read_line(&mut input)
                .map_err(|_| CANCELLED)?;
            if size == 0 {
                return Err(CANCELLED);
            }
            match input.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => Ok(Some(true)),
                "" | "n" | "no" => Ok(Some(false)),
                _ => Err(CANCELLED),
            }
        }
        None | Some(Voice::Ask) => Ok(None),
    }
}
