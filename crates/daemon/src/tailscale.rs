//! Direct tailnet transport. This never runs a command that changes Tailscale state.
use crate::{Host, access, wire::session_frame};
use anyhow::{Context, Result, ensure};
use axum::{Extension, Router, routing::get};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::TcpListener,
    process::Command,
    sync::{Mutex, watch},
    time::{Instant, timeout},
};

pub(crate) const REQUEST: &str = "daemon.tailscale.set.request";
const RESPONSE: &str = "daemon.tailscale.set.response";
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_OUTPUT: u64 = 128 * 1024;
const FRESH: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct Ingress(watch::Receiver<()>, uuid::Uuid);

impl Ingress {
    pub(crate) fn active(&self) -> bool {
        matches!(self.0.has_changed(), Ok(false))
    }

    pub(crate) fn generation(&self) -> uuid::Uuid {
        self.1
    }

    pub(crate) async fn closed(&mut self) {
        let _ = self.0.changed().await;
    }
}

struct Active {
    generation: uuid::Uuid,
    address: SocketAddr,
    stop: watch::Sender<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.stop.send_replace(());
    }
}

struct State {
    desired: bool,
    last: Option<Instant>,
    ip: Option<IpAddr>,
    active: Option<Active>,
}

pub(crate) struct Controller {
    state: Mutex<State>,
    executable: PathBuf,
    #[cfg(test)]
    test_loopback: bool,
}

impl Controller {
    pub(crate) fn new(home: &Path) -> Self {
        #[cfg(unix)]
        let desired = crate::config_home::Home::open(home)
            .and_then(|h| h.map(|h| h.tailscale_enabled()).transpose())
            .is_ok_and(|value| value == Some(true));
        #[cfg(not(unix))]
        let desired = {
            let _ = home;
            false
        };
        Self {
            state: Mutex::new(State {
                desired,
                last: None,
                ip: None,
                active: None,
            }),
            executable: "tailscale".into(),
            #[cfg(test)]
            test_loopback: false,
        }
    }

    async fn discover(&self) -> Option<IpAddr> {
        let mut child = Command::new(&self.executable)
            .args(["status", "--json", "--peers=false"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let bytes = timeout(PROBE_TIMEOUT, async {
            let mut bytes = Vec::new();
            stdout
                .take(MAX_OUTPUT + 1)
                .read_to_end(&mut bytes)
                .await
                .ok()?;
            if bytes.len() as u64 > MAX_OUTPUT || !child.wait().await.ok()?.success() {
                return None;
            }
            Some(bytes)
        })
        .await
        .ok()??;
        let data: Value = serde_json::from_slice(&bytes).ok()?;
        if data["BackendState"] != "Running" {
            return None;
        }
        data["Self"]["TailscaleIPs"]
            .as_array()?
            .iter()
            .take(16)
            .filter_map(|ip| ip.as_str()?.parse::<IpAddr>().ok())
            .filter(|ip| {
                #[cfg(test)]
                if self.test_loopback && *ip == IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2)) {
                    return true;
                }
                tailnet_ip(*ip)
            })
            .min_by_key(|ip| ip.is_ipv6())
    }

    async fn refresh(&self, host: &Arc<Host>, state: &mut State) {
        if state.last.is_none_or(|last| last.elapsed() >= FRESH) {
            state.ip = self.discover().await;
            state.last = Some(Instant::now());
        }
        if !state.desired
            || *host.stop.borrow()
            || !host.listen.ip().is_loopback()
            || !host.config.read().await.password_configured()
        {
            state.active.take();
            return;
        }
        let address = state.ip.map(|ip| SocketAddr::new(ip, host.listen.port()));
        if state
            .active
            .as_ref()
            .is_some_and(|active| Some(active.address) != address)
        {
            state.active.take();
        }
        if state.active.is_none()
            && let Some(address) = address
        {
            state.active = bind(host, address).await.ok();
        }
    }

    pub(crate) async fn active_push_generation(&self) -> Option<uuid::Uuid> {
        self.state
            .lock()
            .await
            .active
            .as_ref()
            .map(|route| route.generation)
    }

    pub(crate) async fn status(&self, host: &Arc<Host>, remote: bool) -> (Value, Value) {
        let mut state = self.state.lock().await;
        self.refresh(host, &mut state).await;
        state.describe(host.listen, remote)
    }

    async fn change(
        &self,
        host: &Arc<Host>,
        enabled: bool,
        confirmed: bool,
        remote: bool,
    ) -> Result<(bool, Value, Value, Option<Active>)> {
        let mut state = self.state.lock().await;
        ensure!(!*host.stop.borrow() && host.listen.ip().is_loopback());
        if remote && !enabled && !confirmed && state.active.is_some() {
            let (tailscale, extras) = state.describe(host.listen, true);
            return Ok((true, tailscale, extras, None));
        }
        if enabled {
            ensure!(
                host.config.read().await.password_configured(),
                "Set a daemon password before enabling Tailscale."
            );
            self.refresh(host, &mut state).await;
            ensure!(state.ip.is_some(), "Tailscale is not running on this host.");
        }
        if state.desired != enabled {
            let home = host.home.clone();
            tokio::task::spawn_blocking(move || persist(&home, enabled)).await??;
            state.desired = enabled;
        }
        let retiring = if enabled {
            self.refresh(host, &mut state).await;
            None
        } else {
            state.active.take()
        };
        let (tailscale, extras) = state.describe(host.listen, remote);
        Ok((false, tailscale, extras, retiring))
    }

    pub(crate) async fn monitor(host: Arc<Host>) {
        let mut stop = host.stop.subscribe();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = async { let _ = stop.wait_for(|stop| *stop).await; } => break,
                _ = tick.tick() => {
                    let mut state = host.tailscale.state.lock().await;
                    if state.desired { host.tailscale.refresh(&host, &mut state).await; }
                }
            }
        }
        host.tailscale.state.lock().await.active.take();
    }
}

fn persist(home: &Path, enabled: bool) -> Result<()> {
    #[cfg(unix)]
    return crate::config_home::Home::open(home)?
        .context("missing host")?
        .set_tailscale_enabled(enabled);
    #[cfg(not(unix))]
    {
        let _ = (home, enabled);
        anyhow::bail!("Tailscale management is unavailable");
    }
}

impl State {
    fn describe(&self, main: SocketAddr, remote: bool) -> (Value, Value) {
        let current = self.active.as_ref().map(|active| active.address);
        let pending = self.ip.map(|ip| SocketAddr::new(ip, main.port()));
        let locked = !main.ip().is_loopback();
        let main_tailnet =
            pending.filter(|addr| locked && (main.ip().is_unspecified() || main.ip() == addr.ip()));
        let address = main_tailnet
            .or(current)
            .or_else(|| (self.desired && !locked).then_some(pending).flatten());
        let state = if current.is_some() || main_tailnet.is_some() {
            "on"
        } else if self.desired && !locked {
            "waiting"
        } else if self.ip.is_some() {
            "off"
        } else {
            "unavailable"
        };
        let mut status = json!({
            "ip":self.ip.map(|ip| ip.to_string()), "address":address.map(|addr| addr.to_string()), "state":state,
            "disconnectsCurrentConnection":remote && current.is_some(),
        });
        if locked {
            status["lockedBy"] = json!("main");
        }
        let extras = if !locked && let Some(addr) = address {
            json!([{"address":addr.to_string(),"state":if current.is_some() { "listening" } else { "waiting" }}])
        } else {
            json!([])
        };
        (status, extras)
    }
}

fn tailnet_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn publish_listener(host: &Arc<Host>, address: SocketAddr, socket: TcpListener) -> Active {
    let (stop, mut stopped) = watch::channel(());
    let generation = uuid::Uuid::new_v4();
    let router = Router::new()
        .route("/ws", get(crate::upgrade))
        .route(
            "/healthz",
            get(|| async { axum::Json(json!({"status":"ok"})) }),
        )
        .layer(Extension(Ingress(stop.subscribe(), generation)))
        .with_state(host.clone())
        .layer(axum::middleware::from_fn_with_state(
            host.clone(),
            crate::hostnames::check,
        ));
    tokio::spawn(async move {
        let _ = axum::serve(socket, router)
            .with_graceful_shutdown(async move {
                let _ = stopped.changed().await;
            })
            .await;
    });
    Active {
        address,
        stop,
        generation,
    }
}

// Erase the listener future type: its router serves sessions which can re-enter refresh.
fn bind(
    host: &Arc<Host>,
    address: SocketAddr,
) -> std::pin::Pin<Box<dyn Future<Output = Result<Active>> + Send + '_>> {
    Box::pin(async move {
        let socket = TcpListener::bind(address).await?;
        Ok(publish_listener(host, address, socket))
    })
}

pub(crate) struct Reply {
    pub(crate) frame: Value,
    // Dropping it only after the response is flushed closes the current tailnet connection.
    _retiring: Option<Active>,
}

pub(crate) async fn reply(
    host: &Arc<Host>,
    actor: &access::Principal,
    owner: bool,
    remote: bool,
    request: &Value,
) -> Reply {
    let id = request["requestId"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .unwrap_or_default();
    let request_error = |message: &str| Reply {
        frame: session_frame(
            "rpc_error",
            json!({
                "requestId":id,"requestType":REQUEST,"code":"tailscale_unavailable","error":message,
            }),
        ),
        _retiring: None,
    };
    let Some(enabled) = request["enabled"].as_bool() else {
        return request_error("Invalid Tailscale request.");
    };
    if id.is_empty()
        || request.get("confirmed").is_some_and(|v| !v.is_boolean())
        || !(owner && actor.origin == access::Origin::Local
            || remote && !enabled && actor.origin == access::Origin::Password)
        || actor.session.is_some()
        || !cfg!(unix)
        || actor
            .check(host.policy.as_ref(), "connect", &Value::Null)
            .is_err()
        || actor
            .check(host.policy.as_ref(), REQUEST, &json!({"enabled":enabled}))
            .is_err()
    {
        return request_error("Tailscale management is unavailable for this connection.");
    }
    match host
        .tailscale
        .change(host, enabled, request["confirmed"] == true, remote)
        .await
    {
        Ok((confirmation, tailscale, listeners, retiring)) => Reply {
            frame: session_frame(
                RESPONSE,
                json!({
                    "requestId":id,"confirmationRequired":confirmation,"tailscale":tailscale,"extraListeners":listeners,
                }),
            ),
            _retiring: retiring,
        },
        Err(error) => {
            let text = error.to_string();
            request_error(match text.as_str() {
                "Set a daemon password before enabling Tailscale." => {
                    "Set a daemon password before enabling Tailscale."
                }
                "Tailscale is not running on this host." => {
                    "Tailscale is not running on this host."
                }
                _ => "Could not change the Tailscale listener.",
            })
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pilsner_client::{Auth, Client};
    use std::{fs, os::unix::fs::PermissionsExt};

    async fn request(client: &mut Client, mut message: Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        message["requestId"] = json!(id);
        client.send_session(message).await?;
        // CI runners can be heavily loaded while the daemon starts and rotates
        // its listeners; keep the fixture bounded without making it flaky.
        timeout(Duration::from_secs(15), async {
            loop {
                let frame = client.recv().await?;
                if frame["message"]["payload"]["requestId"] == id {
                    return Ok::<Value, anyhow::Error>(frame["message"].clone());
                }
            }
        })
        .await
        .context("tailscale RPC response")?
    }

    async fn launch(
        home: &Path,
        executable: &Path,
    ) -> Result<(
        crate::Endpoint,
        tokio::task::JoinHandle<Result<Option<(crate::Endpoint, crate::RestartPlan)>>>,
    )> {
        let mut controller = Controller::new(home);
        controller.executable = executable.to_owned();
        controller.test_loopback = true;
        let mut task = tokio::spawn(crate::serve_inner(
            home.to_owned(),
            Some("127.0.0.1:0".into()),
            None,
            Arc::new(access::Community),
            None,
            Some(controller),
            None,
        ));
        let endpoint = timeout(Duration::from_secs(20), async {
            loop {
                if let Ok(ep) = crate::read_endpoint(home) {
                    break Ok(ep);
                }
                tokio::select! {
                    result = &mut task => {
                        let _ = result??;
                        anyhow::bail!("daemon exited before publishing endpoint");
                    }
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
            }
        })
        .await
        .context("tailscale daemon startup")??;
        Ok((endpoint, task))
    }

    #[tokio::test]
    async fn synthetic_tailnet_preserves_password_authority_and_primary_listener() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = &temp.path().join("host");
        crate::init_home(home)?;
        let fixture = home.join("tailscale-fixture");
        fs::write(
            &fixture,
            "#!/bin/sh\n[ \"$*\" = 'status --json --peers=false' ] || exit 2\ncat \"${0%/*}/status.json\"\n",
        )?;
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700))?;
        let running = json!({"BackendState":"Running","Self":{"TailscaleIPs":["127.0.0.2"],"HostName":"fixture-private-name"}});
        fs::write(home.join("status.json"), b"{\"BackendState\":\"Stopped\"}")?;
        let password = "synthetic-tailscale-fixture-password";
        let secret = home.join("fixture-password");
        fs::write(&secret, password)?;
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600))?;
        fs::write(
            home.join("config.json"),
            serde_json::to_vec(&json!({"passwordFile":secret}))?,
        )?;

        let (endpoint, host) = launch(home, &fixture).await?;
        let token = fs::read_to_string(home.join("runtime/local-credential"))?;
        let primary = format!("ws://{}/ws", endpoint.listen);
        let mut owner = Client::connect(&primary, Auth::Local(token.clone())).await?;
        assert_eq!(owner.info["features"]["tailscale"], true);
        let describe = json!({"type":"daemon.get_status.request","includeProviders":false});
        let denied = request(&mut owner, json!({"type":REQUEST,"enabled":true})).await?;
        assert_eq!(denied["type"], "rpc_error");
        assert_eq!(
            request(&mut owner, describe.clone()).await?["payload"]["tailscale"]["state"],
            "unavailable"
        );

        fs::write(home.join("status.json"), serde_json::to_vec(&running)?)?;
        tokio::time::sleep(FRESH).await;
        let status = request(&mut owner, describe.clone()).await?;
        assert_eq!(status["payload"]["tailscale"]["state"], "off");
        assert!(!status.to_string().contains("fixture-private-name"));
        assert_eq!(
            request(&mut owner, json!({"type":REQUEST,"enabled":true})).await?["payload"]["tailscale"]
                ["state"],
            "on"
        );
        assert!(
            crate::config_home::Home::open(home)?
                .unwrap()
                .tailscale_enabled()?
        );

        let port = endpoint.listen.parse::<SocketAddr>()?.port();
        let secondary = format!("ws://127.0.0.2:{port}/ws");
        assert!(
            Client::connect(&secondary, Auth::Local(token))
                .await
                .is_err()
        );
        let mut remote = Client::connect(&secondary, Auth::Password(password.into())).await?;
        assert_eq!(remote.info["serverId"], endpoint.server_id);
        assert_eq!(remote.info["features"]["tailscale"], true);
        assert_ne!(remote.info["features"]["pilsnerPairingInvitations"], true);
        assert_eq!(
            request(&mut remote, describe.clone()).await?["payload"]["tailscale"]["disconnectsCurrentConnection"],
            true
        );
        assert_eq!(
            request(&mut remote, json!({"type":"daemon.clients.list.request"})).await?["type"],
            "rpc_error"
        );
        assert!(remote.request("daemon.stop", json!({})).await.is_err());
        let denied = request(
            &mut remote,
            json!({"type":REQUEST,"enabled":true,"confirmed":true}),
        )
        .await?;
        assert_eq!(denied["type"], "rpc_error");
        let first = request(&mut remote, json!({"type":REQUEST,"enabled":false})).await?;
        assert_eq!(first["payload"]["confirmationRequired"], true);
        assert_eq!(first["payload"]["tailscale"]["state"], "on");
        let confirmed = request(
            &mut remote,
            json!({"type":REQUEST,"enabled":false,"confirmed":true}),
        )
        .await?;
        assert_eq!(confirmed["payload"]["tailscale"]["state"], "off");
        timeout(Duration::from_secs(5), async {
            while remote.recv().await.is_ok() {}
        })
        .await?;
        assert!(
            Client::connect(&secondary, Auth::Password(password.into()))
                .await
                .is_err()
        );
        assert_eq!(
            request(&mut owner, describe).await?["payload"]["tailscale"]["state"],
            "off"
        );
        assert!(
            !crate::config_home::Home::open(home)?
                .unwrap()
                .tailscale_enabled()?
        );

        owner.request("daemon.stop", json!({})).await?;
        let _ = owner.close().await;
        // The fixture exercises listener replacement and a full graceful
        // shutdown; a loaded self-hosted runner may need several scheduler
        // quanta to drain every monitor after the stop receipt.
        timeout(Duration::from_secs(60), host)
            .await
            .context("tailscale daemon graceful shutdown")???;
        Ok(())
    }
}
