//! Local-only project removal, with recoverable retirement of confirmed workspaces.
use super::*;
use pilsner_storage::ProjectRemovalPlan;
use pilsner_terminal::{TerminalClient, TerminalInfo};
use std::path::Path;

pub(super) fn authorize(
    actor: &access::Principal,
    policy: &dyn access::AccessPolicy,
    args: &Value,
    graphical: bool,
) -> Result<()> {
    let check = |method| {
        actor
            .check(policy, method, args)
            .context("project deletion denied")
    };
    if graphical {
        check("project.remove.request")?;
    }
    check("project.delete")
}

impl Host {
    async fn retirement_roster(
        &self,
        plan: &ProjectRemovalPlan,
    ) -> Result<Option<(TerminalClient, Vec<TerminalInfo>)>> {
        let Some(worker) = self.existing_worker().await? else {
            return Ok(None);
        };
        let mut terminals = Vec::new();
        for mut info in tokio::time::timeout(Duration::from_secs(3), worker.list()).await?? {
            if info.exit_code.is_some() {
                continue;
            }
            let (cached, _) = self.terminals.metadata(&info.id);
            let selected = |id: &String| plan.workspaces.contains(id);
            if !info.workspace.as_ref().is_some_and(selected)
                && !cached.as_ref().is_some_and(selected)
            {
                continue;
            }
            ensure!(
                info.workspace
                    .as_ref()
                    .zip(cached.as_ref())
                    .is_none_or(|(a, b)| a == b),
                "terminal workspace binding changed"
            );
            info.workspace = info.workspace.or(cached);
            terminals.push(info);
        }
        terminals.sort_by(|a, b| a.id.cmp(&b.id));
        ensure!(
            terminals.len() <= 256,
            "project contains too many terminals"
        );
        Ok(Some((worker, terminals)))
    }

    fn authorize_retirement(&self, actor: &access::Principal, id: &str) -> Result<()> {
        ensure!(
            actor.origin == access::Origin::Local && self.listen.ip().is_loopback(),
            "project removal requires a local owner and a loopback daemon listener"
        );
        authorize(actor, self.policy.as_ref(), &json!({"projectId":id}), true)
    }

    pub(super) async fn preview_project_retirement(
        &self,
        actor: &access::Principal,
        id: &str,
    ) -> Result<ProjectRemovalPlan> {
        self.authorize_retirement(actor, id)?;
        let key = id.to_owned();
        let mut plan = self
            .db
            .call(move |db| db.project_removal_plan(&key))
            .await?;
        self.authorize_retirement_members(actor, id, &plan).await?;
        if let Some((_, roster)) = self.retirement_roster(&plan).await? {
            for info in &roster {
                self.authorize_retirement_terminal(actor, info).await?;
            }
            plan.terminals = roster.into_iter().map(|terminal| terminal.id).collect();
        }
        Ok(plan)
    }

    pub(super) async fn retire_project(
        &self,
        actor: &access::Principal,
        id: &str,
        key: &str,
        plan: ProjectRemovalPlan,
    ) -> Result<Value> {
        self.authorize_retirement(actor, id)?;
        let mut ports = self.script_ports.lock().await;
        let (project, operation, expected) = (id.to_owned(), key.to_owned(), plan.clone());
        if self
            .db
            .call(move |db| db.project_removal_receipt(&operation, &project, &expected))
            .await?
        {
            return Ok(json!(plan.workspaces));
        }
        ensure!(
            self.preview_project_retirement(actor, id).await? == plan,
            "project contents changed; review them before removing"
        );
        for workspace in &plan.workspaces {
            self.setup_runs.ensure_idle(workspace).await?;
            ensure!(
                !self
                    .script_runs(workspace)
                    .await?
                    .iter()
                    .any(|run| run.running),
                "stop active workspace scripts before removing the project"
            );
        }
        let roster = self.retirement_roster(&plan).await?;
        let listed: Vec<_> = roster
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|row| row.id.clone()))
            .collect();
        ensure!(
            listed == plan.terminals,
            "project terminals changed; review them before removing"
        );
        if let Some((_, rows)) = &roster {
            for info in rows {
                self.authorize_retirement_terminal(actor, info).await?;
            }
        }
        let mut workers = Vec::new();
        for (agent, _) in &plan.running {
            workers.push((agent, self.lock_worker(agent).await));
        }
        let project = id.to_owned();
        let current = self
            .db
            .call(move |db| db.project_removal_plan(&project))
            .await?;
        ensure!(
            current.workspaces == plan.workspaces
                && current.agents == plan.agents
                && current.running == plan.running,
            "project contents changed; review them before removing"
        );
        for (agent, worker) in &workers {
            let Some((worker, _)) = worker else {
                anyhow::bail!("confirmed turn is no longer available");
            };
            self.hold_locked(agent, Some((actor, "agent.stop"))).await?;
            tokio::time::timeout(Duration::from_secs(3), worker.stop_after_hold()).await??;
        }
        drop(workers);
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let project = id.to_owned();
                let current = self
                    .db
                    .call(move |db| db.project_removal_plan(&project))
                    .await?;
                ensure!(
                    current
                        .running
                        .iter()
                        .all(|turn| plan.running.contains(turn)),
                    "project turns changed; review them before removing"
                );
                if current.running.is_empty() {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .context("confirmed turns did not stop")??;
        if let Some((worker, rows)) = roster {
            for info in &rows {
                self.authorize_retirement_terminal(actor, info).await?;
                tokio::time::timeout(Duration::from_secs(3), worker.close(&info.id)).await??;
            }
        }
        ensure!(
            self.retirement_roster(&plan)
                .await?
                .is_none_or(|(_, rows)| rows.is_empty()),
            "project terminals changed; review them before removing"
        );
        wire::commit_project_retirement(self, actor, id, key, &plan).await?;
        for workspace in &plan.workspaces {
            ports.clear(workspace);
            self.config
                .write()
                .await
                .tunnels
                .close_workspace(workspace)
                .await;
            self.index.evict(workspace).await?;
        }
        Ok(json!(plan.workspaces))
    }

    async fn authorize_retirement_members(
        &self,
        actor: &access::Principal,
        id: &str,
        plan: &ProjectRemovalPlan,
    ) -> Result<()> {
        let (workspaces, agents) = (plan.workspaces.clone(), plan.agents.clone());
        let (workspaces, agents) = self
            .db
            .call(move |db| {
                let workspaces = workspaces
                    .iter()
                    .map(|id| db.workspace(id))
                    .collect::<Result<Vec<_>>>()?;
                let agents = agents
                    .iter()
                    .map(|id| db.agent(id))
                    .collect::<Result<Vec<_>>>()?;
                Ok((workspaces, agents))
            })
            .await?;
        for workspace in &workspaces {
            actor.check(
                self.policy.as_ref(),
                "workspace.archive",
                &json!({
                    "id":workspace.id,"workspaceId":workspace.id,"projectId":id,"cwd":workspace.cwd
                }),
            )?;
        }
        for agent in agents {
            let workspace = workspaces
                .iter()
                .find(|workspace| workspace.id == agent.workspace_id)
                .context("project contents changed; review them before removing")?;
            let scope = json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id,
                "projectId":id,"cwd":workspace.cwd});
            actor.check(self.policy.as_ref(), "agent.archive", &scope)?;
            if plan.running.iter().any(|(running, _)| running == &agent.id) {
                actor.check(self.policy.as_ref(), "agent.stop", &scope)?;
            }
        }
        Ok(())
    }

    async fn authorize_retirement_terminal(
        &self,
        actor: &access::Principal,
        info: &TerminalInfo,
    ) -> Result<()> {
        let id = info
            .workspace
            .clone()
            .context("terminal has no workspace")?;
        let workspace = self.db.call(move |db| db.workspace(&id)).await?;
        ensure!(
            !workspace.archived && info.cwd.starts_with(Path::new(&workspace.cwd)),
            "terminal checkout changed"
        );
        let target =
            json!({"id":info.id,"terminalId":info.id,"workspaceId":workspace.id,"cwd":info.cwd});
        actor.check(self.policy.as_ref(), "kill_terminal_request", &target)?;
        actor.check(self.policy.as_ref(), "terminal.close", &target)
    }

    pub(super) async fn delete_project(
        &self,
        actor: &access::Principal,
        args: &Value,
        key: &str,
        graphical: bool,
    ) -> Result<Value> {
        ensure!(
            actor.origin == access::Origin::Local && self.listen.ip().is_loopback(),
            "project deletion requires a local owner and a loopback daemon listener"
        );
        let id = args
            .as_object()
            .filter(|fields| fields.len() == 1)
            .and_then(|fields| fields.get("projectId"))
            .and_then(Value::as_str)
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 256
                    && id.trim() == *id
                    && !id.chars().any(char::is_control)
            })
            .context("invalid project ID")?;
        authorize(actor, self.policy.as_ref(), args, graphical)?;
        wire::commit_project_deletion(self, actor, id, key, graphical)
            .await
            .map_err(|error| {
                let message = match error.to_string().as_str() {
                    "project still has workspaces or workspace-linked automation" => {
                        "project still has workspaces or workspace-linked automation"
                    }
                    "project creation or checkout setup is unsettled" => {
                        "project creation or checkout setup is unsettled"
                    }
                    "operation key already used for different input" => {
                        "operation key already used for different input"
                    }
                    "project not found" => "project not found",
                    "project deletion denied" => "project deletion denied",
                    _ => "project deletion failed",
                };
                anyhow::anyhow!(message)
            })?;
        Ok(json!({"projectId":id,"removedWorkspaceIds":[]}))
    }
}

pub(super) fn valid_wire_id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
    })
}
