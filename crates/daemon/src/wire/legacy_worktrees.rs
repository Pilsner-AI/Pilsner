//! Compatibility routes backed by the registered managed-worktree lifecycle.
use super::{Host, managed, session_frame};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_storage::{Project, Workspace};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub(super) const CREATE: &str = "create_paseo_worktree_request";
pub(super) const LIST: &str = "paseo_worktree_list_request";
pub(super) const ARCHIVE: &str = "paseo_worktree_archive_request";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    cwd: String,
    project_id: Option<String>,
    worktree_slug: Option<String>,
    ref_name: Option<String>,
    action: Option<pilsner_workspaces::creation::WorktreeAction>,
    name_context: Option<String>,
    attachments: Option<Vec<Value>>,
    first_agent_context: Option<FirstAgentContext>,
    checkout_source: Option<ChangeSource>,
    github_pr_number: Option<u64>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ChangeSource {
    ChangeRequest {
        number: u64,
        forge: Option<pilsner_forge::Forge>,
        project_path: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FirstAgentContext {
    prompt: Option<String>,
    #[serde(default)]
    attachments: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct List {
    cwd: Option<String>,
    repo_root: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Archive {
    workspace_id: Option<String>,
    worktree_path: Option<String>,
    repo_root: Option<String>,
    branch_name: Option<String>,
    scope: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    delete_worktree_from_disk: bool,
}

fn error(request: &Value, code: &str, message: &str) -> Value {
    let error = json!({"code":code,"message":message});
    let body = match request["type"].as_str() {
        Some(CREATE) => {
            json!({"workspace":null,"setupTerminalId":null,"error":message,"errorCode":code})
        }
        Some(LIST) => json!({"worktrees":[],"error":error}),
        _ => json!({"success":false,"removedAgents":[],"removedDirectory":false,"error":error}),
    };
    response(request, body)
}

fn response(request: &Value, mut body: Value) -> Value {
    body["requestId"] = request["requestId"].clone();
    let kind = match request["type"].as_str() {
        Some(CREATE) => "create_paseo_worktree_response",
        Some(LIST) => "paseo_worktree_list_response",
        _ => "paseo_worktree_archive_response",
    };
    session_frame(kind, body)
}

pub(super) fn busy(request: &Value) -> Value {
    error(request, "UNKNOWN", "Worktree requests are busy")
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let op = Operation {
        host,
        actor,
        lease,
        request: request.clone(),
    };
    match tokio::spawn(op.run()).await {
        Ok(Ok(body)) => response(&request, body),
        Ok(Err(_)) => error(
            &request,
            "NOT_ALLOWED",
            "The worktree request or registered checkout is unavailable",
        ),
        Err(_) => error(
            &request,
            "UNKNOWN",
            "Worktree outcome unknown; inspect the workspace before retrying",
        ),
    }
}

struct Operation {
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
}

impl Operation {
    async fn run(self) -> Result<Value> {
        let _permit = self.host.history_reads.try_acquire()?;
        let mut input = self
            .request
            .as_object()
            .context("Invalid worktree request")?
            .clone();
        input.remove("type");
        input.remove("requestId");
        let input = Value::Object(input);
        let key = self.request["requestId"]
            .as_str()
            .filter(|key| !key.is_empty() && key.len() <= 256 && !key.chars().any(char::is_control))
            .context("Invalid worktree request key")?;
        self.current()?;
        match self.request["type"].as_str() {
            Some(CREATE) => self.create(serde_json::from_value(input)?, key).await,
            Some(LIST) => self.list(serde_json::from_value(input)?).await,
            Some(ARCHIVE) => self.archive(serde_json::from_value(input)?, key).await,
            _ => anyhow::bail!("Invalid worktree operation"),
        }
    }

    fn current(&self) -> Result<()> {
        ensure!(!*self.host.stop.borrow(), "Stopping");
        if let Some(lease) = &self.lease {
            ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
        }
        self.actor
            .check(self.host.policy.as_ref(), "connect", &Value::Null)
    }

    fn check(&self, method: &str, scope: &Value) -> Result<()> {
        self.current()?;
        self.actor.check(self.host.policy.as_ref(), method, scope)
    }

    async fn project(&self, cwd: &str, project: Option<&str>) -> Result<Project> {
        validate_path(cwd)?;
        validate_text(project, 256)?;
        let cwd = cwd.to_owned();
        let project_id = project.map(str::to_owned);
        let project = self
            .host
            .db
            .call(move |db| {
                let registered = db.worktree_project(&cwd)?;
                ensure!(
                    project_id.is_none_or(|id| id == registered.id),
                    "Checkout is outside the project"
                );
                Ok(registered)
            })
            .await?;
        let root = Path::new(&project.root);
        ensure!(
            !root.starts_with(&self.host.home)
                && !self.host.home.starts_with(root)
                && tokio::fs::canonicalize(root).await? == root,
            "Registered repository is unavailable"
        );
        Ok(project)
    }

    async fn create(&self, input: Create, key: &str) -> Result<Value> {
        validate_text(input.worktree_slug.as_deref(), 100)?;
        validate_text(input.ref_name.as_deref(), 512)?;
        // These old fields are naming hints only. This route never starts a
        // provider or reads attachment references.
        ensure!(
            input
                .name_context
                .as_ref()
                .is_none_or(|name| name.len() <= 32 * 1024)
                && input
                    .attachments
                    .as_ref()
                    .is_none_or(|items| items.len() <= 32)
                && input.first_agent_context.as_ref().is_none_or(|ctx| {
                    ctx.prompt
                        .as_ref()
                        .is_none_or(|prompt| prompt.len() <= 32 * 1024)
                        && ctx.attachments.len() <= 32
                }),
            "Worktree naming context exceeds the limits"
        );
        let project = self
            .project(&input.cwd, input.project_id.as_deref())
            .await?;
        let binding = json!({"cwd":project.root,"projectId":project.id});
        self.check("workspace.create.request", &binding)?;
        self.check("git.status", &binding)?;
        if Path::new(&input.cwd) != Path::new(&project.root) {
            self.check(
                "git.status",
                &json!({"cwd":input.cwd,"projectId":project.id}),
            )?;
        }
        ensure!(
            tokio::fs::canonicalize(&input.cwd).await? == Path::new(&input.cwd),
            "Registered checkout is unavailable"
        );
        if let Some(reference) = &input.ref_name {
            ensure!(safe_ref_input(reference), "Invalid worktree reference");
        }
        let mut source = json!({
            "kind":"worktree","cwd":input.cwd,"projectId":project.id,
            "action":input.action,"refName":input.ref_name,"worktreeSlug":input.worktree_slug,
        });
        let approved = match (input.checkout_source, input.github_pr_number) {
            (None, None) => None,
            (modern, legacy) => {
                ensure!(
                    input.ref_name.is_none()
                        && input.action.is_none_or(|action| action
                            == pilsner_workspaces::creation::WorktreeAction::Checkout),
                    "Select either a change request or a local branch"
                );
                let (number, forge, path) = match (modern, legacy) {
                    (
                        Some(ChangeSource::ChangeRequest {
                            number,
                            forge,
                            project_path,
                        }),
                        None,
                    ) => (number, forge, project_path),
                    (None, Some(number)) => (number, Some(pilsner_forge::Forge::Github), None),
                    _ => anyhow::bail!("Only one change request source may be supplied"),
                };
                ensure!(
                    (1..=9_007_199_254_740_991).contains(&number),
                    "Invalid change request number"
                );
                let scope = Scope::resolve(&self.host, input.cwd.clone(), None).await?;
                let project_id = project.id.clone();
                let anchor = self
                    .host
                    .db
                    .call(move |db| {
                        let project = db.project(&project_id)?;
                        db.setup_source_workspace(&project)
                    })
                    .await?;
                let anchor = Scope::resolve(&self.host, project.root.clone(), Some(anchor)).await?;
                let bridge = {
                    let config = self.host.config.read().await;
                    ensure!(
                        config.forge.watch_enabled()
                            && config.trusted_workspaces.contains(&scope.id)
                            && config.trusted_workspaces.contains(&anchor.id),
                        "Change request checkout requires trusted workspaces and network opt-in"
                    );
                    config.forge.clone()
                };
                let (url, repository) = bridge.transfer_origin(&anchor.root).await?;
                ensure!(
                    url.starts_with("https://")
                        && forge.is_none_or(|forge| forge == repository.forge())
                        && path
                            .as_deref()
                            .is_none_or(|path| path == repository.project_path()),
                    "Change request does not match the approved HTTPS origin"
                );
                source["action"] = json!("checkout");
                source["checkoutSource"] = json!({"kind":"change_request","number":number,
                    "forge":repository.forge(),"projectPath":repository.project_path()});
                let binding = json!({"cwd":anchor.root,"workspaceId":anchor.id,"projectId":project.id,"source":source});
                self.check("git.fetch", &binding)?;
                let checked = pilsner_workspaces::remote_sync::prepare_remote_with_git(
                    &anchor.root,
                    &anchor.blocked,
                    "origin",
                    &url,
                    repository.host(),
                    repository.project_path(),
                    bridge.git_executable(),
                    pilsner_workspaces::remote_sync::Direction::Push,
                )
                .await?;
                pilsner_workspaces::remote_sync::recheck(&checked).await?;
                let config = self.host.config.read().await;
                ensure!(
                    bridge.same_configuration(&config.forge)
                        && config.trusted_workspaces.contains(&scope.id)
                        && config.trusted_workspaces.contains(&anchor.id),
                    "Change request authorization changed"
                );
                drop(config);
                self.check("git.fetch", &binding)?;
                Some(url)
            }
        };
        let body = json!({"source":source});
        self.current()?;
        managed::create_bound(
            &self.host,
            &self.actor,
            &body,
            &format!("legacy-worktree-create:{key}"),
            false,
            approved,
        )
        .await
    }

    async fn list(&self, input: List) -> Result<Value> {
        let scope = input
            .repo_root
            .as_deref()
            .or(input.cwd.as_deref())
            .context("Repository is required")?;
        let project = self.project(scope, None).await?;
        if let Some(repository) = &input.repo_root {
            ensure!(
                repository == &project.root,
                "Repository hint does not match the registration"
            );
        }
        if let Some(cwd) = input.cwd.as_deref().filter(|cwd| *cwd != scope) {
            ensure!(
                self.project(cwd, Some(&project.id)).await? == project,
                "Checkout is outside the project"
            );
        }
        let binding = json!({"cwd":project.root,"projectId":project.id});
        self.check("workspace.list", &binding)?;
        self.check("git.status", &binding)?;
        let key = project.id.clone();
        let rows = self
            .host
            .db
            .call(move |db| db.project_worktrees(&key, None, None))
            .await?;
        ensure!(rows.len() <= 512, "Too many registered worktrees");
        let live = live_worktrees(&project).await?;
        let mut worktrees = Vec::new();
        for (workspace, _) in rows {
            if !managed::is_managed(&self.host.home, &workspace) {
                continue;
            }
            let scope = workspace_scope(&workspace);
            if self.check("workspace.get", &scope).is_err()
                || self.check("git.status", &scope).is_err()
            {
                continue;
            }
            let Some(entry) = live.get(workspace.cwd.as_str()) else {
                continue;
            };
            let path = Path::new(&workspace.cwd);
            if tokio::fs::canonicalize(path)
                .await
                .is_ok_and(|current| current == path)
                && let Ok(metadata) = tokio::fs::metadata(path).await
                && let Ok(time) = metadata.created().or_else(|_| metadata.modified())
            {
                worktrees.push(json!({
                    "worktreePath":workspace.cwd,
                    "createdAt":chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339(),
                    "branchName":branch(entry),"head":entry["HEAD"],
                }));
            }
        }
        self.check("workspace.list", &binding)?;
        self.check("git.status", &binding)?;
        Ok(json!({"worktrees":worktrees,"error":null}))
    }

    async fn archive(&self, input: Archive, key: &str) -> Result<Value> {
        ensure!(
            input
                .scope
                .as_deref()
                .is_none_or(|scope| scope == "workspace")
                && !input.force
                && !input.delete_worktree_from_disk,
            "Only one workspace may be archived; checkout files are kept"
        );
        validate_text(input.workspace_id.as_deref(), 256)?;
        validate_text(input.branch_name.as_deref(), 512)?;
        for path in [&input.repo_root, &input.worktree_path]
            .into_iter()
            .flatten()
        {
            validate_path(path)?;
        }
        ensure!(
            input.workspace_id.is_some() || input.worktree_path.is_some(),
            "A worktree is required"
        );
        let operation_key = managed::operation_key(&format!("legacy-worktree-archive:{key}"))?;
        let lookup_key = operation_key.clone();
        let id = input.workspace_id.clone();
        let path = input.worktree_path.clone();
        let (workspace, project) = self
            .host
            .db
            .call(move |db| {
                let replay = db.archived_workspace_for_key(&lookup_key)?;
                let workspace = if let Some(id) = id.or(replay.clone()) {
                    db.workspace(&id)?
                } else {
                    let path = path.as_deref().context("A worktree is required")?;
                    let mut candidates = db
                        .workspaces(false)?
                        .into_iter()
                        .filter(|w| w.kind == "worktree" && w.cwd == path);
                    let workspace = candidates.next().context("Worktree is not registered")?;
                    ensure!(candidates.next().is_none(), "Select the exact workspace");
                    workspace
                };
                ensure!(
                    replay.is_none_or(|id| id == workspace.id),
                    "Request key belongs to another workspace"
                );
                let project = db.project(&workspace.project_id)?;
                Ok((workspace, project))
            })
            .await?;
        ensure!(
            managed::is_managed(&self.host.home, &workspace)
                && project.kind == "git"
                && input
                    .worktree_path
                    .as_ref()
                    .is_none_or(|path| path == &workspace.cwd)
                && input
                    .repo_root
                    .as_ref()
                    .is_none_or(|path| path == &project.root),
            "Worktree binding changed"
        );
        let binding = workspace_scope(&workspace);
        self.check("workspace.archive", &binding)?;
        self.check("git.status", &binding)?;
        let project_binding = json!({"cwd":project.root,"projectId":project.id});
        self.check("git.status", &project_binding)?;
        let root = Path::new(&project.root);
        let path = Path::new(&workspace.cwd);
        ensure!(
            !root.starts_with(&self.host.home)
                && !self.host.home.starts_with(root)
                && tokio::fs::canonicalize(root).await? == root
                && tokio::fs::canonicalize(path).await? == path,
            "Registered worktree is unavailable"
        );
        let live = live_worktrees(&project).await?;
        let entry = live
            .get(workspace.cwd.as_str())
            .context("Registered worktree is unavailable")?;
        ensure!(
            input
                .branch_name
                .as_deref()
                .is_none_or(|name| branch(entry) == Some(name)),
            "Worktree branch changed"
        );
        self.check("workspace.archive", &binding)?;
        let archived = self
            .host
            .archive_registered_worktree(&self.actor, workspace, &operation_key)
            .await?;
        Ok(json!({
            "success":true,"removedAgents":archived["archivedAgentIds"],"removedDirectory":false,
            "directoryLeftBehind":archived["directoryLeftBehind"],"error":null,
        }))
    }
}

fn workspace_scope(workspace: &Workspace) -> Value {
    json!({"id":workspace.id,"workspaceId":workspace.id,"cwd":workspace.cwd,"projectId":workspace.project_id})
}

async fn live_worktrees(project: &Project) -> Result<BTreeMap<String, Value>> {
    let listing =
        pilsner_workspaces::execute(Path::new(&project.root), "worktree.list", Value::Null).await?;
    let rows = listing["worktrees"]
        .as_array()
        .context("Git worktrees are unavailable")?;
    Ok(rows
        .iter()
        .filter(|entry| entry.get("prunable").is_none())
        .filter_map(|entry| {
            let path = entry["worktree"].as_str()?;
            let oid = entry["HEAD"].as_str()?;
            (matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| (path.to_owned(), entry.clone()))
        })
        .collect())
}

fn branch(entry: &Value) -> Option<&str> {
    entry["branch"]
        .as_str()?
        .strip_prefix("refs/heads/")
        .filter(|name| safe_ref_input(name))
}

fn validate_text(value: Option<&str>, cap: usize) -> Result<()> {
    ensure!(
        value.is_none_or(|text| !text.trim().is_empty()
            && text.len() <= cap
            && !text.chars().any(char::is_control)),
        "Invalid worktree field"
    );
    Ok(())
}

fn validate_path(value: &str) -> Result<()> {
    validate_text(Some(value), 4096)?;
    ensure!(
        Path::new(value).is_absolute(),
        "An exact absolute registration is required"
    );
    Ok(())
}

fn safe_ref_input(reference: &str) -> bool {
    !reference.starts_with(['-', '@'])
        && reference != "HEAD"
        && !reference.ends_with("/HEAD")
        && !reference.starts_with("refs/replace/")
        && !reference.contains("..")
        && !reference.contains("@{")
        && !reference
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || "~^:?*[\\".contains(ch))
}
