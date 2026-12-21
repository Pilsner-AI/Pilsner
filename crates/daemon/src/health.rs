//! Reconcile the surviving terminal worker's own script runs once per host.
use super::*;
use futures_util::{StreamExt, stream};
use pilsner_terminal::{ScriptInfo, TerminalClient, WorkerDescriptor};
use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::{net::TcpStream, sync::Notify, time::Instant};

const GRACE: Duration = Duration::from_secs(5);
const PERIOD: Duration = Duration::from_secs(3);
const PROBE_BUDGET: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Monitor {
    pub wake: Notify,
    state: tokio::sync::RwLock<HashMap<String, Observation>>,
}

struct Observation {
    workspace: String,
    run: ScriptInfo,
    next_check: Instant,
    failures: u8,
    health: Option<&'static str>,
}

impl Observation {
    fn observe(&mut self, connected: bool) -> bool {
        let previous = self.health;
        if connected {
            self.failures = 0;
            self.health = Some("healthy");
        } else {
            self.failures = self.failures.saturating_add(1);
            if self.failures >= 2 {
                self.health = Some("unhealthy");
            }
        }
        previous != self.health
    }
}

async fn ready(port: u16) -> bool {
    let addresses = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ];
    matches!(
        tokio::time::timeout(PROBE_BUDGET, TcpStream::connect(&addresses[..])).await,
        Ok(Ok(_))
    )
}

impl Monitor {
    pub async fn health(&self, workspace: &str, run: &ScriptInfo) -> Option<&'static str> {
        if !run.running || run.port.is_none() {
            return None;
        }
        self.state
            .read()
            .await
            .get(&run.terminal_id)
            .filter(|entry| entry.workspace == workspace && entry.run == *run)
            .and_then(|entry| entry.health)
    }

    async fn reconcile(&self, inventory: BTreeMap<String, Vec<ScriptInfo>>) -> HashSet<String> {
        let now = Instant::now();
        let mut seen = HashSet::new();
        let mut changed = HashSet::new();
        let mut checks = Vec::new();
        {
            let mut state = self.state.write().await;
            for (workspace, runs) in inventory {
                for run in runs {
                    let id = run.terminal_id.clone();
                    seen.insert(id.clone());
                    let previous = state.get(&id);
                    if previous.is_none_or(|old| old.run != run || old.workspace != workspace) {
                        changed.insert(workspace.clone());
                        state.insert(
                            id.clone(),
                            Observation {
                                workspace: workspace.clone(),
                                run,
                                failures: 0,
                                next_check: now + GRACE,
                                health: None,
                            },
                        );
                    }
                    let entry = state.get_mut(&id).unwrap();
                    if entry.run.running
                        && now >= entry.next_check
                        && let Some(port) = entry.run.port
                    {
                        checks.push((id, port));
                        entry.next_check = now + PERIOD;
                    }
                }
            }
            state.retain(|id, entry| {
                if seen.contains(id) {
                    true
                } else {
                    changed.insert(entry.workspace.clone());
                    false
                }
            });
        }
        let mut outcomes = stream::iter(checks)
            .map(|(id, port)| async move { (id, ready(port).await) })
            .buffer_unordered(16);
        while let Some((id, connected)) = outcomes.next().await {
            if let Some(entry) = self.state.write().await.get_mut(&id)
                && entry.observe(connected)
            {
                changed.insert(entry.workspace.clone());
            }
        }
        changed
    }
}

impl Host {
    pub(super) async fn existing_worker(&self) -> Result<Option<TerminalClient>> {
        let path = self.home.join("runtime/worker.json");
        if !tokio::fs::try_exists(&path).await? {
            return Ok(None);
        }
        // Inspection must not start an unrequested worker.
        let descriptor =
            tokio::task::spawn_blocking(move || WorkerDescriptor::read(&path)).await??;
        Ok(Some(TerminalClient::connect(descriptor).await?))
    }

    async fn worker_inventory(&self) -> Result<BTreeMap<String, Vec<ScriptInfo>>> {
        match self.existing_worker().await? {
            Some(client) => Ok(client.script_inventory().await?),
            None => Ok(BTreeMap::new()),
        }
    }

    pub(super) async fn watch_scripts(self: Arc<Self>) {
        let mut stop = self.stop.subscribe();
        let mut ticks = tokio::time::interval(PERIOD);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut active = true;
        let mut exposures = HashSet::<pilsner_tunnels::ScriptTarget>::new();
        while !*stop.borrow() {
            tokio::select! {
                _ = stop.changed() => return,
                _ = ticks.tick(), if active => {},
                _ = self.health.wake.notified() => {},
            }
            let poll = async {
                let (mut changed, running) = match self.worker_inventory().await {
                    Ok(inventory) => {
                        let running = inventory.values().flatten().any(|run| run.running);
                        (self.health.reconcile(inventory).await, running)
                    }
                    Err(err) => {
                        // Retry transient worker loss, but don't poll an endpoint
                        // a previous worker version cannot provide.
                        let retry = !matches!(
                            err.downcast_ref::<pilsner_terminal::TerminalError>(),
                            Some(pilsner_terminal::TerminalError::ScriptUnavailable)
                        );
                        (HashSet::new(), retry)
                    }
                };
                if let Some(current) = self.reconcile_script_tunnels().await {
                    changed.extend(
                        exposures
                            .symmetric_difference(&current)
                            .map(|target| target.workspace.clone()),
                    );
                    exposures = current;
                }
                for id in changed {
                    let _ = self.events.send(json!({"scriptChanged":id}));
                }
                running || !exposures.is_empty()
            };
            tokio::select! {
                _=stop.changed()=>return,
                running=poll=>active=running,
            }
        }
    }
}
