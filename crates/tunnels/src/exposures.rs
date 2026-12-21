//! General exposures share the profile lease, but not script or CLI ownership.
use super::*;
use std::time::SystemTime;
use tokio::sync::broadcast;

static GENERATIONS: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExposureScope {
    pub workspace: String,
    pub profile: String,
    pub host: IpAddr,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct Exposure {
    pub id: String,
    pub scope: ExposureScope,
    pub label: Option<String>,
    pub slug: Option<String>,
    pub status: TunnelStatus,
    pub created: SystemTime,
    pub updated: SystemTime,
    pub revision: (u64, u8),
}

pub(super) struct GeneralState(StdMutex<Exposure>);

impl GeneralState {
    fn snapshot(&self) -> Exposure {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn change(&self, status: TunnelStatus) -> Exposure {
        let mut row = self.0.lock().unwrap_or_else(|e| e.into_inner());
        row.status = status;
        row.updated = SystemTime::now();
        row.revision.1 += 1;
        row.clone()
    }
}

pub struct ExposureObserver {
    epoch: Arc<()>,
    events: broadcast::Receiver<Exposure>,
}

impl ExposureObserver {
    pub async fn recv(&mut self) -> Result<Exposure, broadcast::error::RecvError> {
        self.events.recv().await
    }
}

pub(super) struct ExposureEvents {
    epoch: Arc<()>,
    sender: broadcast::Sender<Exposure>,
}

impl Default for ExposureEvents {
    fn default() -> Self {
        Self {
            epoch: Arc::new(()),
            sender: broadcast::channel(64).0,
        }
    }
}

struct Launch {
    profile: Profile,
    ports: Arc<Ports>,
    allocation: Arc<Mutex<()>>,
    stop: watch::Receiver<bool>,
    status: watch::Sender<TunnelStatus>,
}

pub struct PendingExposure {
    pending: PendingOpen,
    row: Arc<GeneralState>,
    events: broadcast::Sender<Exposure>,
    launch: Option<Launch>,
}

impl PendingExposure {
    pub fn exposure(&self) -> Exposure {
        self.row.snapshot()
    }

    /// Do not launch or publish until the approved response went to its socket.
    pub fn commit(mut self) {
        let launch = self.launch.take().expect("single pending exposure launch");
        if *launch.stop.borrow() {
            launch.status.send_replace(TunnelStatus::Closed);
            return;
        }
        self.pending.publish();
        let _ = self.events.send(self.row.snapshot());
        let events = self.events.clone();
        let row = self.row.clone();
        tokio::spawn(async move {
            let announce = |state: TunnelStatus| {
                let _ = events.send(row.change(state.clone()));
                launch.status.send_replace(state);
            };
            let result = process::run(
                launch.profile,
                launch.ports,
                launch.allocation,
                launch.stop,
                &announce,
            )
            .await;
            announce(match result {
                Ok(()) => TunnelStatus::Closed,
                Err(error) => TunnelStatus::Error {
                    message: error.to_string(),
                },
            });
        });
    }
}

impl Drop for PendingExposure {
    fn drop(&mut self) {
        if let Some(launch) = self.launch.take() {
            launch.status.send_replace(TunnelStatus::Closed);
        }
    }
}

impl TunnelManager {
    pub fn exposure_scopes(&self) -> Vec<ExposureScope> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        self.profiles
            .keys()
            .filter_map(|id| self.exposure_scope(id))
            .collect()
    }

    pub fn exposure_scope(&self, profile: &str) -> Option<ExposureScope> {
        let p = self.profiles.get(profile)?;
        if p.workspace_ids.len() != 1 {
            return None;
        }
        Some(ExposureScope {
            workspace: p.workspace_ids.iter().next()?.clone(),
            profile: p.id.clone(),
            host: p.local_host,
            port: p.local_port,
        })
    }

    pub async fn reserve_exposure(
        &self,
        scope: &ExposureScope,
        id: String,
        label: Option<String>,
        slug: Option<String>,
        authorize: impl FnOnce() -> bool,
    ) -> Result<PendingExposure, TunnelError> {
        if !cfg!(target_os = "linux") {
            return Err(TunnelError::Platform);
        }
        if self.exposure_scope(&scope.profile).as_ref() != Some(scope) {
            return Err(TunnelError::Denied);
        }
        let profile = self
            .profiles
            .get(&scope.profile)
            .ok_or(TunnelError::Denied)?
            .clone();
        let mut sessions = self.sessions.lock().await;
        if !authorize() {
            return Err(TunnelError::Denied);
        }
        if sessions
            .get(&scope.profile)
            .is_some_and(|s| !s.state.borrow().terminal())
        {
            return Err(TunnelError::Busy);
        }
        let (stop, stop_rx) = watch::channel(false);
        let (status, state) = watch::channel(TunnelStatus::Connecting);
        let published = Arc::new(AtomicBool::new(false));
        let created = SystemTime::now();
        let row = Arc::new(GeneralState(StdMutex::new(Exposure {
            id,
            scope: scope.clone(),
            label,
            slug,
            status: TunnelStatus::Connecting,
            created,
            updated: created,
            revision: (GENERATIONS.fetch_add(1, Ordering::Relaxed), 0),
        })));
        sessions.insert(
            scope.profile.clone(),
            Session {
                owner: Owner::General(scope.workspace.clone()),
                exposure_generation: None,
                general: Some(row.clone()),
                published: published.clone(),
                stop: stop.clone(),
                state,
            },
        );
        Ok(PendingExposure {
            pending: PendingOpen(Some(stop), published),
            row,
            events: self.exposure_events.sender.clone(),
            launch: Some(Launch {
                profile,
                ports: self.ports.clone(),
                allocation: self.allocation.clone(),
                stop: stop_rx,
                status,
            }),
        })
    }

    pub fn observe_exposures(&self) -> ExposureObserver {
        ExposureObserver {
            epoch: self.exposure_events.epoch.clone(),
            events: self.exposure_events.sender.subscribe(),
        }
    }

    pub fn owns_observer(&self, observer: &ExposureObserver) -> bool {
        Arc::ptr_eq(&self.exposure_events.epoch, &observer.epoch)
    }

    pub async fn exposures(&self) -> Vec<Exposure> {
        self.sessions
            .lock()
            .await
            .values()
            .filter(|s| s.published.load(Ordering::Acquire) && !*s.stop.borrow())
            .filter_map(|s| s.general.as_ref().map(|row| row.snapshot()))
            .filter(|row| !row.status.terminal())
            .collect()
    }

    pub async fn exposure(&self, expected: &str) -> Option<Exposure> {
        self.sessions
            .lock()
            .await
            .values()
            .filter(|s| s.published.load(Ordering::Acquire))
            .filter_map(|s| s.general.as_ref().map(|row| row.snapshot()))
            .find(|row| row.id == expected && !row.status.terminal())
    }

    pub async fn close_exposure(
        &self,
        expected: &Exposure,
        authorize: impl FnOnce() -> bool,
    ) -> Result<bool, TunnelError> {
        let state = {
            let sessions = self.sessions.lock().await;
            let Some(s) = sessions.get(&expected.scope.profile).filter(|s| {
                s.published.load(Ordering::Acquire)
                    && s.general
                        .as_ref()
                        .is_some_and(|row| row.snapshot().id == expected.id)
                    && !s.state.borrow().terminal()
            }) else {
                return Ok(false);
            };
            if !authorize() {
                return Err(TunnelError::Denied);
            }
            s.stop.send_replace(true);
            s.state.clone()
        };
        wait_closed(state).await;
        Ok(true)
    }
}
