//! Keep a scheduled run separate from the workspace that authorized it.
use super::*;
use crate::{access::Principal, dispatch::string, wire::managed};
use pilsner_storage::{Project, Workspace};
use pilsner_workspaces::creation::{SetupState, WorktreeSource};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunOptions {
    archive_on_finish: bool,
    #[serde(default)]
    isolation: Isolation,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Isolation {
    #[default]
    Local,
    Worktree,
}

impl Host {
    pub(super) async fn schedule_workspace(
        &self,
        actor: &Principal,
        mut args: Value,
        key: &str,
    ) -> Result<Value> {
        let run: RunOptions = serde_json::from_value(args["scheduleRun"].clone())
            .context("invalid schedule run options")?;
        ensure!(
            key.starts_with("automation-")
                && args["background"] == true
                && args["prompt"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty()),
            "invalid schedule invocation"
        );
        let archive = run.archive_on_finish;
        let source = string(&args, "workspaceId")?;
        let name = pilsner_storage::normalized_title(&args["title"])?
            .unwrap_or_else(|| "Scheduled task".into());
        let (parent, project) = self
            .db
            .call(move |db| {
                let parent = db.workspace(&source)?;
                let project = db.project(&parent.project_id)?;
                Ok((parent, project))
            })
            .await?;
        let worktree = run.isolation == Isolation::Worktree;
        let scope = json!({"workspaceId":parent.id,"projectId":parent.project_id,
            "cwd":parent.cwd,"background":true,"isolation":if worktree {"worktree"} else {"local"}});
        actor.check(self.policy.as_ref(), "workspace.inspect", &scope)?;
        actor.check(self.policy.as_ref(), "workspace.create", &scope)?;
        let (workspace, new) = if worktree {
            self.scheduled_checkout(actor, parent, project, key, name, archive)
                .await?
        } else {
            let key = key.to_owned();
            self.db
                .call(move |db| db.create_scheduled_workspace(&key, &parent.id, &name, archive))
                .await?
        };
        if new {
            let _ = self.events.send(json!({"workspaceChanged":workspace.id}));
        }
        args["workspaceId"] = json!(workspace.id);
        args["cwd"] = json!(workspace.cwd);
        args.as_object_mut().unwrap().remove("scheduleRun");
        actor.check(self.policy.as_ref(), "agent.create", &args)?;
        Ok(args)
    }

    async fn scheduled_checkout(
        &self,
        actor: &Principal,
        parent: Workspace,
        project: Project,
        key: &str,
        name: String,
        archive: bool,
    ) -> Result<(Workspace, bool)> {
        let identity = managed::operation_key(key)?;
        let source: WorktreeSource = serde_json::from_value(json!({
            "kind":"worktree","action":"branch-off","projectId":project.id,
            "cwd":parent.cwd,"worktreeSlug":format!("schedule-{}", &identity[4..20])
        }))?;
        managed::authorize_checkout(self, actor, &project, &source)?;
        let (key, source_id, name) = (key.to_owned(), parent.id, name);
        let (id, key, source_id, name) = self
            .db
            .call(move |db| {
                let id = db.reserve_scheduled_worktree(&key, &source_id, &name, archive)?;
                Ok((id, key, source_id, name))
            })
            .await?;
        // A scheduled launch does not grant permission to copy ignored files or run setup.
        let (ready, fields) =
            managed::prepare_checkout(self, &project, &id, &source, false).await?;
        if let SetupState::Failed { error } = ready.setup {
            anyhow::bail!("scheduled checkout setup failed: {error}");
        }
        let workspace = Workspace {
            id,
            project_id: project.id,
            name,
            cwd: ready.path.to_str().context("invalid worktree path")?.into(),
            kind: "worktree".into(),
            archived: false,
            background: true,
        };
        self.db
            .call(move |db| {
                db.publish_scheduled_worktree(&key, &source_id, workspace, &fields, archive)
            })
            .await
    }

    pub(super) async fn settle_schedule(
        &self,
        actor: &Principal,
        workspace: &str,
        agent: &str,
    ) -> Result<()> {
        let mut ports = self.script_ports.lock().await;
        let idle = self
            .script_runs(workspace)
            .await
            .is_ok_and(|runs| !runs.iter().any(|run| run.running));
        let holder = actor.clone();
        let policy = self.policy.clone();
        let id = workspace.to_owned();
        let target = agent.to_owned();
        let archived = self
            .db
            .call(move |db| {
                let ws = db.workspace(&id)?;
                let mut scope =
                    json!({"id":id,"workspaceId":id,"projectId":ws.project_id,"cwd":ws.cwd});
                let can_archive = idle
                    && holder
                        .check(policy.as_ref(), "connect", &Value::Null)
                        .is_ok()
                    && holder
                        .check(policy.as_ref(), "workspace.archive", &scope)
                        .is_ok();
                scope["id"] = json!(target);
                scope["agentId"] = json!(target);
                if !can_archive
                    || holder
                        .check(policy.as_ref(), "agent.archive", &scope)
                        .is_err()
                {
                    db.retain_scheduled_workspace(&id, &target)?;
                    return Ok(false);
                }
                db.finish_scheduled_workspace(&id, &target)
            })
            .await?;
        if archived {
            ports.clear(workspace);
            self.config
                .write()
                .await
                .tunnels
                .close_workspace(workspace)
                .await;
            self.publish_agent_archive(agent, workspace, true);
            let _ = self
                .events
                .send(json!({"workspaceChanged":workspace,"archiveChanged":"workspaces"}));
            self.index.evict(workspace).await?;
        }
        Ok(())
    }
}
