//! Scoped MCP access to the host's live permission requests.
use super::*;
use crate::access::{Origin, Principal};
use pilsner_runtime::{PermissionId, PermissionKind, PermissionQuestions, PermissionRequest};
use pilsner_storage::Agent;
use std::collections::HashSet;

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "mcp.permission.list" | "mcp.permission.respond" | "permission.question.inspect"
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: Option<String>,
    agent: Option<String>,
    args: Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    capabilities: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Respond {
    agent_id: String,
    request_id: PermissionId,
    response: Value,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inspect {
    agent_id: String,
    request_id: PermissionId,
}

fn valid_context(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

fn scope(agent: &Agent) -> Value {
    json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id})
}

struct Launch {
    workspace: Option<String>,
    caller: Option<String>,
}

impl Launch {
    fn resolve(
        db: &Store,
        request: Request,
        actor: &Principal,
        policy: &dyn access::AccessPolicy,
    ) -> Result<Self> {
        let mut workspace = request.workspace;
        let caller = request.agent;
        ensure!(
            workspace.as_deref().is_none_or(valid_context)
                && caller.as_deref().is_none_or(valid_context),
            "invalid permission tool launch context"
        );
        if let Some(id) = &caller {
            let agent = db.agent(id).context("unknown launch agent")?;
            ensure!(!agent.archived, "launch agent is archived");
            ensure!(
                workspace
                    .as_ref()
                    .is_none_or(|id| id == &agent.workspace_id),
                "launch agent is outside the launch workspace"
            );
            actor.check(policy, "agent.get", &scope(&agent))?;
            workspace = Some(agent.workspace_id);
        }
        if let Some(id) = &workspace {
            ensure!(!db.workspace(id)?.archived, "launch workspace is archived");
        }
        Ok(Self { workspace, caller })
    }

    fn allows(&self, db: &Store, target: &Agent) -> Result<bool> {
        if target.archived
            || self
                .workspace
                .as_ref()
                .is_some_and(|id| id != &target.workspace_id)
            || db.workspace(&target.workspace_id)?.archived
        {
            return Ok(false);
        }
        let Some(caller) = self.caller.as_deref() else {
            return Ok(true);
        };
        if target.id == caller {
            return Ok(false);
        }
        // Parentage comes from stored relationships. Follow only local links in
        // the launch workspace, and fail closed on broken or cyclic lineage.
        let mut seen = HashSet::from([target.id.clone()]);
        let mut parent = target.parent_id.clone();
        while let Some(id) = parent {
            if id == caller {
                return Ok(true);
            }
            if !seen.insert(id.clone()) {
                break;
            }
            let Some(agent) = db.visible_agent(&id)? else {
                break;
            };
            if agent.workspace_id != target.workspace_id {
                break;
            }
            parent = agent.parent_id;
        }
        Ok(false)
    }
}

fn payload(request: &PermissionRequest, agent: &Agent) -> Value {
    // Project only the safe part of the UI payload. Provider titles and
    // descriptions can contain raw inputs, paths, or credentials.
    let mut normalized = permissions::request_payload(request, &agent.provider);
    let title = match request.kind {
        PermissionKind::Command => "Approve command execution",
        PermissionKind::FileChange => "Approve file changes",
        PermissionKind::Tool => "Approve tool action",
        PermissionKind::Plan => "Review proposed plan",
    };
    json!({
        "id":request.id,"provider":agent.provider,"kind":"tool","name":request.kind,
        "title":title,"actions":normalized["actions"].take()
    })
}

impl Host {
    pub(super) async fn mcp_permission(
        &self,
        principal: &Principal,
        action: &str,
        request: Value,
    ) -> Result<Value> {
        ensure!(
            matches!(
                principal.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ),
            "local permission tool session required"
        );
        let request: Request = serde_json::from_value(request)?;
        let actor = principal.clone();
        let policy = self.policy.clone();
        match action {
            "mcp.permission.list" => {
                let list: List = serde_json::from_value(request.args.clone())?;
                let mut candidates: Vec<_> = self
                    .workers
                    .lock()
                    .await
                    .iter()
                    .filter(|(_, worker)| worker.pending.count() != 0)
                    .map(|(id, worker)| (id.clone(), worker.pending.clone()))
                    .collect();
                candidates.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                self.db
                    .call(move |db| {
                        let launch = Launch::resolve(db, request, &actor, policy.as_ref())?;
                        let mut visible = Vec::new();
                        for (id, pending) in candidates {
                            let Some(agent) = db.visible_agent(&id)? else {
                                continue;
                            };
                            if !launch.allows(db, &agent)? {
                                continue;
                            }
                            let scope = scope(&agent);
                            if actor.check(policy.as_ref(), "agent.get", &scope).is_err()
                                || actor
                                    .check(policy.as_ref(), "permission.list", &scope)
                                    .is_err()
                            {
                                continue;
                            }
                            let status = match agent.status.as_str() {
                                "initializing" | "idle" | "running" | "error" | "closed" => {
                                    &agent.status
                                }
                                _ => "idle",
                            };
                            let mut requests = pending.list();
                            requests.sort_unstable_by_key(|request| request.id.to_string());
                            visible.extend(requests.iter().map(|request| {
                                let mut item = payload(request, &agent);
                                if list.capabilities {
                                    item["acceptsInput"] = json!(request.accepts_input);
                                    item["acceptsMessage"] = json!(request.accepts_message);
                                }
                                json!({"agentId":agent.id,"status":status,"request":item})
                            }));
                        }
                        Ok(json!({"permissions":visible}))
                    })
                    .await
            }
            "permission.question.inspect" => {
                let Inspect {
                    agent_id,
                    request_id,
                } = serde_json::from_value(request.args.clone())?;
                let agent = self
                    .db
                    .call(move |db| {
                        let launch = Launch::resolve(db, request, &actor, policy.as_ref())?;
                        let id = db.resolve_tool_agent(&agent_id, launch.workspace.as_deref())?;
                        let agent = db.agent(&id)?;
                        ensure!(
                            launch.allows(db, &agent)?,
                            "permission target is outside the launch scope"
                        );
                        let resource = scope(&agent);
                        actor.check(policy.as_ref(), "agent.get", &resource)?;
                        actor.check(policy.as_ref(), "permission.list", &resource)?;
                        Ok(agent.id)
                    })
                    .await?;
                let pending = self
                    .pending_permissions(&agent)
                    .await
                    .into_iter()
                    .find(|item| item.id == request_id)
                    .context("permission request is not pending")?;
                let questions = match pending.questions {
                    Some(PermissionQuestions::Public(questions)) => questions,
                    Some(PermissionQuestions::Protected) => anyhow::bail!(
                        "protected provider questions cannot be inspected or answered here"
                    ),
                    None => anyhow::bail!("this permission request has no public questions"),
                };
                Ok(json!({"agentId":agent,"requestId":request_id,"questions":questions}))
            }
            "mcp.permission.respond" => {
                let Respond {
                    agent_id,
                    request_id,
                    response,
                } = serde_json::from_value(request.args.clone())?;
                let interrupt = response["interrupt"] == true;
                let decision = permissions::response(&json!({"response":response}))?;
                let choice = decision.choice();
                let (agent, mut resource) = self
                    .db
                    .call(move |db| {
                        let launch = Launch::resolve(db, request, &actor, policy.as_ref())?;
                        let id = db.resolve_tool_agent(&agent_id, launch.workspace.as_deref())?;
                        let agent = db.agent(&id)?;
                        ensure!(
                            launch.allows(db, &agent)?,
                            "permission target is outside the launch scope"
                        );
                        let scope = scope(&agent);
                        actor.check(policy.as_ref(), "agent.get", &scope)?;
                        Ok((agent.id, scope))
                    })
                    .await?;
                ensure!(
                    self.pending_permissions(&agent)
                        .await
                        .iter()
                        .any(
                            |pending| pending.id == request_id && pending.choices.contains(&choice)
                        ),
                    "permission expired or choice unavailable"
                );
                resource["requestId"] = json!(request_id);
                resource["choice"] = json!(choice);
                principal.check(self.policy.as_ref(), "permission.resolve", &resource)?;
                if interrupt {
                    self.interrupt_permission(principal, &agent, request_id, decision)
                        .await?;
                } else {
                    self.resolve(&agent, request_id, decision).await?;
                }
                Ok(json!({"success":true}))
            }
            _ => anyhow::bail!("unknown permission action"),
        }
    }
}
