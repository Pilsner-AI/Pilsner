//! First-party, foreground-only tunnel lifecycles for trusted workspaces.
mod exposures;
mod process;
pub use exposures::{Exposure, ExposureObserver, ExposureScope, PendingExposure};

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::OpenOptions,
    io::{ErrorKind, Read},
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use thiserror::Error;
use tokio::sync::{Mutex, watch};

const CONFIG_BYTES: u64 = 64 * 1024;
const STARTUP: Duration = Duration::from_secs(25);
const FUNNEL_PORTS: [u16; 3] = [443, 8443, 10000];
static SCRIPT_EXPOSURES: AtomicU64 = AtomicU64::new(1);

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

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ScriptTarget {
    pub workspace: String,
    pub name: String,
    pub terminal: String,
    pub port: u16,
}

pub struct ScriptOpen {
    pending: PendingOpen,
}

impl ScriptOpen {
    pub fn commit(self) {
        self.pending.commit();
    }
}

#[derive(Clone, Debug)]
pub struct ScriptExposure {
    pub id: String,
    pub profile: String,
    pub status: TunnelStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Owner {
    Workspace(String),
    General(String),
    Script(ScriptTarget),
}

fn exposure_id(target: &ScriptTarget, generation: u64) -> String {
    format!(
        "script:{}:{}:{generation}",
        std::process::id(),
        target.terminal
    )
}

impl Owner {
    fn workspace(&self) -> &str {
        match self {
            Self::Workspace(workspace) | Self::General(workspace) => workspace,
            Self::Script(target) => &target.workspace,
        }
    }
}

struct Session {
    owner: Owner,
    exposure_generation: Option<u64>,
    general: Option<Arc<exposures::GeneralState>>,
    published: Arc<AtomicBool>,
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
    exposure_events: exposures::ExposureEvents,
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

    pub fn scripts_supported(&self) -> bool {
        cfg!(target_os = "linux")
            && self
                .profiles
                .values()
                .any(|profile| profile.local_host == Ipv4Addr::LOCALHOST)
    }

    pub fn approves_script(&self, target: &ScriptTarget, trusted: bool, profile: &str) -> bool {
        self.profiles.get(profile).is_some_and(|p| {
            trusted
                && p.workspace_ids.contains(&target.workspace)
                && p.local_host == Ipv4Addr::LOCALHOST
                && p.local_port == target.port
        })
    }

    pub async fn open_script(
        &self,
        target: &ScriptTarget,
        trusted: bool,
        profile: &str,
    ) -> Result<ScriptOpen, TunnelError> {
        if !self.approves_script(target, trusted, profile) {
            return Err(TunnelError::Denied);
        }
        let (status, pending) = self
            .open_owned(Owner::Script(target.clone()), trusted, profile)
            .await?;
        debug_assert!(matches!(status, TunnelStatus::Ready { .. }));
        Ok(ScriptOpen { pending })
    }

    pub async fn script(&self, target: &ScriptTarget) -> Option<ScriptExposure> {
        let sessions = self.sessions.lock().await;
        let (profile, session) = sessions.iter().find(|(_, session)| {
            matches!(&session.owner, Owner::Script(current) if current == target)
                && !session.state.borrow().terminal()
                && !*session.stop.borrow()
                && session.published.load(Ordering::Acquire)
        })?;
        Some(ScriptExposure {
            id: exposure_id(target, session.exposure_generation?),
            profile: profile.clone(),
            status: session.state.borrow().clone(),
        })
    }

    pub async fn script_binding(&self, target: &ScriptTarget) -> Option<(String, String)> {
        self.sessions.lock().await.iter()
            .filter(|(_, session)| matches!(&session.owner, Owner::Script(current) if current == target))
            .max_by_key(|(_, session)| (!session.state.borrow().terminal(), session.exposure_generation))
            .and_then(|(profile, session)| Some((profile.clone(), exposure_id(target, session.exposure_generation?))))
    }

    pub async fn close_script(&self, target: &ScriptTarget, expected_profile: Option<&str>) {
        let state = {
            let sessions = self.sessions.lock().await;
            sessions
                .iter()
                .find(|(profile, session)| {
                    expected_profile.is_none_or(|id| id == *profile)
                        && matches!(&session.owner, Owner::Script(current) if current == target)
                        && !session.state.borrow().terminal()
                })
                .map(|(_, session)| {
                    session.stop.send_replace(true);
                    session.state.clone()
                })
        };
        if let Some(state) = state {
            wait_closed(state).await;
        }
    }

    pub async fn live_scripts(&self) -> HashSet<ScriptTarget> {
        self.sessions
            .lock()
            .await
            .values()
            .filter_map(|session| {
                if let Owner::Script(target) = &session.owner
                    && !session.state.borrow().terminal()
                    && !*session.stop.borrow()
                    && session.published.load(Ordering::Acquire)
                {
                    Some(target.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    /// Reconcile only service-owned sessions against a fresh worker snapshot.
    pub async fn retain_scripts(&self, running: &HashSet<ScriptTarget>) -> HashSet<String> {
        let sessions = self.sessions.lock().await;
        let mut changed = HashSet::new();
        for session in sessions.values() {
            if let Owner::Script(target) = &session.owner
                && !running.contains(target)
                && !session.state.borrow().terminal()
                && !session.stop.send_replace(true)
            {
                changed.insert(target.workspace.clone());
            }
        }
        changed
    }

    pub async fn open(
        &self,
        workspace_id: &str,
        trusted: bool,
        profile_id: &str,
    ) -> Result<TunnelStatus, TunnelError> {
        let (status, pending) = self
            .open_owned(Owner::Workspace(workspace_id.into()), trusted, profile_id)
            .await?;
        pending.commit();
        Ok(status)
    }

    async fn open_owned(
        &self,
        owner: Owner,
        trusted: bool,
        profile_id: &str,
    ) -> Result<(TunnelStatus, PendingOpen), TunnelError> {
        let profile = self
            .profiles
            .get(profile_id)
            .filter(|p| trusted && p.workspace_ids.contains(owner.workspace()))
            .ok_or(TunnelError::Denied)?
            .clone();
        if !cfg!(target_os = "linux") {
            return Err(TunnelError::Platform);
        }
        let (stop, stop_rx) = watch::channel(false);
        let (status, mut state) = watch::channel(TunnelStatus::Connecting);
        let published = Arc::new(AtomicBool::new(false));
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(existing) = sessions.get(profile_id)
                && !existing.state.borrow().terminal()
            {
                let status = existing.state.borrow().clone();
                if matches!(owner, Owner::Script(_))
                    && owner == existing.owner
                    && !*existing.stop.borrow()
                    && existing.published.load(Ordering::Acquire)
                    && matches!(status, TunnelStatus::Ready { .. })
                {
                    return Ok((status, PendingOpen(None, existing.published.clone())));
                }
                return Err(TunnelError::Busy);
            }
            let exposure_generation = if let Owner::Script(target) = &owner {
                if sessions.values().any(|session| {
                    matches!(&session.owner, Owner::Script(current)
                        if current.workspace == target.workspace && current.name == target.name)
                        && !session.state.borrow().terminal()
                }) {
                    return Err(TunnelError::Busy);
                }
                Some(SCRIPT_EXPOSURES.fetch_add(1, Ordering::Relaxed))
            } else {
                None
            };
            sessions.insert(
                profile_id.into(),
                Session {
                    owner,
                    exposure_generation,
                    general: None,
                    published: published.clone(),
                    stop: stop.clone(),
                    state: state.clone(),
                },
            );
        }
        let pending = PendingOpen(Some(stop), published);
        let ports = self.ports.clone();
        let allocation = self.allocation.clone();
        tokio::spawn(async move {
            let announce = |value| {
                status.send_replace(value);
            };
            let result = process::run(profile, ports, allocation, stop_rx, &announce).await;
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
                TunnelStatus::Ready { .. } => return Ok((current, pending)),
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
            .filter(|s| matches!(&s.owner, Owner::Workspace(id) if id == workspace_id))?;
        Some(session.state.borrow().clone())
    }

    pub async fn close(&self, workspace_id: &str, profile_id: &str) -> Result<(), TunnelError> {
        let state = {
            let sessions = self.sessions.lock().await;
            let session = sessions
                .get(profile_id)
                .filter(|s| matches!(&s.owner, Owner::Workspace(id) if id == workspace_id))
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
            .filter(|s| s.owner.workspace() == workspace_id)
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

struct PendingOpen(Option<watch::Sender<bool>>, Arc<AtomicBool>);

impl PendingOpen {
    fn commit(mut self) {
        self.publish();
    }

    fn publish(&mut self) {
        self.1.store(true, Ordering::Release);
        self.0 = None;
    }
}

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
