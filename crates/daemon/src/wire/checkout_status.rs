//! Checkout status is a local read. Never expose the configured remote URL.
use super::{Host, managed, protocol_error, session_frame};
use crate::{access::Principal, password};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::RwLock, time::Instant};
use std::{path::PathBuf, sync::Arc};

pub(super) const REQUEST: &str = "checkout_status_request";

#[derive(Default)]
pub(super) struct Watches {
    previous: HashMap<String, Value>,
    offset: usize,
}

impl Watches {
    pub(super) async fn poll<'a>(
        &mut self,
        host: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
        checkouts: impl Iterator<Item = &'a str>,
    ) {
        let checkouts: Vec<_> = checkouts
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        self.previous
            .retain(|path, _| checkouts.contains(&path.as_str()));
        if checkouts.is_empty()
            || lease.is_some_and(|lease| !matches!(lease.has_changed(), Ok(false)))
        {
            return;
        }
        let cwd = checkouts[self.offset % checkouts.len()];
        self.offset = self.offset.wrapping_add(1);
        let Ok(_permit) = host.history_reads.try_acquire() else {
            return;
        };
        if let Ok(event) = edit_event(
            host,
            actor,
            &json!({"cwd":cwd,"requestId":"checkout-watch"}),
        )
        .await
            && self.previous.get(cwd) != Some(&event)
            && lease.is_none_or(|lease| matches!(lease.has_changed(), Ok(false)))
        {
            self.previous.insert(cwd.to_owned(), event.clone());
            let _ = host.events.send(event);
        }
    }
}

// Directory reads must never start a Git process per workspace. Reuse only
// observations from a checked, active registration in this daemon lifetime.
#[derive(Default)]
pub(super) struct Observations(RwLock<HashMap<String, Observation>>);

struct Observation {
    started: Instant,
    project: String,
    runtime: Value,
    diff: Value,
}

impl Observations {
    pub(super) fn decorate(&self, workspace: &pilsner_storage::Workspace, item: &mut Value) {
        let cache = self.0.read().unwrap_or_else(|err| err.into_inner());
        if let Some(saved) = cache.get(&workspace.cwd)
            && saved.project == workspace.project_id
        {
            let branch = &saved.runtime["currentBranch"];
            item["branch"] = branch.clone();
            item["gitRuntime"] = saved.runtime.clone();
            if workspace.kind == "local_checkout" && item["title"].is_null() && branch.is_string() {
                item["name"] = branch.clone();
            }
            item["diffStat"] = saved.diff.clone();
        }
    }

    fn record(&self, cwd: &str, observed: Observation) -> bool {
        let mut cache = self.0.write().unwrap_or_else(|err| err.into_inner());
        if let Some(last) = cache.get_mut(cwd) {
            if last.started > observed.started {
                return false;
            }
            let changed = last.project != observed.project
                || last.diff != observed.diff
                || last.runtime != observed.runtime;
            *last = observed;
            return changed;
        }
        if cache.len() >= 4096
            && let Some(key) = cache
                .iter()
                .min_by_key(|(_, v)| v.started)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&key);
        }
        cache.insert(cwd.to_owned(), observed);
        true
    }
}

async fn observe(
    host: &Host,
    entry: &Registration,
    started: Instant,
    status: &mut Value,
) -> Result<()> {
    let diff = status
        .as_object_mut()
        .and_then(|map| map.remove("diffStat"))
        .unwrap_or_default();
    if entry.workspace.is_none() {
        return Ok(());
    }
    let cwd = entry.root.to_str().context("Invalid checkout")?;
    let observed = Observation {
        started,
        project: entry.project.clone(),
        runtime: if status["isGit"] == true {
            json!({
                "currentBranch": status["currentBranch"],
                "isDirty": status["isDirty"],
                "isPaseoOwnedWorktree": status["isPaseoOwnedWorktree"],
                "aheadBehind": status["aheadBehind"],
                "aheadOfOrigin": status["aheadOfOrigin"],
                "behindOfOrigin": status["behindOfOrigin"],
            })
        } else {
            Value::Null
        },
        diff,
    };
    if host.directories.checkout_observations.record(cwd, observed) {
        let cwd = cwd.to_owned();
        let project = entry.project.clone();
        let ids = host
            .db
            .call(move |db| db.active_checkout_ids(&project, &cwd))
            .await?;
        for id in ids {
            let _ = host.events.send(json!({"workspaceChanged":id}));
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Registration {
    root: PathBuf,
    project: String,
    workspace: Option<String>,
    base: Option<String>,
    main: Option<String>,
    blocked: Vec<PathBuf>,
}

impl Registration {
    async fn resolve(host: &Host, cwd: &str) -> Result<Self> {
        ensure!(!cwd.is_empty() && cwd.len() <= 4096, "Invalid checkout");
        let root = PathBuf::from(cwd);
        ensure!(
            root.is_absolute() && tokio::fs::canonicalize(&root).await? == root,
            "Checkout moved"
        );
        let home = host.home.clone();
        let cwd = cwd.to_owned();
        host.db
            .call(move |db| {
                let mut blocked = db.nested_checkout_roots(&root)?;
                let active = db.index_scopes(Some(&cwd), 1)?.pop();
                if !active
                    .as_ref()
                    .is_some_and(|w| managed::is_managed(&home, w))
                {
                    ensure!(!root.starts_with(&home), "Private daemon path");
                    blocked.push(home);
                }
                let (project, workspace, base, main) = if let Some(w) = active {
                    let base = if w.kind == "worktree" {
                        db.checkout_base(&w.id)?
                    } else {
                        None
                    };
                    let main = if base.is_some() {
                        Some(db.project(&w.project_id)?.root)
                    } else {
                        None
                    };
                    (w.project_id, Some(w.id), base, main)
                } else {
                    (
                        db.settings_project(&cwd)?.context("No active project")?,
                        None,
                        None,
                        None,
                    )
                };
                Ok(Self {
                    root,
                    project,
                    workspace,
                    base,
                    main,
                    blocked,
                })
            })
            .await
    }

    fn input(&self, id: &Value) -> Value {
        json!({"type":REQUEST,"cwd":self.root,"requestId":id,"projectId":self.project,"workspaceId":self.workspace})
    }

    async fn snapshot(&self, host: &Host, id: &Value) -> Result<Value> {
        let is_git = tokio::fs::try_exists(self.root.join(".git")).await?;
        let mut status = json!({"cwd":self.root,"requestId":id,"error":null,"isGit":is_git,"isPaseoOwnedWorktree":false,
            "repoRoot":null,"currentBranch":null,"isDirty":null,"baseRef":null,"aheadBehind":null,
            "aheadOfOrigin":null,"behindOfOrigin":null,"hasRemote":false,"remoteUrl":null});
        if !is_git {
            if self.workspace.is_some()
                && let Some(facts) = pilsner_workspace_bridge::history::nested_checkout_status(
                    &self.root,
                    &self.blocked,
                )
                .await
                && let Value::Object(facts) = facts
            {
                status.as_object_mut().expect("status object").extend(facts);
                status["repoRoot"] = json!(self.root);
                status["worktreeRelativeCwd"] = json!("");
            }
            return Ok(status);
        }
        let (facts, remote) = pilsner_workspace_bridge::history::checkout_snapshot(
            &self.root,
            &self.blocked,
            self.base.as_deref(),
        )
        .await?;
        let Value::Object(facts) = facts else {
            anyhow::bail!("Missing checkout facts")
        };
        status.as_object_mut().expect("status object").extend(facts);
        status["repoRoot"] = json!(self.root);
        if let Some(main) = &self.main {
            status["isPaseoOwnedWorktree"] = json!(true);
            status["mainRepoRoot"] = json!(main);
            if status["baseRef"].is_null() {
                status["baseRef"] = json!(self.base);
            }
        }
        if let Some(remote) = remote
            && let Some(repo) = host.config.read().await.forge.web_repository(&remote)
        {
            status["remoteUrl"] = json!(format!("https://{}/{}", repo.host(), repo.project_path()));
            status["forgeWeb"] = json!({"host":repo.host()});
        }
        Ok(status)
    }
}

pub(super) async fn filter_actions(
    host: &Host,
    actor: &Principal,
    input: &Value,
    status: &mut Value,
) {
    if !status["isGit"].as_bool().unwrap_or_default() {
        return;
    }
    let settings = host.config.read().await;
    let trusted = input["workspaceId"]
        .as_str()
        .is_some_and(|id| settings.trusted_workspaces.iter().any(|s| s == id));
    let allowed = |method: &str| actor.check(host.policy.as_ref(), method, input).is_ok();
    let enabled = trusted
        && settings.forge.watch_enabled()
        && settings.config.forge.git.is_some()
        && !status["remoteUrl"].is_null()
        && allowed("forge.inspect");
    if !enabled
        || !settings.forge.writes_enabled()
        || !allowed(super::forge_write::PUSH)
        || !allowed("forge.edit")
    {
        status["pushRemote"] = Value::Null;
        status["firstPushRemote"] = Value::Null;
    }
    if !enabled || !allowed(super::forge_write::PULL) || !allowed("git.fetch") {
        status["pullRemote"] = Value::Null;
    }
}

pub(super) async fn edit_event(host: &Host, actor: &Principal, m: &Value) -> Result<Value> {
    let cwd = m["cwd"].as_str().context("Missing checkout")?;
    let entry = Registration::resolve(host, cwd).await?;
    let input = entry.input(&m["requestId"]);
    actor.check(host.policy.as_ref(), REQUEST, &input)?;
    let started = Instant::now();
    let mut status = entry.snapshot(host, &m["requestId"]).await?;
    ensure!(
        Registration::resolve(host, cwd).await? == entry,
        "Checkout changed"
    );
    actor.check(host.policy.as_ref(), REQUEST, &input)?;
    observe(host, &entry, started, &mut status).await?;
    Ok(json!({"checkoutChanged":status,"checkoutWorkspace":entry.workspace}))
}

pub(super) async fn checkout(host: &Host, m: &Value) -> Result<Value> {
    let cwd = m["cwd"].as_str().context("Missing checkout")?;
    let entry = Registration::resolve(host, cwd).await?;
    let started = Instant::now();
    let mut status = entry.snapshot(host, &m["requestId"]).await?;
    ensure!(
        Registration::resolve(host, cwd).await? == entry,
        "Checkout changed"
    );
    observe(host, &entry, started, &mut status).await?;
    Ok(status)
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    m: Value,
) -> Value {
    let id = &m["requestId"];
    let result: Result<Value> = async {
        let _permit = host.history_reads.try_acquire()?;
        let cwd = m["cwd"].as_str().context("Missing checkout")?;
        let entry = Registration::resolve(&host, cwd).await?;
        let input = entry.input(id);
        let check = || {
            ensure!(!*host.stop.borrow(), "Stopping");
            if let Some(lease) = &lease {
                ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
            }
            actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
            actor.check(host.policy.as_ref(), REQUEST, &input)
        };
        check()?;
        let started = Instant::now();
        let mut status = entry.snapshot(&host, id).await?;
        ensure!(
            Registration::resolve(&host, cwd).await? == entry,
            "Checkout changed"
        );
        filter_actions(&host, &actor, &input, &mut status).await;
        check()?;
        observe(&host, &entry, started, &mut status).await?;
        check()?;
        Ok(session_frame("checkout_status_response", status))
    }
    .await;
    result.unwrap_or_else(|_| protocol_error(id, "Checkout status unavailable"))
}
