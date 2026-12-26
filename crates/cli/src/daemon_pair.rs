//! Issue a Pilsner invitation from the existing local relay identity.
use crate::{
    launch_scope,
    output::{Output, structured},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::{Args, ValueEnum};
use pilsner_client::{Auth, Client};
use pilsner_host_links::{Owner, RelayEndpoint, Scope};
use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{IsTerminal, Write},
    net::SocketAddr,
    path::Path,
    time::Duration,
};

const RELAY_FINGERPRINT: &str = "pilsnerPairingRelayFingerprint";

#[derive(Args)]
pub(crate) struct Options {
    /// Require the running daemon to use the relayUrl saved in config.json; never restarts it.
    #[arg(long)]
    relay: bool,
    /// Grant read-only observation or allow prompts to existing agents.
    #[arg(long, value_enum)]
    scope: Grant,
    /// Invitation lifetime in seconds, from 1 through 604800 (seven days).
    #[arg(long, default_value_t = 600, value_parser = clap::value_parser!(u64).range(1..=604800))]
    ttl: u64,
    /// Show a scannable terminal QR code instead of the invitation text.
    #[arg(long)]
    qr: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Grant {
    Observe,
    Interact,
}

pub(crate) async fn execute(
    home: &Path,
    options: Options,
    remote: bool,
    has_key: bool,
    output: Output,
) -> Result<()> {
    ensure!(
        !remote
            && !launch_scope::Scope::from_env()?.is_bound()
            && std::env::var_os("PILSNER_AGENT_SERVER_ID").is_none(),
        "daemon pairing requires a direct local owner outside an agent launch context"
    );
    ensure!(!has_key, "daemon pairing does not accept --key");
    ensure!(
        !options.qr || matches!(output, Output::Table),
        "--qr cannot be combined with structured output"
    );
    let config = pilsner_daemon::Config::read(home)
        .map_err(|_| anyhow::anyhow!("could not read the local daemon configuration"))?;
    ensure!(
        config.relay_enabled,
        "relay pairing is disabled in config.json; stop the daemon, then run onboard --relay"
    );
    let relay = RelayEndpoint::parse(
        config
            .relay_url
            .as_deref()
            .context("pairing requires a configured Pilsner relay; set relayUrl in config.json and start or restart the daemon")?,
    )
    .map_err(|_| anyhow::anyhow!("invalid configured Pilsner relay"))?;
    let endpoint = pilsner_daemon::read_endpoint(home).map_err(|_| {
        anyhow::anyhow!("start the local daemon with its configured relay before pairing")
    })?;
    let address = endpoint
        .listen
        .parse::<SocketAddr>()
        .map_err(|_| anyhow::anyhow!("invalid local daemon listener"))?;
    ensure!(
        address.ip().is_loopback(),
        "daemon pairing requires a loopback daemon listener"
    );

    let secret = fs::read_to_string(home.join("runtime/local-credential"))
        .map_err(|_| anyhow::anyhow!("local daemon owner credential is unavailable"))?;
    let client = tokio::time::timeout(
        Duration::from_secs(5),
        Client::connect(&format!("ws://{address}/ws"), Auth::Local(secret)),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .context("could not authenticate to the local daemon")?;
    ensure!(
        client.info["serverId"] == endpoint.server_id,
        "local daemon identity changed"
    );
    if options.relay || client.info.get(RELAY_FINGERPRINT).is_some() {
        ensure!(
            live_relay_matches(&client, Some(&relay)).context(
                "could not verify the running relay configuration; update and start the local daemon",
            )?,
            "the running daemon is not using the saved relayUrl; restart the local daemon before pairing"
        );
    }

    let directory = home.join("identities/links");
    ensure!(
        fs::symlink_metadata(directory.join("owner.db")).is_ok_and(|file| file.is_file()),
        "relay identity is unavailable; restart the local daemon with its configured relay"
    );
    let scope = match options.scope {
        Grant::Observe => Scope::Observe,
        Grant::Interact => Scope::Interact,
    };
    let owner = Owner::open(&directory, &endpoint.server_id)
        .map_err(|_| anyhow::anyhow!("could not open the local relay identity"))?;
    let invitation = owner
        .invite(&relay, scope, Duration::from_secs(options.ttl))
        .map_err(|_| anyhow::anyhow!("could not issue a local pairing invitation"))?;
    let body = match output {
        Output::Table if options.qr => terminal_qr(&invitation, std::io::stdout().is_terminal())?,
        Output::Table => invitation,
        Output::Json | Output::Yaml => structured(
            output,
            &json!({
                "invitation": invitation, "scope": scope, "validForSeconds": options.ttl,
            }),
        ),
    };
    writeln!(std::io::stdout().lock(), "{body}")
        .map_err(|_| anyhow::anyhow!("could not write the invitation to standard output"))
}

pub(crate) fn live_relay_matches(
    client: &Client,
    expected: Option<&RelayEndpoint>,
) -> Result<bool> {
    let live = client
        .info
        .get(RELAY_FINGERPRINT)
        .context("the daemon did not report its relay configuration")?;
    ensure!(live.is_null() || live.is_string(), "invalid relay state");
    let expected = expected.map(|url| URL_SAFE_NO_PAD.encode(Sha256::digest(url.to_string())));
    Ok(live.as_str() == expected.as_deref())
}

fn terminal_qr(invitation: &str, terminal: bool) -> Result<String> {
    let code = QrCode::encode_binary(invitation.as_bytes(), QrCodeEcc::Medium)
        .or_else(|_| QrCode::encode_binary(invitation.as_bytes(), QrCodeEcc::Low))
        .map_err(|_| anyhow::anyhow!("invitation too long for a QR code; omit --qr"))?;
    // Two modules per cell preserve square pixels. Out-of-bounds modules
    // are white and supply the scanner's four-module quiet zone.
    let mut result = String::new();
    for y in (-4..code.size() + 4).step_by(2) {
        if y != -4 {
            result.push('\n');
        }
        if terminal {
            result.push_str("\x1b[30;107m");
        }
        for x in -4..code.size() + 4 {
            result.push(match (code.get_module(x, y), code.get_module(x, y + 1)) {
                (true, true) => '\u{2588}',
                (true, false) => '\u{2580}',
                (false, true) => '\u{2584}',
                (false, false) => ' ',
            });
        }
        if terminal {
            result.push_str("\x1b[0m");
        }
    }
    Ok(result)
}
