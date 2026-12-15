//! First-party, foreground-only tunnel lifecycles for trusted workspaces.
mod process;

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::OpenOptions,
    io::{ErrorKind, Read},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::{Mutex, watch};

const CONFIG_BYTES: u64 = 64 * 1024;
const STARTUP: Duration = Duration::from_secs(25);
const FUNNEL_PORTS: [u16; 3] = [443, 8443, 10000];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    Cloudflared,
    TailscaleFunnel,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInfo {
    pub id: String,
    pub provider: Provider,
    pub local_port: u16,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    Ephemeral,
    Stable,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TunnelStatus {
    Connecting,
    Ready { url: String, stability: Stability },
    Closed,
    Error { message: String },
}

impl TunnelStatus {
    fn terminal(&self) -> bool {
        matches!(self, Self::Closed | Self::Error { .. })
    }
}

#[derive(Debug, Error)]
pub enum TunnelError {
    #[error("Tunnel configuration must be a supported, regular file at data/tunnel-profiles.json.")]
    Config,
    #[error("Tunnels are disabled or this workspace is not approved for this profile.")]
    Denied,
    #[error("This tunnel profile is already in use.")]
    Busy,
    #[error("Starting tunnels requires a Linux host.")]
    Platform,
    #[error("{0}")]
    Lifecycle(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    profiles: Vec<Profile>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Profile {
    id: String,
    provider: Provider,
    binary: PathBuf,
    workspace_ids: HashSet<String>,
    local_host: IpAddr,
    local_port: u16,
}

impl Profile {
    fn target(&self) -> String {
        format!(
            "http://{}",
            std::net::SocketAddr::new(self.local_host, self.local_port)
        )
    }
}

struct Session {
    workspace: String,
    stop: watch::Sender<bool>,
    state: watch::Receiver<TunnelStatus>,
}

#[derive(Default)]
struct Ports(StdMutex<[bool; 3]>);

struct PortLease(Arc<Ports>, usize);

impl Drop for PortLease {
    fn drop(&mut self) {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner())[self.1] = false;
    }
}

impl Ports {
    fn take(self: &Arc<Self>, occupied: &HashSet<u16>) -> Result<(u16, PortLease), TunnelError> {
        let mut leased = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some((i, port)) = FUNNEL_PORTS
            .into_iter()
            .enumerate()
            .find(|(i, port)| !leased[*i] && !occupied.contains(port))
        else {
            return Err(failure("No Tailscale Funnel HTTPS port is available."));
        };
        leased[i] = true;
        Ok((port, PortLease(self.clone(), i)))
    }
}

#[derive(Default)]
pub struct TunnelManager {
    profiles: BTreeMap<String, Profile>,
    sessions: Mutex<BTreeMap<String, Session>>,
    ports: Arc<Ports>,
    allocation: Arc<Mutex<()>>,
}

impl TunnelManager {
    pub fn load(home: &Path) -> Result<Self, TunnelError> {
        let path = home.join("data/tunnel-profiles.json");
        if let Ok(meta) = path.symlink_metadata()
            && !meta.is_file()
        {
            return Err(TunnelError::Config);
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(TunnelError::Config),
        };
        let meta = file.metadata().map_err(|_| TunnelError::Config)?;
        if !meta.is_file() || meta.len() > CONFIG_BYTES {
            return Err(TunnelError::Config);
        }
        let mut bytes = Vec::new();
        file.take(CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| TunnelError::Config)?;
        if bytes.len() as u64 > CONFIG_BYTES {
            return Err(TunnelError::Config);
        }
        let config: Config = serde_json::from_slice(&bytes).map_err(|_| TunnelError::Config)?;
        if config.version != 1 || config.profiles.len() > 16 {
            return Err(TunnelError::Config);
        }
        if !config.enabled {
            return Ok(Self::default());
        }
        let mut profiles = BTreeMap::new();
        for p in config.profiles {
            if !valid_key(&p.id)
                || !p.binary.is_absolute()
                || p.workspace_ids.is_empty()
                || p.workspace_ids.len() > 64
                || !p.workspace_ids.iter().all(|id| valid_key(id))
                || !p.local_host.is_loopback()
                || p.local_port == 0
                || profiles.contains_key(&p.id)
            {
                return Err(TunnelError::Config);
            }
            profiles.insert(p.id.clone(), p);
        }
        Ok(Self {
            profiles,
            ..Self::default()
        })
    }

    pub fn list(&self, workspace_id: &str, trusted: bool) -> Vec<ProfileInfo> {
        if !trusted {
            return Vec::new();
        }
        self.profiles
            .values()
            .filter(|p| p.workspace_ids.contains(workspace_id))
            .map(|p| ProfileInfo {
                id: p.id.clone(),
                provider: p.provider,
                local_port: p.local_port,
            })
            .collect()
    }

    pub async fn open(
        &self,
        workspace_id: &str,
        trusted: bool,
        profile_id: &str,
    ) -> Result<TunnelStatus, TunnelError> {
        let profile = self
            .profiles
            .get(profile_id)
            .filter(|p| trusted && p.workspace_ids.contains(workspace_id))
            .ok_or(TunnelError::Denied)?
            .clone();
        if !cfg!(target_os = "linux") {
            return Err(TunnelError::Platform);
        }
        let (stop, stop_rx) = watch::channel(false);
        let (status, mut state) = watch::channel(TunnelStatus::Connecting);
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(existing) = sessions.get(profile_id)
                && !existing.state.borrow().terminal()
            {
                return Err(TunnelError::Busy);
            }
            sessions.insert(
                profile_id.into(),
                Session {
                    workspace: workspace_id.into(),
                    stop: stop.clone(),
                    state: state.clone(),
                },
            );
        }
        let mut pending = PendingOpen(Some(stop));
        let ports = self.ports.clone();
        let allocation = self.allocation.clone();
        tokio::spawn(async move {
            let result = process::run(profile, ports, allocation, stop_rx, &status).await;
            status.send_replace(match result {
                Ok(()) => TunnelStatus::Closed,
                Err(error) => TunnelStatus::Error {
                    message: error.to_string(),
                },
            });
        });
        loop {
            let current = state.borrow_and_update().clone();
            match current {
                TunnelStatus::Connecting => {}
                TunnelStatus::Ready { .. } => {
                    pending.0 = None;
                    return Ok(current);
                }
                TunnelStatus::Closed => return Err(failure("Tunnel was closed during startup.")),
                TunnelStatus::Error { message } => return Err(failure(&message)),
            }
            state
                .changed()
                .await
                .map_err(|_| failure("Tunnel process stopped reporting status."))?;
        }
    }

    pub async fn status(&self, workspace_id: &str, profile_id: &str) -> Option<TunnelStatus> {
        let sessions = self.sessions.lock().await;
        let session = sessions
            .get(profile_id)
            .filter(|s| s.workspace == workspace_id)?;
        Some(session.state.borrow().clone())
    }

    pub async fn close(&self, workspace_id: &str, profile_id: &str) -> Result<(), TunnelError> {
        let state = {
            let sessions = self.sessions.lock().await;
            let session = sessions
                .get(profile_id)
                .filter(|s| s.workspace == workspace_id)
                .ok_or(TunnelError::Denied)?;
            session.stop.send_replace(true);
            session.state.clone()
        };
        wait_closed(state).await;
        Ok(())
    }

    pub async fn close_workspace(&self, workspace_id: &str) {
        let states: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|s| s.workspace == workspace_id)
            .map(|s| {
                s.stop.send_replace(true);
                s.state.clone()
            })
            .collect();
        for state in states {
            wait_closed(state).await;
        }
    }
}

async fn wait_closed(mut state: watch::Receiver<TunnelStatus>) {
    while !state.borrow_and_update().terminal() {
        if state.changed().await.is_err() {
            break;
        }
    }
}

struct PendingOpen(Option<watch::Sender<bool>>);

impl Drop for PendingOpen {
    fn drop(&mut self) {
        if let Some(stop) = &self.0 {
            stop.send_replace(true);
        }
    }
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn failure(message: &str) -> TunnelError {
    TunnelError::Lifecycle(message.into())
}
