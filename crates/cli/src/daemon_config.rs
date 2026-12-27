//! Configure the local daemon without initializing its home or starting it.
use crate::output::{Output, RenderedError, structured};
#[cfg(unix)]
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Subcommand)]
pub(super) enum Operation {
    /// Read a persisted setting (or the whole document) with secrets redacted.
    Get { path: Option<String> },
    /// Set a persisted setting. Values are parsed as JSON when possible.
    Set {
        path: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Use the exact text as a string.
        #[arg(long)]
        string: bool,
    },
    /// Remove a persisted setting so the daemon uses its default.
    Unset { path: String },
}

pub(super) async fn execute(
    home: &Path,
    remote: bool,
    op: Operation,
    output: Output,
    quiet: bool,
) -> anyhow::Result<()> {
    let result = if remote {
        Err("Daemon configuration is local only; remove --host or PILSNER_HOST.".into())
    } else if !matches!(&op, Operation::Get { .. })
        && !crate::launch_scope::Scope::from_env().is_ok_and(|scope| !scope.is_bound())
    {
        Err("Edit host settings outside an agent or workspace launch.".into())
    } else {
        local(home, op).await
    };
    let value = result.map_err(|error: Failure| match output {
        Output::Table => anyhow::anyhow!("{}", error.message),
        _ => {
            let mut body = error.saved.unwrap_or_else(|| json!({}));
            body["error"] = json!({"code":error.code, "message":error.message});
            RenderedError(structured(output, &body)).into()
        }
    })?;
    if quiet {
        println!("configuration");
    } else {
        match output {
            Output::Table => println!("{value:#}"),
            _ => println!("{}", structured(output, &value)),
        }
    }
    Ok(())
}

struct Failure {
    code: &'static str,
    message: String,
    saved: Option<Value>,
}

impl Failure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            code: "DAEMON_CONFIG_FAILED",
            message: message.into(),
            saved: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

#[cfg(not(unix))]
async fn local(_: &Path, _: Operation) -> std::result::Result<Value, Failure> {
    Err("Safe local daemon configuration is not available on this platform.".into())
}

#[cfg(unix)]
async fn local(path: &Path, op: Operation) -> std::result::Result<Value, Failure> {
    use pilsner_daemon::config_home::Home;

    let (field, edit) = match op {
        Operation::Get { path } => (path, None),
        Operation::Set {
            path,
            value,
            string,
        } => {
            let parsed = if string {
                Value::String(value)
            } else {
                serde_json::from_str(&value).unwrap_or(Value::String(value))
            };
            (Some(path), Some(Some(parsed)))
        }
        Operation::Unset { path } => (Some(path), Some(None)),
    };
    let parts = field.as_deref().map(path_parts).transpose()?;
    let home = Home::open(path)
        .map_err(|_| "Could not open the selected Pilsner home without following symlinks.")?;
    let read = |home: Option<&Home>| -> std::result::Result<Value, Failure> {
        let bytes = home
            .map(Home::read)
            .transpose()
            .map_err(|_| "Could not safely read config.json.")?
            .flatten();
        let Some(bytes) = bytes else {
            return Ok(json!({}));
        };
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "config.json must contain a valid JSON object.".into())
    };
    let Some(edit) = edit else {
        let config = read(home.as_ref())?;
        let selected = match &parts {
            Some(parts) => parts.iter().try_fold(&config, |at, part| match at {
                Value::Array(values) => part.parse::<usize>().ok().and_then(|i| values.get(i)),
                _ => at.get(part),
            }),
            None => Some(&config),
        };
        let secret_at = parts
            .as_ref()
            .and_then(|parts| parts.iter().position(|key| sensitive(key)));
        let display_path = match (&parts, secret_at) {
            (Some(parts), Some(i)) if i + 1 < parts.len() => {
                Some(format!("{}.[redacted]", parts[..=i].join(".")))
            }
            _ => field,
        };
        return Ok(json!({
            "source": "configured",
            "path": display_path,
            "set": selected.is_some(),
            "value": selected.map(|value| if secret_at.is_some() { json!("[redacted]") } else { redact(value) }),
        }));
    };

    let home = home.ok_or("Create a private Pilsner home (0700) before editing configuration.")?;
    let _lock = home.lock().map_err(|error| {
        Failure::new(format!(
            "Could not lock the selected Pilsner home's configuration: {error}"
        ))
    })?;
    let mut config = read(Some(&home))?;
    let parts = parts.as_deref().expect("set and unset have a path");
    if parts.first() == Some(&"passwordVerifier") {
        return Err("Use daemon set-password to manage the daemon password.".into());
    }
    let changed = modify(&mut config, parts, edit)
        .map_err(|_| "The configuration path must traverse objects.")?;
    if !changed {
        return Ok(
            json!({"action":"unchanged","applied":false,"message":"Configuration unchanged."}),
        );
    }
    let mut bytes =
        serde_json::to_vec_pretty(&config).map_err(|_| "Could not serialize config.json.")?;
    bytes.push(b'\n');
    home.replace(&bytes).map_err(|error| {
        Failure::new(format!(
            "Could not complete the configuration edit: {error}"
        ))
    })?;

    let restart = matches!(
        parts[0],
        "listen" | "allowRemote" | "relayEnabled" | "relayUrl" | "webUi" | "log"
    );
    apply_saved(&home, restart).await
}

#[cfg(unix)]
fn path_parts(path: &str) -> std::result::Result<Vec<&str>, Failure> {
    let parts: Vec<_> = path.split('.').collect();
    if path.len() > 512
        || parts.len() > 32
        || parts.iter().any(|part| {
            part.is_empty()
                || matches!(*part, "__proto__" | "prototype" | "constructor")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
    {
        return Err("Invalid configuration path; use dot-separated field names.".into());
    }
    Ok(parts)
}

#[cfg(unix)]
fn modify(at: &mut Value, parts: &[&str], value: Option<Value>) -> Result<bool> {
    let map = at
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("expected object"))?;
    let (key, tail) = parts.split_first().expect("nonempty path");
    if tail.is_empty() {
        return Ok(match value {
            Some(value) if map.get(*key) == Some(&value) => false,
            Some(value) => {
                map.insert((*key).into(), value);
                true
            }
            None => map.remove(*key).is_some(),
        });
    }
    let child = if let Some(child) = map.get_mut(*key) {
        child
    } else if value.is_some() {
        map.entry(*key).or_insert_with(|| json!({}))
    } else {
        return Ok(false);
    };
    modify(child, tail, value)
}

#[cfg(unix)]
fn sensitive(key: &str) -> bool {
    let normalized: String = key
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    matches!(
        normalized.as_str(),
        "auth" | "env" | "args" | "probeargs" | "giteawrite" | "tealogins" | "relayurl"
    ) || [
        "password",
        "apikey",
        "privatekey",
        "accesskey",
        "token",
        "secret",
        "authorization",
        "credential",
    ]
    .iter()
    .any(|word| normalized.contains(word))
}

#[cfg(unix)]
fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        if sensitive(key) {
                            json!("[redacted]")
                        } else {
                            redact(value)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.iter().map(redact).collect()),
        _ => value.clone(),
    }
}

#[cfg(unix)]
async fn apply_saved(
    home: &pilsner_daemon::config_home::Home,
    restart: bool,
) -> std::result::Result<Value, Failure> {
    let failed = || Failure {
        code: "CONFIG_SAVED_RELOAD_FAILED",
        message: "Saved, but could not verify reload. Check daemon status and retry reload.".into(),
        saved: Some(json!({"action":"saved","applied":false,"status":"reload_failed"})),
    };
    let runtime = home.runtime().map_err(|_| failed())?;
    let runtime = match runtime {
        Some(runtime) if runtime.is_owned().map_err(|_| failed())? => runtime,
        _ => {
            return Ok(json!({
                "action":"saved","applied":false,"status":"offline",
                "message":"Saved; start the daemon to apply the configuration."
            }));
        }
    };
    if restart {
        return Ok(json!({
            "action":"saved","applied":false,"status":"restart_required","restartRequired":true,
            "message":"Saved; restart the daemon to apply this setting."
        }));
    }
    reload(&runtime, false).await.map_err(|_| failed())?;
    Ok(json!({
        "action":"saved","applied":true,"status":"applied","reloaded":true,
        "message":"Saved and reloaded."
    }))
}

#[cfg(unix)]
pub(super) async fn reload(
    runtime: &pilsner_daemon::config_home::Runtime,
    details: bool,
) -> anyhow::Result<Value> {
    verified_config_request(runtime, Some(details)).await
}

#[cfg(unix)]
pub(super) async fn launch_password_active(
    runtime: &pilsner_daemon::config_home::Runtime,
) -> anyhow::Result<bool> {
    Ok(verified_config_request(runtime, None).await? == true)
}

#[cfg(unix)]
async fn verified_config_request(
    runtime: &pilsner_daemon::config_home::Runtime,
    reload_details: Option<bool>,
) -> anyhow::Result<Value> {
    use anyhow::{Context, ensure};
    use pilsner_client::{Auth, Client};
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::time::Duration;
    use tokio::time::timeout;

    let endpoint = runtime
        .endpoint()?
        .context("daemon endpoint is not ready")?;
    let mut socket: SocketAddr = endpoint.listen.parse()?;
    if socket.ip().is_unspecified() {
        socket.set_ip(if socket.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    ensure!(
        socket.ip().is_loopback() && socket.port() != 0,
        "expected a loopback endpoint"
    );
    ensure!(
        endpoint.pid != 0 && !endpoint.server_id.is_empty(),
        "missing daemon identity"
    );
    let token = runtime.credential()?;
    ensure!(!token.is_empty(), "missing local credential");

    let report = timeout(Duration::from_millis(1500), async {
        let mut client = Client::connect(&format!("ws://{socket}/ws"), Auth::Local(token)).await?;
        let result = async {
            ensure!(
                client.info["serverId"] == endpoint.server_id,
                "daemon identity changed"
            );
            let status = client.request("status", json!({})).await?;
            ensure!(
                status["status"] == "running"
                    && status["pid"] == endpoint.pid
                    && status["serverId"] == endpoint.server_id,
                "unexpected daemon status"
            );
            let Some(details) = reload_details else {
                return Ok(json!(client.info["passwordManagedByEnv"] == true));
            };
            let args = if details {
                json!({"details":true})
            } else {
                json!({})
            };
            let reply = client.request("reload", args).await?;
            ensure!(reply["reloaded"] == true, "daemon did not confirm reload");
            Ok(reply)
        }
        .await;
        let _ = client.close().await;
        result
    })
    .await??;
    ensure!(
        runtime.is_owned()?
            && runtime.endpoint()?.is_some_and(|current| {
                current.pid == endpoint.pid
                    && current.server_id == endpoint.server_id
                    && current.listen == endpoint.listen
            }),
        "daemon changed during reload"
    );
    Ok(report)
}
