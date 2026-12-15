//! Keep a scheduled run separate from the workspace that authorized it.
use super::*;
use crate::{access::Principal, dispatch::string};

impl Host {
    pub(super) async fn schedule_workspace(
        &self,
        actor: &Principal,
        mut args: Value,
        key: &str,
    ) -> Result<Value> {
        let run = &args["scheduleRun"];
        ensure!(
            key.starts_with("automation-")
                && args["background"] == true
                && args["prompt"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
                && run.as_object().is_some_and(|obj| obj.len() == 1),
            "invalid schedule invocation"
        );
        let archive = run["archiveOnFinish"]
            .as_bool()
            .context("invalid schedule retention")?;
        let source = string(&args, "workspaceId")?;
        let name = pilsner_storage::normalized_title(&args["title"])?
            .unwrap_or_else(|| "Scheduled task".into());
        let creator = actor.clone();
        let policy = self.policy.clone();
        let key = key.to_owned();
        let (workspace, new) = self
            .db
            .call(move |db| {
                let parent = db.workspace(&source)?;
                let scope = json!({"workspaceId":parent.id,"projectId":parent.project_id,
                "cwd":parent.cwd,"background":true,"isolation":"local"});
                creator.check(policy.as_ref(), "workspace.inspect", &scope)?;
                creator.check(policy.as_ref(), "workspace.create", &scope)?;
                db.create_scheduled_workspace(&key, &source, &name, archive)
            })
            .await?;
        if new {
            let _ = self.events.send(json!({"workspaceChanged":workspace.id}));
        }
        args["workspaceId"] = json!(workspace.id);
        args["cwd"] = json!(workspace.cwd);
        args.as_object_mut().unwrap().remove("scheduleRun");
        actor.check(self.policy.as_ref(), "agent.create", &args)?;
        Ok(args)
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
