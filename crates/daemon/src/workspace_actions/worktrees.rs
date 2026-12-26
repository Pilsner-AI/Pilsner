//! Join live Git branches to the host's managed checkout identities.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    path: Option<String>,
    name: Option<String>,
    #[serde(default)]
    force: bool,
}

impl Host {
    pub(super) async fn managed_worktrees(
        &self,
        principal: &Principal,
        query: Query,
        launch: Option<Workspace>,
        caller_archived: bool,
        archive_key: Option<String>,
    ) -> Result<Value> {
        ensure!(
            query.name.is_some() == archive_key.is_some()
                && (!query.force || archive_key.is_some()),
            "invalid worktree selection"
        );
        if let Some(name) = &query.name {
            checked(name, 4096)?;
        }
        let path = query
            .path
            .as_deref()
            .or_else(|| launch.as_ref().map(|w| w.cwd.as_str()))
            .context("specify a registered repository")?;
        ensure!(
            Path::new(path).is_absolute(),
            "repository path must be absolute"
        );
        let cwd = tokio::fs::canonicalize(path)
            .await
            .context("repository directory does not exist")?;
        let cwd = cwd.to_str().context("invalid repository path")?.to_owned();
        if let Some(w) = &launch {
            ensure!(w.cwd == cwd, "repository is outside the launch workspace");
            ensure!(
                !w.archived || archive_key.is_some(),
                "launch workspace is archived"
            );
        }
        let scope = launch.as_ref().map(|w| w.id.clone());
        let context = scope.clone();
        let operation = archive_key.clone();
        let project_id = launch.as_ref().map(|w| w.project_id.clone());
        let (project, candidates) = self
            .db
            .call(move |db| {
                let project = if let Some(id) = &project_id {
                    db.project(id)?
                } else {
                    db.worktree_project(&cwd)?
                };
                ensure!(project.kind == "git", "project is not a Git repository");
                let replay = operation
                    .as_deref()
                    .map(|k| db.archived_workspace_for_key(k))
                    .transpose()?
                    .flatten();
                let rows =
                    db.project_worktrees(&project.id, scope.as_deref(), replay.as_deref())?;
                Ok((project, rows))
            })
            .await?;
        let root = Path::new(&project.root);
        ensure!(
            !root.starts_with(&self.home)
                && !self.home.starts_with(root)
                && tokio::fs::canonicalize(root).await? == root,
            "invalid repository root"
        );
        let binding = json!({"projectId":project.id,"workspaceId":context,"cwd":project.root});
        principal.check(self.policy.as_ref(), "workspace.list", &binding)?;
        principal.check(self.policy.as_ref(), "git.status", &binding)?;
        if archive_key.is_none() {
            principal.check(self.policy.as_ref(), "agent.list", &binding)?;
        }
        let live = pilsner_workspaces::execute(root, "worktree.list", json!({})).await?;
        let branches: HashMap<_, _> = live["worktrees"]
            .as_array()
            .context("invalid Git worktree list")?
            .iter()
            .filter(|item| item.get("prunable").is_none())
            .filter_map(|item| {
                Some((
                    item["worktree"].as_str()?,
                    item["branch"]
                        .as_str()
                        .and_then(|name| name.strip_prefix("refs/heads/")),
                ))
            })
            .collect();
        let mut entries = Vec::new();
        let mut target = None;
        for (w, agent) in candidates {
            if !wire::managed::is_managed(&self.home, &w) {
                continue;
            }
            let retained = (query.force && w.archived)
                .then(|| retirement::destination(&w))
                .transpose()?;
            let branch = branches
                .get(w.cwd.as_str())
                .or_else(|| {
                    retained
                        .as_ref()
                        .and_then(|path| path.to_str())
                        .and_then(|path| branches.get(path))
                })
                .copied();
            let Some(branch) = branch else {
                continue;
            };
            let name = label(&w.cwd);
            if let Some(selected) = query.name.as_deref() {
                if selected == name || Some(selected) == branch || selected == w.cwd {
                    ensure!(
                        target.is_none(),
                        "ambiguous worktree; specify the absolute path"
                    );
                    target = Some((w.id, name.to_owned()));
                }
            } else {
                entries.push(json!({"name":name,"branch":branch.unwrap_or("-"),
                    "cwd":w.cwd,"agent":agent.as_deref().unwrap_or("-")}));
            }
        }
        let Some(key) = archive_key else {
            return Ok(Value::Array(entries));
        };
        let (workspace_id, name) = target.context("worktree not found in this repository")?;
        let result = self
            .mcp_archive(
                principal,
                Archive {
                    workspace_id,
                    force: query.force,
                },
                launch,
                caller_archived,
                &key,
            )
            .await?;
        Ok(
            json!({"name":name,"status":"archived","removedAgents":result["archivedAgentIds"],
            "removedDirectory":result["removedDirectory"],"directoryLeftBehind":result["directoryLeftBehind"]}),
        )
    }
}
