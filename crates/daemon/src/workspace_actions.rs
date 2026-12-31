//! Validate MCP launch scope and authorize mutations on resolved host resources.
use super::*;
use crate::access::{Origin, Principal};
use anyhow::bail;
use pilsner_storage::Workspace;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;
pub(crate) mod retirement;
mod worktrees;

const CREATE: &str = "mcp.workspace.create";
const CLI_ARCHIVE: &str = "workspace.archive.scoped";
const ARCHIVE: &str = "mcp.workspace.archive";
const TREE_CREATE: &str = "managed.worktree.create";
const TREE_LIST: &str = "managed.worktree.list";
const TREE_ARCHIVE: &str = "managed.worktree.archive";

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        CREATE | CLI_ARCHIVE | ARCHIVE | TREE_CREATE | TREE_LIST | TREE_ARCHIVE
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    operation_key: Option<String>,
    args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    isolation: String,
    path: Option<String>,
    project_id: Option<String>,
    title: Option<String>,
    background: Option<bool>,
    mode: Option<String>,
    worktree_slug: Option<String>,
    branch_name: Option<String>,
    base_branch: Option<String>,
    branch: Option<String>,
    pr_number: Option<u64>,
    forge: Option<String>,
    metadata: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Archive {
    workspace_id: String,
    #[serde(default)]
    force: bool,
}

fn checked(value: &str, max: usize) -> Result<&str> {
    let text = value.trim();
    ensure!(
        !text.is_empty() && value.len() <= max && !value.chars().any(char::is_control),
        "invalid workspace tool text"
    );
    Ok(text)
}

pub(super) async fn directory(path: &Path, host: &Path) -> Result<PathBuf> {
    let path = tokio::fs::canonicalize(path)
        .await
        .context("workspace directory does not exist")?;
    ensure!(
        tokio::fs::metadata(&path).await?.is_dir(),
        "workspace path is not a directory"
    );
    require_private_separation(&path, host)?;
    Ok(path)
}

pub(super) fn require_private_separation(path: &Path, host: &Path) -> Result<()> {
    ensure!(
        !path.starts_with(host) && !host.starts_with(path),
        "workspace directory overlaps private host state"
    );
    Ok(())
}

pub(super) async fn require_readable_folder(path: &Path) -> Result<()> {
    let _ = tokio::fs::read_dir(path)
        .await
        .context("workspace directory is not readable")?;
    Ok(())
}

fn summary(w: &Workspace, fields: &Value) -> Value {
    let mut result = json!({
        "workspaceId":w.id,"projectId":w.project_id,"cwd":w.cwd,
        "isolation":if w.kind == "worktree" {"worktree"} else {"local"},
        "kind":w.kind,"title":fields["title"].as_str(),"background":w.background,
        "metadata":fields["metadata"].as_object().cloned().unwrap_or_default()
    });
    if let Some(parent) = fields["parentWorkspaceId"].as_str() {
        result["parentWorkspaceId"] = json!(parent);
    }
    result
}

impl Host {
    pub(crate) async fn archive_after_merge(
        self: &Arc<Self>,
        principal: &Principal,
        workspace: Workspace,
        revision: &str,
        status: &Value,
    ) -> Result<()> {
        if principal.origin != Origin::Local
            || principal.session.is_some()
            || self.remote_listener
            || workspace.archived
            || !wire::managed::is_managed(&self.home, &workspace)
            || status["isMerged"] != true
        {
            return Ok(());
        }
        let config = self.config.read().await;
        if !config.auto_archive_after_merge || config.forge_revision != revision {
            return Ok(());
        }
        drop(config);

        let binding = json!({"id":workspace.id,"workspaceId":workspace.id,
            "projectId":workspace.project_id,"cwd":workspace.cwd});
        principal.check(self.policy.as_ref(), "workspace.archive", &binding)?;
        // Prevent terminal admission, worktree lifecycle, and script setup from
        // starting against the original path while we commit the archive.
        let _terminal_gate = self.terminal_admission.write().await;
        let mut ports = self.script_ports.lock().await;
        self.setup_runs.ensure_idle(&workspace.id).await?;
        if let Some(terminal) = self.existing_worker().await? {
            ensure!(
                !terminal
                    .list_scripts(&workspace.id)
                    .await?
                    .iter()
                    .any(|run| run.running),
                "workspace has active scripts"
            );
            ensure!(
                !terminal
                    .list()
                    .await?
                    .iter()
                    .any(|item| item.exit_code.is_none()
                        && (self.terminals.bound_workspace(item).as_deref()
                            == Some(&workspace.id)
                            || item.cwd.starts_with(&workspace.cwd))),
                "workspace has live terminals"
            );
        }
        let checkout = retirement::Checkout::prepare(self, &workspace).await?;
        let scope = crate::checkout_scope::Scope::resolve(
            self,
            workspace.cwd.clone(),
            Some(workspace.id.clone()),
        )
        .await?;
        let head_sha = status["headSha"].as_str().context("missing merged head")?;
        let branch = status["headRefName"]
            .as_str()
            .context("missing merged branch")?;
        let forge = self.config.read().await.forge.clone();
        let repository = forge.watch_repository(Path::new(&workspace.cwd)).await?;
        if status["repositoryHost"] != repository.host()
            || status["projectPath"] != repository.project_path()
            || status["forge"] != json!(repository.forge())
        {
            return Ok(());
        }
        let head = pilsner_storage::MergedHead {
            repository: format!(
                "{:?}:{}/{}",
                repository.forge(),
                repository.host(),
                repository.project_path()
            ),
            change_number: status["number"]
                .as_i64()
                .context("invalid change request number")?,
            head_sha: head_sha.to_owned(),
        };
        if !pilsner_workspace_bridge::history::matches_clean_head(
            &scope.root,
            &scope.blocked,
            branch,
            head_sha,
        )
        .await?
        {
            return Ok(());
        }
        let config = self.config.read().await;
        if !config.auto_archive_after_merge
            || config.forge_revision != revision
            || *self.stop.borrow()
        {
            return Ok(());
        }
        let stored = workspace.clone();
        let principal = principal.clone();
        let policy = self.policy.clone();
        let host = self.clone();
        let presence = self.presence.clone();
        let completion = self.completion.clone();
        let archived = self
            .db
            .call(move |db| {
                let ids = db.archive_merged_workspace(&stored, &head, |agent| {
                    ensure!(
                        !presence.agent_is_focused(agent)
                            && host.background.summary(agent).is_none(),
                        "workspace has an agent in use"
                    );
                    let mut scope = binding.clone();
                    scope["id"] = json!(agent);
                    scope["agentId"] = json!(agent);
                    principal.check(policy.as_ref(), "agent.archive", &scope)
                })?;
                if ids.is_some() {
                    completion.archive_workspace(&stored.id);
                }
                Ok(ids)
            })
            .await?;
        drop(config);
        let Some(agents) = archived else {
            return Ok(());
        };
        ports.clear(&workspace.id);
        self.config
            .write()
            .await
            .tunnels
            .close_workspace(&workspace.id)
            .await;
        // Everything in the checkout is retained intact. A move error still
        // leaves a recoverable archived workspace at its original location.
        let relocation = checkout.relocate().await;
        let _ = self
            .events
            .send(json!({"workspaceChanged":workspace.id,"archiveChanged":"workspaces"}));
        for agent in &agents {
            let _ = self
                .events
                .send(json!({"agentId":agent,"kind":"agent_archived"}));
        }
        if !agents.is_empty() {
            let _ = self
                .events
                .send(json!({"workspaceChanged":workspace.id,"archiveChanged":"agents"}));
        }
        let evicted = self.index.evict(&workspace.id).await;
        relocation?;
        evicted?;
        Ok(())
    }

    pub(super) async fn workspace_action(
        self: &Arc<Self>,
        principal: &Principal,
        action: &str,
        request: Value,
        fallback_key: String,
    ) -> Result<Value> {
        ensure!(
            action == CLI_ARCHIVE
                || matches!(
                    principal.origin,
                    Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
                ),
            "local workspace tool session required"
        );
        let Request {
            workspace,
            agent,
            operation_key,
            args,
        } = serde_json::from_value(request)?;
        for id in [&workspace, &agent].into_iter().flatten() {
            ensure!(id == checked(id, 256)?, "invalid launch context");
        }
        let key = operation_key
            .as_deref()
            .map_or_else(|| checked(&fallback_key, 512), |key| checked(key, 128))?;
        // Reused keys belong to this launch binding, not another agent or workspace.
        let key = format!(
            "mcp-{}",
            base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&json!([
                workspace, agent, key
            ]))?))
        );
        let allow_archived = matches!(action, CLI_ARCHIVE | ARCHIVE | TREE_ARCHIVE);
        let (launch, caller_archived, caller_background) = self
            .db
            .call(move |db| {
                let mut caller_archived = false;
                let mut caller_background = false;
                let workspace = if let Some(id) = agent {
                    let agent = db.agent(&id)?;
                    ensure!(
                        workspace
                            .as_ref()
                            .is_none_or(|id| id == &agent.workspace_id),
                        "launch agent is outside the launch workspace"
                    );
                    // Allow an explicit retry of archiving the caller's own workspace.
                    ensure!(
                        !agent.archived || allow_archived,
                        "launch agent is archived"
                    );
                    caller_archived = agent.archived;
                    caller_background = agent.background;
                    Some(agent.workspace_id)
                } else {
                    workspace
                };
                Ok((
                    workspace.map(|id| db.workspace(&id)).transpose()?,
                    caller_archived,
                    caller_background,
                ))
            })
            .await?;
        match action {
            CREATE | TREE_CREATE => {
                let input: Create = serde_json::from_value(args)?;
                if action == TREE_CREATE {
                    ensure!(input.isolation == "worktree", "worktree isolation required");
                }
                let created = self
                    .mcp_create_workspace(principal, input, launch, caller_background, &key)
                    .await?;
                if action == CREATE {
                    return Ok(created);
                }
                let id = created["workspaceId"]
                    .as_str()
                    .context("missing workspace identity")?
                    .to_owned();
                let fields = self.db.call(move |db| db.workspace_fields(&id)).await?;
                let cwd = created["cwd"].as_str().context("missing worktree path")?;
                Ok(
                    json!({"name":label(cwd),"branchName":fields["branch"],"worktreePath":cwd,
                        "workspaceId":created["workspaceId"],"parentWorkspaceId":created["parentWorkspaceId"],
                        "projectId":created["projectId"]}),
                )
            }
            TREE_LIST | TREE_ARCHIVE => {
                let query = serde_json::from_value(args)?;
                self.managed_worktrees(
                    principal,
                    query,
                    launch,
                    caller_archived,
                    (action == TREE_ARCHIVE).then_some(key),
                )
                .await
            }
            CLI_ARCHIVE => {
                self.cli_archive(
                    principal,
                    serde_json::from_value(args)?,
                    launch,
                    caller_archived,
                    key,
                )
                .await
            }
            ARCHIVE => {
                let input: Archive = serde_json::from_value(args)?;
                ensure!(
                    !input.force,
                    "forced worktree retirement is available only in the local CLI"
                );
                self.mcp_archive(principal, input, launch, caller_archived, &key)
                    .await
            }
            _ => bail!("unknown workspace tool"),
        }
    }

    async fn mcp_create_workspace(
        self: &Arc<Self>,
        principal: &Principal,
        input: Create,
        launch: Option<Workspace>,
        caller_background: bool,
        key: &str,
    ) -> Result<Value> {
        ensure!(
            launch.as_ref().is_none_or(|w| !w.archived),
            "launch workspace is archived"
        );
        let Create {
            isolation,
            path,
            project_id,
            title,
            background,
            mode,
            worktree_slug,
            branch_name,
            base_branch,
            branch,
            pr_number,
            forge,
            metadata,
        } = input;
        let isolation = match isolation.as_str() {
            "local" => "local",
            "worktree" => "worktree",
            _ => bail!("invalid workspace isolation"),
        };
        let mut source = Value::Null;
        if isolation == "worktree" {
            let action = match mode.as_deref().unwrap_or("branch-off") {
                "branch-off" => {
                    ensure!(
                        branch.is_none() && pr_number.is_none() && forge.is_none(),
                        "branch, prNumber and forge require a checkout mode"
                    );
                    "branch-off"
                }
                "checkout-branch" => {
                    ensure!(
                        branch.is_some()
                            && branch_name.is_none()
                            && base_branch.is_none()
                            && pr_number.is_none()
                            && forge.is_none(),
                        "checkout-branch requires only an existing branch"
                    );
                    "checkout"
                }
                "checkout-pr" => {
                    ensure!(
                        branch.is_none()
                            && branch_name.is_none()
                            && base_branch.is_none()
                            && pr_number.is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n)),
                        "checkout-pr requires a positive prNumber without branch options"
                    );
                    ensure!(
                        forge.as_deref().is_none_or(|name| matches!(
                            name,
                            "github" | "gitlab" | "gitea" | "forgejo" | "codeberg"
                        )),
                        "unsupported checkout forge"
                    );
                    "checkout"
                }
                _ => bail!("invalid worktree mode"),
            };
            source = json!({"kind":"worktree","action":action,
                "refName":branch.as_deref().or(base_branch.as_deref()).map(|s| checked(s, 512)).transpose()?,
                "branchName":branch_name.as_deref().map(|s| checked(s, 512)).transpose()?,
                "worktreeSlug":worktree_slug.as_deref().map(|s| checked(s, 100)).transpose()?});
            if let Some(number) = pr_number {
                let mut change = json!({"kind":"change_request","number":number});
                if let Some(name) = forge {
                    change["forge"] = json!(name);
                }
                source["checkoutSource"] = change;
            }
        } else {
            ensure!(
                mode.is_none()
                    && worktree_slug.is_none()
                    && branch_name.is_none()
                    && base_branch.is_none()
                    && branch.is_none()
                    && pr_number.is_none()
                    && forge.is_none(),
                "worktree options require worktree isolation"
            );
        }
        let title = title
            .as_deref()
            .map(|s| checked(s, 4096).map(str::to_owned))
            .transpose()?;
        let mut metadata = pilsner_storage::entity_metadata(&metadata.unwrap_or_default())?;
        metadata.retain(|_, value| !value.is_null());
        let requested_project = project_id
            .as_deref()
            .map(|id| checked(id, 256))
            .transpose()?;
        let launch_project = launch.as_ref().map(|w| w.project_id.as_str());
        ensure!(
            launch_project.is_none()
                || requested_project.is_none()
                || requested_project == launch_project,
            "project is outside the launch workspace"
        );
        let selected = requested_project.or(launch_project).map(str::to_owned);
        let project = if let Some(id) = selected {
            Some(self.db.call(move |db| db.project(&id)).await?)
        } else {
            None
        };
        let home = tokio::fs::canonicalize(&self.home).await?;
        let root = if let Some(w) = &launch {
            Some(
                if Path::new(&w.cwd).starts_with(self.home.join("worktrees")) {
                    let actual = tokio::fs::canonicalize(&w.cwd).await?;
                    ensure!(
                        wire::managed::is_managed(&self.home, w) && actual == Path::new(&w.cwd),
                        "invalid managed launch directory"
                    );
                    actual
                } else {
                    let actual = directory(Path::new(&w.cwd), &home).await?;
                    ensure!(
                        actual == Path::new(&w.cwd),
                        "launch directory was redirected"
                    );
                    actual
                },
            )
        } else {
            None
        };
        let path = match (path.as_deref(), root.as_deref(), project.as_ref()) {
            (Some(path), base, _) => {
                let path = Path::new(checked(path, 4096)?);
                if path.is_absolute() {
                    path.to_owned()
                } else {
                    base.context("relative path requires a launch workspace")?
                        .join(path)
                }
            }
            (None, Some(base), _) => base.to_owned(),
            (None, None, Some(p)) if isolation == "worktree" => PathBuf::from(&p.root),
            _ => bail!("path is required without a launch workspace"),
        };
        let canonical = if let Some(launch) = root.as_deref().filter(|p| p.starts_with(&home)) {
            // Existing managed checkout may be a worktree source, but never
            // mint a local descriptor that grants the host's private paths.
            ensure!(
                isolation == "worktree",
                "use worktree isolation in a managed checkout"
            );
            let cwd = tokio::fs::canonicalize(path)
                .await
                .context("workspace directory does not exist")?;
            ensure!(
                cwd == launch,
                "worktree source is outside the launch checkout"
            );
            cwd
        } else {
            directory(&path, &home).await?
        };
        ensure!(
            root.as_ref().is_none_or(|root| canonical.starts_with(root)),
            "directory is outside the launch workspace"
        );
        let cwd = canonical.to_str().context("workspace path is not UTF-8")?;
        let project = if project.is_none() && isolation == "worktree" {
            let cwd = cwd.to_owned();
            Some(
                self.db
                    .call(move |db| {
                        if let Some(w) = db.workspaces(false)?.into_iter().find(|w| w.cwd == cwd) {
                            return db.project(&w.project_id);
                        }
                        db.projects()?
                            .into_iter()
                            .find(|p| p.root == cwd)
                            .context("register the source checkout before creating a worktree")
                    })
                    .await?,
            )
        } else {
            project
        };
        let parent = launch.as_ref().map(|w| w.id.as_str());
        let background = background
            .unwrap_or_else(|| caller_background || launch.as_ref().is_some_and(|w| w.background));
        let policy = json!({"cwd":cwd,"projectId":project.as_ref().map(|p| &p.id),
            "workspaceId":parent,"isolation":isolation,"background":background});
        principal.check(self.policy.as_ref(), "workspace.create", &policy)?;
        if isolation == "worktree" {
            source["cwd"] = json!(cwd);
            source["projectId"] = json!(project.as_ref().map(|p| &p.id));
            let request = json!({"source":source,"title":title,"background":background,
                "metadata":metadata,"parentWorkspaceId":parent});
            // Keep the managed checkout state machine out of the enclosing RPC frame.
            let reply =
                Box::pin(wire::managed::create(self, principal, &request, key, false)).await?;
            let id = reply["workspace"]["id"]
                .as_str()
                .context("missing workspace identity")?
                .to_owned();
            return self
                .db
                .call(move |db| Ok(summary(&db.workspace(&id)?, &db.workspace_fields(&id)?)))
                .await;
        }
        let project = match project {
            Some(p) => {
                let project_dir = directory(Path::new(&p.root), &home).await?;
                ensure!(
                    canonical.starts_with(project_dir),
                    "directory is outside the selected project"
                );
                Some(p)
            }
            None => None,
        };
        let cwd = cwd.to_owned();
        let parent = parent.map(str::to_owned);
        let key = wire::managed::operation_key(key)?;
        let marker = tokio::fs::symlink_metadata(canonical.join(".git"))
            .await
            .ok();
        let git = marker.is_some_and(|m| m.is_dir() || m.is_file());
        let events = self.events.clone();
        let (w, fields) = self
            .db
            .call(move |db| {
                let directory_name = label(&cwd).to_owned();
                let w = Workspace {
                    id: String::new(),
                    project_id: project.map(|p| p.id).unwrap_or_default(),
                    name: title.as_ref().unwrap_or(&directory_name).clone(),
                    cwd,
                    kind: if git { "local_checkout" } else { "directory" }.into(),
                    background,
                    archived: false,
                };
                let (w, new) = db.create_local_workspace(
                    &key,
                    w,
                    title,
                    &json!(metadata),
                    parent.as_deref(),
                    &directory_name,
                )?;
                if new {
                    let _ = events.send(json!({"projectChanged":w.project_id,"registered":true}));
                }
                let fields = db.workspace_fields(&w.id)?;
                Ok((w, fields))
            })
            .await?;
        let _ = self.events.send(json!({"workspaceChanged":w.id}));
        Ok(summary(&w, &fields))
    }

    async fn cli_archive(
        self: &Arc<Self>,
        principal: &Principal,
        input: Archive,
        launch: Option<Workspace>,
        caller_archived: bool,
        key: String,
    ) -> Result<Value> {
        let id = checked(&input.workspace_id, 256)?.to_owned();
        ensure!(
            launch.as_ref().is_none_or(|workspace| workspace.id == id),
            "workspace is outside the launch scope"
        );
        let target = id.clone();
        let w = self.db.call(move |db| db.workspace(&target)).await?;
        principal.check(
            self.policy.as_ref(),
            "workspace.archive",
            &json!({"id":w.id,"workspaceId":w.id,"projectId":w.project_id,"cwd":w.cwd}),
        )?;
        ensure!(!caller_archived || w.archived, "launch agent is archived");
        if input.force {
            let mut report = self
                .mcp_archive(principal, input, launch, caller_archived, &key)
                .await?;
            let item = id.clone();
            let at = self
                .db
                .call(move |db| db.archive_workspace(&item, true))
                .await?;
            report["status"] = json!("archived");
            report["archivedAt"] = json!(at);
            return Ok(report);
        }
        let archived = self
            .dispatch(principal, "workspace.archive", json!({"id":id}), key)
            .await?;
        let mut result = json!({
            "workspaceId":id,
            "status":"archived",
            "archivedAt":archived["archivedAt"],
            "removedDirectory":false,
        });
        if w.kind == "worktree"
            && tokio::fs::metadata(&w.cwd)
                .await
                .is_ok_and(|info| info.is_dir())
        {
            result["directoryLeftBehind"] =
                json!({"path":w.cwd,"reason":"Worktree retained for recovery"});
        }
        Ok(result)
    }

    pub(crate) async fn archive_registered_worktree(
        &self,
        principal: &Principal,
        workspace: Workspace,
        key: &str,
    ) -> Result<Value> {
        ensure!(
            wire::managed::is_managed(&self.home, &workspace),
            "managed worktree required"
        );
        self.mcp_archive(
            principal,
            Archive {
                workspace_id: workspace.id.clone(),
                force: false,
            },
            Some(workspace),
            false,
            key,
        )
        .await
    }

    async fn mcp_archive(
        &self,
        principal: &Principal,
        input: Archive,
        launch: Option<Workspace>,
        caller_archived: bool,
        key: &str,
    ) -> Result<Value> {
        let id = checked(&input.workspace_id, 256)?.to_owned();
        ensure!(
            launch.as_ref().is_none_or(|w| w.id == id),
            "workspace is outside the launch scope"
        );
        let mut ports = self.script_ports.lock().await;
        let target = id.clone();
        let operation = key.to_owned();
        let (w, replay, agents) = self
            .db
            .call(move |db| {
                let w = db.workspace(&target)?;
                let replay = db.mcp_archive_receipt(&operation, &target)?;
                ensure!(
                    !w.archived || replay.is_some(),
                    "workspace is already archived"
                );
                let (replay, agents) = if let Some(receipt) = replay {
                    (true, receipt)
                } else {
                    ensure!(!caller_archived, "launch agent is archived");
                    (false, db.mcp_archive_candidates(&target)?)
                };
                Ok((w, replay, agents))
            })
            .await?;
        let binding = json!({"id":w.id,"workspaceId":w.id,"projectId":w.project_id,"cwd":w.cwd});
        principal.check(self.policy.as_ref(), "workspace.archive", &binding)?;
        let retire = if input.force {
            ensure!(
                launch.is_none()
                    && principal.origin == Origin::Local
                    && principal.session.is_none()
                    && !self.remote_listener,
                "forced worktree retirement requires an unscoped local owner"
            );
            ensure!(
                wire::managed::is_managed(&self.home, &w),
                "forced worktree deletion is unavailable for unmanaged checkouts"
            );
            Some(retirement::Checkout::prepare(self, &w).await?)
        } else {
            None
        };
        for id in &agents {
            let mut binding = binding.clone();
            binding["id"] = json!(id);
            binding["agentId"] = json!(id);
            principal.check(self.policy.as_ref(), "agent.archive", &binding)?;
        }
        if !replay {
            self.setup_runs.ensure_idle(&id).await?;
            ensure!(
                !self.script_runs(&id).await?.iter().any(|r| r.running),
                "stop active workspace scripts before archiving"
            );
            let workspace = id.clone();
            let candidates = agents.clone();
            let key = key.to_owned();
            self.db
                .call(move |db| db.mcp_archive_workspace(&key, &workspace, &candidates))
                .await?;
        }
        if !replay || w.archived {
            ports.clear(&id);
            self.config.write().await.tunnels.close_workspace(&id).await;
            self.index.evict(&id).await?;
            let _ = self
                .events
                .send(json!({"workspaceChanged":id,"archiveChanged":"workspaces"}));
            if !agents.is_empty() {
                let _ = self
                    .events
                    .send(json!({"workspaceChanged":id,"archiveChanged":"agents"}));
                for agent in &agents {
                    let _ = self
                        .events
                        .send(json!({"agentId":agent,"kind":"agent_archived"}));
                }
            }
        }
        let mut result =
            json!({"workspaceId":id,"archivedAgentIds":agents,"removedDirectory":false});
        if w.kind == "worktree" {
            result["directoryLeftBehind"] =
                json!({"path":w.cwd,"reason":"Worktree retained for recovery"});
        }
        if let Some(retire) = retire {
            let retained = retire.relocate().await.context(
                "workspace archived; checkout relocation was not confirmed; inspect the original and recovery paths")?;
            result["removedDirectory"] = json!(true);
            result["directoryLeftBehind"] = json!({
                "path":retained, "reason":"Worktree moved intact for recovery",
            });
        }
        Ok(result)
    }
}

fn label(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or(path)
}
