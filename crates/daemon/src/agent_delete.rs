//! Local deletion of a single inactive, unreferenced conversation.
use super::*;
use crate::access::{AccessPolicy, Origin, Principal};

fn authorize(
    actor: &Principal,
    policy: &dyn AccessPolicy,
    id: &str,
    workspace: &str,
    graphical: bool,
) -> Result<()> {
    let scope = json!({"agentId":id,"id":id,"workspaceId":workspace});
    let check = |method| {
        actor
            .check(policy, method, &scope)
            .context("agent deletion denied")
    };
    check("agent.get")?;
    if graphical {
        check("delete_agent_request")?;
    }
    check("agent.delete")
}

impl Host {
    pub(super) async fn delete_agent(
        self: &Arc<Self>,
        actor: &Principal,
        input: &Value,
        key: String,
        graphical: bool,
    ) -> Result<Value> {
        ensure!(
            actor.origin == Origin::Local && self.listen.ip().is_loopback(),
            "agent deletion requires a local owner on a loopback host"
        );
        ensure!(
            input.as_object().is_some_and(|o| o.len() == 1)
                && project_delete::valid_wire_id(&input["id"])
                && project_delete::valid_wire_id(&json!(key)),
            "expected one agent ID and a valid operation key"
        );
        let selector = dispatch::string(input, "id")?;
        let guard = self.agent_target_edits.clone().lock_owned().await;
        let actor = actor.clone();
        let host = self.clone();
        // An accepted operation owns its cleanup even when the requesting socket closes.
        tokio::spawn(async move {
            let _guard = guard;
            host.remove_inactive_agent(actor, selector, key, graphical)
                .await
        })
        .await
        .context("agent deletion interrupted")?
    }

    async fn remove_inactive_agent(
        &self,
        actor: Principal,
        selector: String,
        key: String,
        graphical: bool,
    ) -> Result<Value> {
        let lookup = (key.clone(), selector.clone());
        let (id, workspace, replay) = self
            .db
            .call(move |db| db.resolve_agent_deletion(&lookup.0, &lookup.1))
            .await
            .map_err(|error| match error.to_string().as_str() {
                "agent ID prefix is ambiguous" => anyhow::anyhow!("agent ID prefix is ambiguous"),
                "operation key already used for different input" => {
                    anyhow::anyhow!("conflicting deletion key")
                }
                _ => anyhow::anyhow!("agent not found"),
            })?;
        ensure!(
            !graphical || id == selector,
            "graphical deletion requires an exact ID"
        );
        authorize(&actor, self.policy.as_ref(), &id, &workspace, graphical)?;
        let receipt = json!({"deletedCount":1,"agentIds":[id]});
        if replay {
            return Ok(receipt);
        }
        let home = self.home.clone();
        let target = id.clone();
        let schedules = tokio::task::spawn_blocking(move || {
            pilsner_automation::Store::open(&home)?.guard_agent_removal(&target)
        })
        .await?
        .context("remove any schedules or heartbeats targeting this agent first")?;

        let reloads = self.agent_reloads.lock().await;
        ensure!(!reloads.contains_key(&id), "agent reload is in progress");
        let mut workers = self.workers.lock().await;
        ensure!(!*self.stop.borrow(), "host is shutting down");
        let dispatch = workers
            .get(&id)
            .map(|worker| {
                ensure!(
                    worker.pending.count() == 0 && !*worker.closing.borrow(),
                    "agent is active"
                );
                worker
                    .dispatch
                    .clone()
                    .try_lock_owned()
                    .context("agent is busy")
            })
            .transpose()?;
        let events = self.events.clone();
        let grants = self.grants.clone();
        let completion = self.completion.clone();
        let policy = self.policy.clone();
        let target = id.clone();
        self.db
            .call(move |db| {
                let _schedules = schedules;
                authorize(&actor, policy.as_ref(), &target, &workspace, graphical)?;
                if db
                    .delete_idle_agent(&key, &selector, &target, &workspace)
                    .context("agent is active, has dependent records or cannot be removed")?
                {
                    grants.clear(&target);
                    completion.stop(&target);
                    let _ = events.send(json!({"agentRemoved":target}));
                    let _ = events
                        .send(json!({"workspaceChanged":workspace,"archiveChanged":"agents"}));
                }
                Ok(())
            })
            .await?;
        let removed = workers.remove(&id);
        drop(workers);
        drop(reloads);
        if let Some(worker) = removed {
            // The commit is durable even if this already idle runtime has just exited.
            let _ = worker.drain().await;
        }
        drop(dispatch);
        Ok(receipt)
    }
}
