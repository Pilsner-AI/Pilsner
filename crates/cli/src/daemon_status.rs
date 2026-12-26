//! Observe the selected daemon without initializing its home or starting work.
use crate::output::{Output, RenderedError, structured};
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::{Auth, Client, ConnectionError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    io::{ErrorKind, Read},
    net::SocketAddr,
    path::Path,
    time::Duration,
};
use tokio::time::timeout;

const PROBE: Duration = Duration::from_millis(1_500);
const CONFIG_BYTES: u64 = 1024 * 1024;
const RUNTIME_BYTES: u64 = 8192;

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let status = match host {
        None => local(home).await,
        Some(host) => remote(home, host).await,
    }
    .map_err(|error| {
        if matches!(output, Output::Table) {
            error
        } else {
            let code = error
                .downcast_ref::<Failure>()
                .map_or("DAEMON_STATUS_FAILED", |e| e.code);
            RenderedError(structured(
                output,
                &json!({"error":{"code":code,"message":error.to_string()}}),
            ))
            .into()
        }
    })?;
    if quiet {
        println!("daemon");
    } else if matches!(output, Output::Table) {
        for (field, value) in status.as_object().expect("status object") {
            if let Some(text) = value.as_str() {
                println!("{field}: {}", text.escape_debug());
            } else {
                println!("{field}: {value}");
            }
        }
    } else {
        println!("{}", structured(output, &status));
    }
    Ok(())
}

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: &'static str,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for Failure {}

fn failure(code: &'static str, message: &'static str) -> anyhow::Error {
    Failure { code, message }.into()
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Endpoint {
    listen: SocketAddr,
    pid: u32,
    server_id: String,
    #[serde(default)]
    log_path: Option<std::path::PathBuf>,
}

fn file(path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(meta.is_file() && meta.len() <= max, "invalid status file"),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "oversized status file");
    Ok(Some(bytes))
}

fn read_json<T: DeserializeOwned>(path: &Path, max: u64) -> Result<Option<T>> {
    file(path, max)?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()
        .map_err(Into::into)
}

fn endpoint(home: &Path) -> Result<Option<Endpoint>> {
    let loaded: Option<Endpoint> = read_json(&home.join("runtime/endpoint.json"), RUNTIME_BYTES)?;
    if let Some(record) = &loaded {
        ensure!(
            record.pid != 0 && record.listen.port() != 0 && identifier(&record.server_id),
            "invalid endpoint record"
        );
    }
    Ok(loaded)
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

fn is_owned(home: &Path) -> Result<bool> {
    // An unlocked file can be left behind by a stopped daemon. Do not infer
    // ownership from a PID, whose process may have been replaced.
    let path = home.join("runtime/host.lock");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    ensure!(metadata.is_file(), "invalid daemon lock file");
    match File::open(path)?.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn configured_listen(config: Option<&Value>) -> Option<SocketAddr> {
    match config.and_then(|value| value.get("listen")) {
        Some(value) => value.as_str()?.parse().ok(),
        None => pilsner_daemon::DEFAULT_LISTEN.parse().ok(),
    }
}

async fn local(home: &Path) -> Result<Value> {
    let owned = is_owned(home).map_err(|_| {
        failure(
            "LOCAL_STATUS_UNAVAILABLE",
            "Could not read the selected home's daemon lock.",
        )
    })?;
    let config = read_json::<Value>(&home.join("config.json"), CONFIG_BYTES);
    let stored = config.as_ref().ok().and_then(Option::as_ref);
    let log = stored.and_then(|value| value.get("log")).cloned();
    let configured_log_path = pilsner_daemon::Config::configured_log_path(home, log)
        .unwrap_or_else(|_| Some(home.join(pilsner_daemon::DEFAULT_LOG_PATH)));
    let mut view = json!({
        "home":home,"pid":null,"startedAt":null,"listen":null,"hostname":null,
        "configuredListen":config.is_ok().then(|| configured_listen(stored)).flatten(),"desktopManaged":false,
        "logPath":configured_log_path,
        "localDaemon":if owned {"not_ready"} else {"stopped"},"connectedDaemon":"not_probed",
    });
    if !owned {
        if endpoint(home).ok().flatten().is_some() {
            view["note"] =
                json!("A stale endpoint was left by a previous daemon. Use pilsner daemon start.");
        }
        return Ok(view);
    }
    let record = match endpoint(home) {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(view),
        Err(_) => {
            view["note"] =
                json!("The daemon lock is held, but its endpoint record is not readable.");
            return Ok(view);
        }
    };
    view["logPath"] = json!(record.log_path);
    view["pid"] = json!(record.pid);
    view["listen"] = json!(record.listen);
    view["serverId"] = json!(record.server_id);
    view["localDaemon"] = json!("running");

    match local_probe(home, &record).await {
        Ok(live) => {
            view.as_object_mut().expect("status object").extend(live);
        }
        Err(error) => {
            let (state, note) = connection_note(&error);
            view["connectedDaemon"] = json!(state);
            view["note"] = json!(note);
        }
    }
    if !is_owned(home).unwrap_or(false) || endpoint(home).ok().flatten().as_ref() != Some(&record) {
        bail!(failure(
            "DAEMON_REPLACED",
            "The daemon or its published endpoint changed while checking status. Try again."
        ));
    }
    Ok(view)
}

async fn local_probe(home: &Path, record: &Endpoint) -> Result<serde_json::Map<String, Value>> {
    let mut listen = record.listen;
    if listen.ip().is_unspecified() {
        listen.set_ip(if listen.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    ensure!(
        listen.ip().is_loopback(),
        "local status requires a loopback endpoint"
    );
    let token = file(&home.join("runtime/local-credential"), RUNTIME_BYTES)
        .ok()
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            failure(
                "AUTH_REQUIRED",
                "The local daemon credential is unavailable.",
            )
        })?;
    let client = timeout(
        PROBE,
        Client::connect(&format!("ws://{listen}/ws"), Auth::Local(token)),
    )
    .await
    .context("local daemon connection timed out")??;
    authenticated(client, Some(record)).await
}

async fn remote(home: &Path, host: &str) -> Result<Value> {
    let ssh = host.starts_with("ssh://");
    if !ssh && std::env::var_os("PILSNER_PASSWORD").is_none() {
        return Err(failure(
            "AUTH_REQUIRED",
            "Set PILSNER_PASSWORD to check a direct remote daemon.",
        ));
    }
    let connection = if ssh {
        // The SSH connector owns its deadline and explicitly reaps failed children.
        crate::connect(home, Some(host)).await
    } else {
        timeout(PROBE, crate::connect(home, Some(host)))
            .await
            .context("daemon connection timed out")
            .and_then(|result| result)
    };
    let client = connection.map_err(|error| {
        let (state, note) = connection_note(&error);
        let code = match state {
            "auth_required" => "AUTH_REQUIRED",
            "auth_failed" => "AUTH_FAILED",
            _ => "DAEMON_UNREACHABLE",
        };
        failure(code, note)
    })?;
    let mut live = authenticated(client, None).await.map_err(|_| {
        failure(
            "DAEMON_STATUS_UNAVAILABLE",
            "Connected to the daemon, but authenticated status details were unavailable.",
        )
    })?;
    live.insert(
        "host".into(),
        json!(if ssh {
            "SSH endpoint"
        } else {
            "Remote endpoint"
        }),
    );
    Ok(Value::Object(live))
}

async fn authenticated(
    mut client: Client,
    expected: Option<&Endpoint>,
) -> Result<serde_json::Map<String, Value>> {
    let result = async {
        let id = client.info["serverId"]
            .as_str()
            .filter(|id| identifier(id))
            .context("invalid server identity")?;
        let id = id.to_owned();
        ensure!(
            expected.is_none_or(|ep| ep.server_id == id),
            "unexpected daemon identity"
        );
        let status = timeout(PROBE, client.request("status", json!({}))).await??;
        let pid = status["pid"]
            .as_u64()
            .filter(|pid| (1..=u64::from(u32::MAX)).contains(pid));
        ensure!(
            status["status"] == "running"
                && status["serverId"] == id
                && expected.is_none_or(|ep| pid == Some(u64::from(ep.pid))),
            "unexpected daemon status"
        );
        let version = status["version"]
            .as_str()
            .filter(|version| identifier(version));
        Ok(json!({"connectedDaemon":"reachable","serverId":id,
                  "daemonVersion":version,"workerPid":pid})
        .as_object()
        .expect("status object")
        .clone())
    }
    .await;
    let _ = client.close().await;
    result
}

fn connection_note(error: &anyhow::Error) -> (&'static str, &'static str) {
    if error
        .downcast_ref::<Failure>()
        .is_some_and(|error| error.code == "AUTH_REQUIRED")
    {
        return (
            "auth_required",
            "The local daemon credential is unavailable.",
        );
    }
    match error.downcast_ref::<ConnectionError>() {
        Some(ConnectionError::Rejected { reason, .. }) if reason == "password_required" => {
            ("auth_required", "The daemon requires authentication.")
        }
        Some(ConnectionError::Authentication) => {
            ("auth_failed", "The daemon refused authentication.")
        }
        Some(ConnectionError::Rejected { reason, .. }) if reason == "incorrect_password" => {
            ("auth_failed", "The daemon refused authentication.")
        }
        Some(ConnectionError::InvalidEndpoint) => {
            ("unreachable", "Supply a valid WebSocket or SSH endpoint.")
        }
        _ => (
            "unreachable",
            "Could not verify the selected daemon. Check the endpoint and daemon logs.",
        ),
    }
}
