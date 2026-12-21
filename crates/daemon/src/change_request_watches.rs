//! Agent-scoped, durable change request watches. Only configured forge clients go online.
use super::*;
use crate::access::{Origin, Principal};
use pilsner_forge::{
    ForgeBridge, Repository, State, WatchAddress, WatchCheckState, WatchSnapshot, WatchStatus,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::Path,
};
use tokio::sync::{OwnedMutexGuard, Semaphore};

const SUBSCRIBE: &str = "mcp.change_request.subscribe";
const UNSUBSCRIBE: &str = "mcp.change_request.unsubscribe";
const PERIOD: Duration = Duration::from_secs(10);
const DISCOVER_DEADLINE: Duration = Duration::from_secs(2);
const READ_DEADLINE: Duration = Duration::from_secs(7);
const DIGEST_MS: i64 = 30_000;
const MAX_WATCHES: usize = 64;
const MAX_FILE: u64 = 32 * 1024 * 1024;

pub(super) fn handles(method: &str) -> bool {
    matches!(method, SUBSCRIBE | UNSUBSCRIBE)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    agent: String,
    workspace: String,
    args: Arguments,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Scope {
    agent: String,
    workspace: String,
}

impl Scope {
    fn policy(&self) -> Value {
        json!({"id":self.agent,"agentId":self.agent,"workspaceId":self.workspace})
    }

    fn active(&self, db: &Store) -> Result<pilsner_storage::Workspace> {
        let agent = db.agent(&self.agent).context("unknown launch agent")?;
        ensure!(
            !agent.archived
                && agent.workspace_id == self.workspace
                && db.resolve_tool_agent(&self.agent, Some(&self.workspace))? == self.agent,
            "launch agent is outside the active workspace"
        );
        let workspace = db.workspace(&self.workspace)?;
        ensure!(!workspace.archived, "launch workspace is archived");
        Ok(workspace)
    }

    fn authorize(
        &self,
        actor: &Principal,
        policy: &dyn access::AccessPolicy,
        method: &str,
    ) -> Result<()> {
        let scope = self.policy();
        actor.check(policy, "agent.get", &scope)?;
        actor.check(
            policy,
            "workspace.get",
            &json!({"id":self.workspace,"workspaceId":self.workspace}),
        )?;
        actor.check(policy, method, &scope)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
enum LocalAuthority {
    Owner,
    Managed,
    Recovery,
}

impl LocalAuthority {
    fn from_principal(actor: &Principal) -> Result<Self> {
        ensure!(actor.session.is_none(), "local agent tool session required");
        match actor.origin {
            Origin::Local => Ok(Self::Owner),
            Origin::ManagedLocal => Ok(Self::Managed),
            Origin::RecoveryLocal => Ok(Self::Recovery),
            _ => anyhow::bail!("local agent tool session required"),
        }
    }

    fn bind(self, policy: &dyn access::AccessPolicy) -> Result<Principal> {
        let actor = Principal {
            origin: policy.bind(Origin::Local)?,
            session: None,
        };
        ensure!(
            Self::from_principal(&actor)? == self,
            "watch authority changed"
        );
        Ok(actor)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Notice {
    id: String,
    text: String,
    due: i64,
    admitted: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Watch {
    id: String,
    owner: LocalAuthority,
    scope: Scope,
    url: String,
    status: WatchStatus,
    seen: Vec<(String, i64)>,
    activity_floor: i64,
    #[serde(default)]
    started_at: i64,
    notices: Vec<Notice>,
    #[serde(default)]
    sample: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct BackgroundWatch {
    pub agent: String,
    pub workspace: String,
    pub url: String,
    pub started_at: i64,
    pub generation: String,
}

impl Watch {
    fn background(&self) -> Option<BackgroundWatch> {
        (self.status.state == State::Open
            && self.url.starts_with("https://")
            && !self.url.contains(['?', '#', '@'])
            && WatchAddress::parse(&self.url).is_ok()
            && valid_id(&self.id)
            && valid_id(&self.scope.agent)
            && valid_id(&self.scope.workspace))
        .then(|| BackgroundWatch {
            agent: self.scope.agent.clone(),
            workspace: self.scope.workspace.clone(),
            url: self.url.clone(),
            started_at: self.started_at,
            generation: self.id.clone(),
        })
    }
}

fn exact_background(rows: &[Watch], expected: &BackgroundWatch) -> Result<Watch> {
    let mut matches = rows.iter().filter(|watch| watch.id == expected.generation);
    let watch = matches
        .next()
        .context("Background watch is no longer active")?;
    ensure!(
        matches.next().is_none() && watch.background().as_ref() == Some(expected),
        "Background watch changed"
    );
    Ok(watch.clone())
}

type WatchRows = Result<Vec<Watch>>;
type WatchGuard = OwnedMutexGuard<WatchRows>;

pub(super) struct Watches {
    path: PathBuf,
    rows: Arc<Mutex<WatchRows>>,
    samples: std::sync::atomic::AtomicU64,
    reads: Semaphore,
}

impl Watches {
    pub(super) fn open(home: &Path) -> Self {
        let path = home.join("data/change-request-watches.json");
        let rows = Self::load(&path);
        if let Err(error) = &rows {
            tracing::warn!(%error, "could not recover change request watches");
        }
        let count = rows
            .as_ref()
            .ok()
            .and_then(|rows| rows.iter().map(|watch| watch.sample).max())
            .unwrap_or(0);
        Self {
            path,
            rows: Arc::new(Mutex::new(rows)),
            samples: std::sync::atomic::AtomicU64::new(count.saturating_add(1)),
            reads: Semaphore::new(4),
        }
    }

    pub(super) async fn background(&self) -> Result<Vec<BackgroundWatch>> {
        let state = self.rows.lock().await;
        let rows = state
            .as_ref()
            .map_err(|_| anyhow::anyhow!("change request watches could not recover"))?;
        Ok(rows.iter().filter_map(Watch::background).collect())
    }

    fn sample(&self) -> u64 {
        self.samples
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    fn load(path: &Path) -> Result<Vec<Watch>> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE,
            "watch state exceeds its size limit"
        );
        let mut rows: Vec<Watch> = serde_json::from_slice(&bytes)?;
        ensure!(
            rows.len() <= MAX_WATCHES,
            "watch state exceeds its record limit"
        );
        for row in &mut rows {
            if row.started_at == 0 {
                row.started_at = row.activity_floor;
            }
        }
        Ok(rows)
    }

    async fn save(
        &self,
        mut state: WatchGuard,
        next: Vec<Watch>,
        source: Option<(&Arc<Host>, &ForgeBridge)>,
    ) -> Result<WatchGuard> {
        let path = self.path.clone();
        let source = source.map(|(host, bridge)| (Arc::clone(host), bridge.clone()));
        // The blocking task owns the lock until publication, even if its waiter is cancelled.
        tokio::task::spawn_blocking(move || {
            // Keep configuration changes ordered with publication, including on cancellation.
            let _settings = if let Some((host, bridge)) = &source {
                let settings = host.config.blocking_read();
                ensure!(
                    settings.forge.same_configuration(bridge),
                    "forge configuration changed; retry the watch"
                );
                Some(settings)
            } else {
                None
            };
            Self::write(&path, available(&mut state)?, next)?;
            Ok(state)
        })
        .await
        .context("watch checkpoint writer stopped")?
    }

    fn write(path: &Path, rows: &mut Vec<Watch>, next: Vec<Watch>) -> Result<()> {
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE,
            "watch state exceeds its size limit"
        );
        let tmp = path.with_extension(uuid::Uuid::new_v4().simple().to_string());
        let result = (|| {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)?;
            Ok::<_, anyhow::Error>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
            return result;
        }
        // After rename, retries must see the published state even if a
        // directory sync reports an error.
        *rows = next;
        #[cfg(unix)]
        fs::File::open(path.parent().context("missing data directory")?)?.sync_all()?;
        Ok(())
    }
}

fn available(rows: &mut Result<Vec<Watch>>) -> Result<&mut Vec<Watch>> {
    rows.as_mut()
        .map_err(|_| anyhow::anyhow!("change request watches could not recover"))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn status(url: &str, status: &WatchStatus, stale: bool) -> Result<Value> {
    let mut result = serde_json::to_value(status)?;
    result["url"] = json!(url);
    result["subscribed"] = json!(status.state == State::Open);
    result["stale"] = json!(stale);
    Ok(result)
}

fn timestamp() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn scope_for_forge(scope: &Scope, url: Option<&str>, number: u64) -> Value {
    let mut result = scope.policy();
    result["number"] = json!(number);
    if let Some(url) = url {
        result["url"] = json!(url);
    }
    result
}

impl Host {
    async fn watch_workspace(
        &self,
        actor: &Principal,
        scope: &Scope,
        method: &str,
    ) -> Result<PathBuf> {
        scope.authorize(actor, self.policy.as_ref(), method)?;
        let scope = scope.clone();
        self.db
            .call(move |db| Ok(PathBuf::from(scope.active(db)?.cwd)))
            .await
    }

    async fn watch_source(
        &self,
        actor: &Principal,
        scope: &Scope,
        cwd: &Path,
        address: &WatchAddress,
    ) -> Result<(ForgeBridge, Repository, String)> {
        actor.check(
            self.policy.as_ref(),
            "forge.inspect",
            &scope_for_forge(scope, None, address.number),
        )?;
        let bridge = self.config.read().await.forge.clone();
        ensure!(bridge.watch_enabled(), "forge network access is disabled");
        let repo = tokio::time::timeout(DISCOVER_DEADLINE, bridge.watch_repository(cwd))
            .await
            .context("forge repository lookup timed out")??;
        let url = address.in_repository(&repo)?;
        self.authorize_watch_read(actor, scope, &url, address.number)?;
        Ok((bridge, repo, url))
    }

    fn authorize_watch_read(
        &self,
        actor: &Principal,
        scope: &Scope,
        url: &str,
        number: u64,
    ) -> Result<()> {
        let policy = self.policy.as_ref();
        actor.check(
            policy,
            "forge.inspect",
            &scope_for_forge(scope, Some(url), number),
        )?;
        actor.check(policy, "agent.send", &scope.policy())?;
        Ok(())
    }

    pub(super) async fn mcp_watch(
        self: &Arc<Self>,
        actor: &Principal,
        method: &str,
        args: Value,
    ) -> Result<Value> {
        let owner = LocalAuthority::from_principal(actor)?;
        let Request {
            agent,
            workspace,
            args,
        } = serde_json::from_value(args)?;
        ensure!(
            valid_id(&agent) && valid_id(&workspace),
            "exact agent and workspace launch context required"
        );
        let scope = Scope { agent, workspace };
        let address = WatchAddress::parse(&args.url)?;
        let cwd = self.watch_workspace(actor, &scope, method).await?;
        if method == UNSUBSCRIBE {
            let mut state = self.watches.rows.clone().lock_owned().await;
            let rows = available(&mut state)?;
            if let Some(watch) = rows
                .iter()
                .find(|watch| watch.scope == scope && address.matches(&watch.url))
                .cloned()
            {
                self.withdraw_watch(&watch, None).await?;
                let mut next = rows.clone();
                next.retain(|entry| entry.id != watch.id);
                drop(self.watches.save(state, next, None).await?);
                return Ok(json!({"url":watch.url,"removed":true}));
            }
            drop(state);
            actor.check(
                self.policy.as_ref(),
                "forge.inspect",
                &scope_for_forge(&scope, None, address.number),
            )?;
            let bridge = self.config.read().await.forge.clone();
            let repo = tokio::time::timeout(DISCOVER_DEADLINE, bridge.watch_repository(&cwd))
                .await
                .context("forge repository lookup timed out")??;
            let url = address.in_repository(&repo)?;
            return Ok(json!({"url":url,"removed":false}));
        }

        let _permit = self
            .watches
            .reads
            .try_acquire()
            .context("forge watch reader is busy")?;
        let (bridge, repo, url) = self.watch_source(actor, &scope, &cwd, &address).await?;
        ensure!(bridge.watch_enabled(), "forge network access is disabled");
        let registered_at = timestamp();
        let sample = self.watches.sample();
        let observation = tokio::time::timeout(
            READ_DEADLINE,
            bridge.watch_snapshot(&repo, &cwd, address.number),
        )
        .await;
        let mut state = self.watches.rows.clone().lock_owned().await;
        let rows = available(&mut state)?;
        self.watch_workspace(actor, &scope, method).await?;
        self.authorize_watch_read(actor, &scope, &url, address.number)?;
        let settings = self.config.read().await;
        ensure!(
            settings.forge.same_configuration(&bridge),
            "forge configuration changed; retry the watch"
        );
        drop(settings);
        let existing = rows
            .iter()
            .position(|watch| watch.scope == scope && watch.url == url);
        match observation {
            Ok(Ok(snapshot)) => {
                let result = status(&url, &snapshot.status, false)?;
                if let Some(index) = existing {
                    let mut next = rows.clone();
                    // Refreshing uses the same transition logic as a poll, so a
                    // subscribe retry cannot consume a change without delivering it.
                    let watch = &mut next[index];
                    ensure!(
                        watch.owner == owner,
                        "watch authority changed; unsubscribe before resubscribing"
                    );
                    if watch.sample >= sample {
                        return status(&url, &watch.status, false);
                    }
                    if watch.status.state != State::Open && snapshot.status.state == State::Open {
                        watch.id = uuid::Uuid::new_v4().simple().to_string();
                        watch.started_at = registered_at;
                        watch.activity_floor = registered_at;
                        watch.seen = snapshot
                            .activity
                            .into_iter()
                            .map(|row| (row.id, row.at))
                            .collect();
                        watch.status = snapshot.status;
                    } else {
                        observe(watch, snapshot);
                    }
                    watch.sample = sample;
                    drop(
                        self.watches
                            .save(state, next, Some((self, &bridge)))
                            .await?,
                    );
                } else if result["subscribed"] == true {
                    ensure!(
                        rows.len() < MAX_WATCHES,
                        "host change request watch limit reached"
                    );
                    let watch = Watch {
                        id: uuid::Uuid::new_v4().simple().to_string(),
                        owner,
                        scope,
                        url,
                        status: snapshot.status,
                        seen: snapshot
                            .activity
                            .into_iter()
                            .map(|row| (row.id, row.at))
                            .collect(),
                        activity_floor: registered_at,
                        started_at: registered_at,
                        notices: vec![],
                        sample,
                    };
                    let mut next = rows.clone();
                    next.push(watch);
                    drop(
                        self.watches
                            .save(state, next, Some((self, &bridge)))
                            .await?,
                    );
                }
                Ok(result)
            }
            failure => {
                if let Some(index) = existing {
                    return status(&url, &rows[index].status, true);
                }
                match failure {
                    Ok(Err(error)) => Err(error.context("could not read change request")),
                    Err(_) => anyhow::bail!("change request lookup timed out"),
                    Ok(Ok(_)) => unreachable!(),
                }
            }
        }
    }

    pub(super) async fn poll_watches(self: Arc<Self>) {
        let mut stopping = self.stop.subscribe();
        let mut timer = tokio::time::interval(PERIOD);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut cursor = 0;
        loop {
            if *stopping.borrow() {
                return;
            }
            tokio::select! {
                _ = stopping.changed() => return,
                _ = timer.tick() => {}
            }
            let selected = {
                let state = self.watches.rows.lock().await;
                let Ok(rows) = state.as_ref() else {
                    return;
                };
                if rows.is_empty() {
                    continue;
                }
                let count = rows.len().min(4);
                let selected = (0..count)
                    .map(|offset| rows[(cursor + offset) % rows.len()].clone())
                    .collect::<Vec<_>>();
                cursor = (cursor + count) % rows.len();
                selected
            };
            use futures_util::{StreamExt, stream};
            let visit = stream::iter(selected).for_each_concurrent(4, |watch| async {
                if let Err(error) = self.poll_watch(watch).await {
                    tracing::debug!(%error, "change request watch read deferred");
                }
            });
            tokio::select! {
                _ = stopping.changed() => return,
                _ = visit => {}
            }
        }
    }

    async fn poll_watch(self: &Arc<Self>, baseline: Watch) -> Result<()> {
        let _permit = self
            .watches
            .reads
            .try_acquire()
            .context("forge watch reader is busy")?;
        let actor = baseline.owner.bind(self.policy.as_ref())?;
        let scope = &baseline.scope;
        let cwd = self.watch_workspace(&actor, scope, SUBSCRIBE).await?;
        ensure!(
            self.config.read().await.forge.watch_enabled(),
            "forge network access is disabled"
        );
        let address = WatchAddress::parse(&baseline.url)?;
        let (bridge, repo, url) = self.watch_source(&actor, scope, &cwd, &address).await?;
        ensure!(url == baseline.url, "watch repository changed");
        let sample = self.watches.sample();
        let fresh = if baseline.status.state == State::Open {
            tokio::time::timeout(
                READ_DEADLINE,
                bridge.watch_snapshot(&repo, &cwd, address.number),
            )
            .await
            .ok()
            .and_then(Result::ok)
        } else {
            None
        };

        let mut state = self.watches.rows.clone().lock_owned().await;
        let rows = available(&mut state)?;
        let Some(index) = rows.iter().position(|watch| watch.id == baseline.id) else {
            return Ok(());
        };
        self.watch_workspace(&actor, scope, SUBSCRIBE).await?;
        self.authorize_watch_read(&actor, scope, &url, address.number)?;
        let settings = self.config.read().await;
        ensure!(
            settings.forge.same_configuration(&bridge),
            "forge configuration changed; retry the watch"
        );
        drop(settings);
        // An overlapping subscribe can already have committed a newer observation.
        if rows[index].sample < sample
            && let Some(fresh) = fresh
        {
            let mut next = rows.clone();
            next[index].sample = sample;
            if observe(&mut next[index], fresh) {
                state = self
                    .watches
                    .save(state, next, Some((self, &bridge)))
                    .await?;
            } else {
                rows[index].sample = sample;
            }
        }
        let mut next = available(&mut state)?.clone();
        let mut wake = None;
        let mut dirty = false;
        let now = timestamp();
        for notice in &mut next[index].notices {
            if notice.admitted || now < notice.due {
                continue;
            }
            if let Some(agent) = self
                .admit_watch(&actor, scope, &url, address.number, notice, &bridge)
                .await?
            {
                wake = Some(agent);
            }
            notice.admitted = true;
            dirty = true;
        }
        // Keep queued IDs withdrawable until they leave the queue, including
        // across a crash between the database receipt and the watch checkpoint.
        if next[index].notices.iter().any(|notice| notice.admitted) {
            let check = next[index].clone();
            let pending = self
                .db
                .call(move |db| {
                    check
                        .notices
                        .iter()
                        .filter(|notice| notice.admitted)
                        .map(|notice| {
                            Ok((
                                notice.id.clone(),
                                db.resolve_queue_id(&check.scope.agent, &notice.id)?
                                    .is_some(),
                            ))
                        })
                        .collect::<Result<HashMap<_, _>>>()
                })
                .await?;
            next[index].notices.retain(|notice| {
                let keep = !notice.admitted || pending.get(&notice.id).copied().unwrap_or(false);
                dirty |= !keep;
                keep
            });
        }
        if next[index].status.state != State::Open && next[index].notices.is_empty() {
            next.remove(index);
            dirty = true;
        }
        let saved = if dirty {
            self.watches.save(state, next, None).await.map(drop)
        } else {
            drop(state);
            Ok(())
        };
        if let Some(agent) = wake {
            self.queue_changed(&agent.id);
            if let Err(error) = self.kick(agent).await {
                tracing::debug!(%error, "change request notice remains in the prompt queue");
            }
        }
        saved
    }

    async fn admit_watch(
        self: &Arc<Self>,
        actor: &Principal,
        scope: &Scope,
        url: &str,
        number: u64,
        notice: &Notice,
        bridge: &ForgeBridge,
    ) -> Result<Option<pilsner_storage::Agent>> {
        let worker = self.lock_worker(&scope.agent).await;
        let settings = self.config.read().await;
        ensure!(
            settings.forge.same_configuration(bridge),
            "forge configuration changed; retry the watch"
        );
        let scope = scope.clone();
        let actor = actor.clone();
        let policy = self.policy.clone();
        let grants = self.grants.clone();
        let url = url.to_owned();
        let notice = notice.clone();
        let agent = self
            .db
            .call(move |db| {
                scope.authorize(&actor, policy.as_ref(), SUBSCRIBE)?;
                scope.active(db)?;
                actor.check(
                    policy.as_ref(),
                    "forge.inspect",
                    &scope_for_forge(&scope, Some(&url), number),
                )?;
                actor.check(policy.as_ref(), "agent.send", &scope.policy())?;
                let (message, fresh) = db.enqueue_with_message(
                    &scope.agent,
                    &notice.id,
                    &notice.text,
                    Some(&notice.id),
                )?;
                if fresh {
                    grants.assign(&scope.agent, &message, actor);
                    Ok(Some(db.agent(&scope.agent)?))
                } else {
                    Ok(None)
                }
            })
            .await?;
        drop(settings);
        drop(worker);
        Ok(agent)
    }

    pub(super) async fn can_stop_background_watch(
        &self,
        actor: &Principal,
        expected: &BackgroundWatch,
    ) -> bool {
        let state = self.watches.rows.lock().await;
        let Ok(rows) = state.as_ref() else {
            return false;
        };
        let Ok(watch) = exact_background(rows, expected) else {
            return false;
        };
        if *self.stop.borrow() {
            return false;
        }
        let actor = actor.clone();
        let policy = self.policy.clone();
        self.db
            .call(move |db| {
                authorize_background_stop(&actor, policy.as_ref(), &watch)?;
                watch.scope.active(db)?;
                pending_notice_ids(db, &watch, Some((&actor, policy.as_ref())))?;
                Ok(())
            })
            .await
            .is_ok()
    }

    pub(super) async fn stop_background_watch(
        self: &Arc<Self>,
        actor: &Principal,
        expected: &BackgroundWatch,
    ) -> Result<()> {
        let mut state = self.watches.rows.clone().lock_owned().await;
        let rows = available(&mut state)?;
        let watch = exact_background(rows, expected)?;
        ensure!(!*self.stop.borrow(), "Host is stopping");
        self.withdraw_watch(&watch, Some(actor)).await?;
        let mut next = rows.clone();
        next.retain(|row| row.id != watch.id);
        drop(self.watches.save(state, next, None).await?);
        Ok(())
    }

    async fn withdraw_watch(&self, watch: &Watch, actor: Option<&Principal>) -> Result<()> {
        let _worker = self.lock_worker(&watch.scope.agent).await;
        let watch = watch.clone();
        let agent = watch.scope.agent.clone();
        let grants = self.grants.clone();
        let policy = self.policy.clone();
        let actor = actor.cloned();
        let stopping = self.stop.subscribe();
        let updates = self.attention_updates();
        let changed = self
            .db
            .call(move |db| {
                watch.scope.active(db)?;
                if let Some(actor) = &actor {
                    ensure!(!*stopping.borrow(), "Host is stopping");
                    authorize_background_stop(actor, policy.as_ref(), &watch)?;
                }
                // Authorize all selected notices before withdrawing any, and
                // leave dispatching turns to their existing delivery owner.
                let ids = pending_notice_ids(
                    db,
                    &watch,
                    actor.as_ref().map(|actor| (actor, policy.as_ref())),
                )?;
                let mut changed = false;
                for id in ids {
                    if db.update_pending(&watch.scope.agent, &id, "remove", None)? {
                        updates.settled(db, &watch.scope.agent);
                        grants.take(&watch.scope.agent, &id);
                        changed = true;
                    }
                }
                Ok(changed)
            })
            .await?;
        if changed {
            self.queue_changed(&agent);
        }
        Ok(())
    }
}

fn authorize_background_stop(
    actor: &Principal,
    policy: &dyn access::AccessPolicy,
    watch: &Watch,
) -> Result<()> {
    ensure!(
        watch.owner == LocalAuthority::from_principal(actor)?,
        "Background watch authority changed"
    );
    watch.owner.bind(policy)?;
    actor.check(policy, "connect", &Value::Null)?;
    watch.scope.authorize(actor, policy, UNSUBSCRIBE)?;
    let address = WatchAddress::parse(&watch.url)?;
    actor.check(
        policy,
        "forge.inspect",
        &scope_for_forge(&watch.scope, Some(&watch.url), address.number),
    )?;
    actor.check(policy, "queue.remove", &watch.scope.policy())
}

fn pending_notice_ids(
    db: &Store,
    watch: &Watch,
    authorization: Option<(&Principal, &dyn access::AccessPolicy)>,
) -> Result<Vec<String>> {
    let pending = db.pending(&watch.scope.agent)?;
    let mut ids = Vec::new();
    for notice in &watch.notices {
        if let Some(id) = db.resolve_queue_id(&watch.scope.agent, &notice.id)?
            && pending
                .iter()
                .any(|item| item.id == id && !item.dispatching)
        {
            if let Some((actor, policy)) = authorization {
                let mut binding = watch.scope.policy();
                binding["messageId"] = json!(id);
                actor.check(policy, "queue.remove", &binding)?;
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn observe(watch: &mut Watch, snapshot: WatchSnapshot) -> bool {
    if watch.status.state != State::Open || watch.notices.len() >= 8 {
        return false;
    }
    let old = &watch.status;
    let next = snapshot.status;
    let head_changed = old.head_sha != next.head_sha;
    let mut changes = Vec::new();
    let previously_failed = old
        .checks
        .iter()
        .filter(|c| c.state == WatchCheckState::Failed)
        .map(|c| c.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    // Check names are repository-controlled. Leave them in the structured
    // status response, never in the automatic prompt.
    if next.checks.iter().any(|check| {
        check.state == WatchCheckState::Failed
            && (head_changed || !previously_failed.contains(check.id.as_str()))
    }) {
        changes.push(format!("Check failed on {}.", next.head_sha));
    }
    if next.checks_state == WatchCheckState::Passed
        && (head_changed || old.checks_state != WatchCheckState::Passed)
    {
        changes.push(format!("Checks passed on {}.", next.head_sha));
    }
    if next.review_decision != old.review_decision {
        match next.review_decision.as_deref() {
            Some("APPROVED") => changes.push("Review decision: approved.".into()),
            Some("CHANGES_REQUESTED") => changes.push("Review decision: changes requested.".into()),
            _ => {}
        }
    }
    if next.state != State::Open {
        let verb = if next.state == State::Merged {
            "merged"
        } else {
            "closed"
        };
        changes.push(format!("Change request {verb}."));
    }
    let activity = snapshot.activity;
    let original_count = watch.seen.len();
    for row in activity {
        if row.at <= watch.activity_floor || watch.seen.iter().any(|entry| entry.0 == row.id) {
            continue;
        }
        // Only include links to the same change request. Never include the
        // remote author or body in a prompt.
        let link = row
            .url
            .filter(|url| {
                url.strip_prefix(&watch.url)
                    .is_some_and(|part| part.starts_with('#'))
            })
            .map_or(String::new(), |url| format!(": {url}"));
        changes.push(format!("New {}{link}.", row.kind));
        watch.seen.push((row.id, row.at));
    }
    let changed = old != &next || watch.seen.len() != original_count;
    if watch.seen.len() > 1024 {
        watch.seen.sort_unstable_by_key(|entry| entry.1);
        let cut = watch.seen.len() - 1024;
        watch.activity_floor = watch.activity_floor.max(watch.seen[cut - 1].1);
        watch.seen.drain(..cut);
    }
    if !changes.is_empty() {
        let count = changes.len();
        changes.truncate(40);
        if count > changes.len() {
            changes.push(format!(
                "{} more changes were observed.",
                count - changes.len()
            ));
        }
        watch.notices.push(Notice {
            id: format!("forge-watch-{}", uuid::Uuid::new_v4().simple()),
            text: format!(
                "Pilsner change request update for {}\n{}",
                watch.url,
                changes.join("\n")
            ),
            due: timestamp() + DIGEST_MS,
            admitted: false,
        });
    }
    watch.status = next;
    changed
}

#[test]
fn abandoned_checkpoint_still_owns_publication_until_the_write_finishes() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()?;
    runtime.block_on(async {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("data"))?;
        let watches = Watches::open(home.path());
        let guard = watches.rows.clone().lock_owned().await;
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        // Keep the only blocking thread busy until after the initiating
        // future has been dropped, as when a client disconnects.
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = started.send(());
            hold.recv_timeout(Duration::from_secs(10))
        });
        ready.await?;
        {
            let save = watches.save(guard, Vec::new(), None);
            tokio::pin!(save);
            assert!(futures_util::poll!(&mut save).is_pending());
        }
        assert!(watches.rows.try_lock().is_err());
        assert!(!watches.path.exists());
        release.send(())?;
        blocker.await??;
        let _guard = tokio::time::timeout(Duration::from_secs(20), watches.rows.lock()).await?;
        assert_eq!(fs::read(&watches.path)?, b"[]");
        Ok(())
    })
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn fixture_watch(id: &str, agent: &str, workspace: &str) -> Watch {
        Watch {
            id: id.into(),
            owner: LocalAuthority::Owner,
            scope: Scope {
                agent: agent.into(),
                workspace: workspace.into(),
            },
            url: "https://github.com/fixture/example/pull/9".into(),
            status: WatchStatus {
                state: State::Open,
                head_sha: "a".repeat(40),
                checks_state: WatchCheckState::Passed,
                checks: vec![],
                review_decision: None,
            },
            seen: vec![],
            activity_floor: 170_000,
            started_at: 170_000,
            notices: vec![Notice {
                id: "forge-watch-private".into(),
                text: "private notice body".into(),
                due: 180_000,
                admitted: false,
            }],
            sample: 1,
        }
    }

    #[tokio::test]
    async fn projection_is_minimal_persistent_and_only_matches_one_exact_generation() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("data"))?;
        let path = dir.path().join("data/change-request-watches.json");
        let active = fixture_watch("original", "agent", "workspace");
        let mut closed = fixture_watch("closed", "agent", "workspace");
        closed.status.state = State::Closed;
        let mut unsafe_url = fixture_watch("unsafe", "agent", "workspace");
        unsafe_url.url.push_str("?private=not-for-clients");
        let mut legacy = serde_json::to_value(&active)?;
        legacy.as_object_mut().unwrap().remove("started_at");
        fs::write(
            &path,
            serde_json::to_vec(&json!([legacy, closed, unsafe_url]))?,
        )?;

        let watches = Watches::open(dir.path());
        let expected = active.background().unwrap();
        assert_eq!(watches.background().await?, std::slice::from_ref(&expected));
        assert!(!format!("{expected:?}").contains("private"));
        assert_eq!(expected.started_at, 170_000);
        let mut wrong = expected.clone();
        wrong.workspace = "other-workspace".into();
        assert!(exact_background(std::slice::from_ref(&active), &wrong).is_err());

        let replacement = fixture_watch("replacement", "agent", "workspace");
        assert!(exact_background(std::slice::from_ref(&replacement), &expected).is_err());
        let guard = watches.rows.clone().lock_owned().await;
        drop(watches.save(guard, vec![replacement.clone()], None).await?);
        assert_eq!(
            watches.background().await?,
            [replacement.background().unwrap()]
        );
        assert_eq!(
            Watches::open(dir.path()).background().await?,
            watches.background().await?
        );
        Ok(())
    }

    #[derive(Default)]
    struct ScopePolicy {
        calls: std::sync::Mutex<Vec<(String, Value)>>,
        deny: Option<&'static str>,
    }

    impl access::AccessPolicy for ScopePolicy {
        fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push((action.into(), input.clone()));
            ensure!(self.deny != Some(action), "denied");
            Ok(())
        }
    }

    #[test]
    fn stop_revalidates_owner_and_all_exact_scope_grants() -> Result<()> {
        let watch = fixture_watch("original", "agent", "workspace");
        let actor = Principal {
            origin: Origin::Local,
            session: None,
        };
        let policy = ScopePolicy::default();
        authorize_background_stop(&actor, &policy, &watch)?;
        let calls = policy.calls.lock().unwrap().clone();
        for action in [UNSUBSCRIBE, "agent.get", "queue.remove"] {
            assert!(calls.iter().any(|(method, input)| {
                method == action
                    && input["agentId"] == "agent"
                    && input["workspaceId"] == "workspace"
            }));
        }
        assert!(calls.iter().any(|(method, input)| {
            method == "forge.inspect" && input["url"] == watch.url && input["number"] == 9
        }));
        assert!(calls.iter().any(|(method, input)| {
            method == "workspace.get" && input["workspaceId"] == "workspace"
        }));
        for deny in [
            "connect",
            UNSUBSCRIBE,
            "agent.get",
            "workspace.get",
            "forge.inspect",
            "queue.remove",
        ] {
            assert!(
                authorize_background_stop(
                    &actor,
                    &ScopePolicy {
                        deny: Some(deny),
                        ..Default::default()
                    },
                    &watch
                )
                .is_err()
            );
        }
        let other = Principal {
            origin: Origin::ManagedLocal,
            session: None,
        };
        assert!(authorize_background_stop(&other, &policy, &watch).is_err());
        Ok(())
    }
}
