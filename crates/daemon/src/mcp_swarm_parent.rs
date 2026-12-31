//! The parent vote is a separate, launch-bound path; it does not grant wire roles.
use super::*;
use crate::access::Principal;
use pilsner_domain::swarm::{SwarmParentDecision, SwarmParentReview, swarm_identifier};

const LIST: &str = "mcp.swarm.parent-review.list";
const DECIDE: &str = "mcp.swarm.parent-review.decide";

pub(super) fn handles(action: &str) -> bool {
    matches!(action, LIST | DECIDE)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    workspace: String,
    agent: String,
    delegation_token: Option<String>,
    args: Value,
}

impl Host {
    pub(super) async fn mcp_swarm_parent_review(
        &self,
        principal: &Principal,
        action: &str,
        request: Value,
    ) -> Result<Value> {
        ensure!(
            self.delegation_local(principal),
            "local direct agent launch required"
        );
        let request: Request =
            serde_json::from_value(request).context("invalid parent review request")?;
        let token = request.delegation_token.map(zeroize::Zeroizing::new);
        ensure!(
            swarm_identifier(&request.agent) && swarm_identifier(&request.workspace),
            "invalid launch scope"
        );
        let decision = match action {
            LIST if request
                .args
                .as_object()
                .is_some_and(serde_json::Map::is_empty) =>
            {
                None
            }
            DECIDE => {
                let decision: SwarmParentDecision = serde_json::from_value(request.args)?;
                let review = &decision.review;
                ensure!(
                    [
                        &review.approval_id,
                        &review.attempt_id,
                        &review.run_id,
                        &review.child_agent_id,
                        &review.provider
                    ]
                    .into_iter()
                    .all(|id| swarm_identifier(id))
                        && review.expires_at.len() <= 64
                        && review.run_revision > 0
                        && review.policy_revision > 0,
                    "invalid exact parent review"
                );
                Some(decision)
            }
            _ => anyhow::bail!("invalid parent review operation"),
        };
        let launches = self.child_launches.clone();
        let policy = self.policy.clone();
        let principal = principal.clone();
        let action = if action == LIST { LIST } else { DECIDE };
        self.db.call(move |db| {
            launches.with_parent_review(
                &request.agent,
                &request.workspace,
                token.as_deref().map(String::as_str),
                || {
                    let agent = db.agent(&request.agent)?;
                    let workspace = db.workspace(&request.workspace)?;
                    ensure!(
                        !workspace.archived && !agent.archived && agent.status == "running"
                            && agent.workspace_id == workspace.id,
                        "parent launch is not live"
                    );
                    let scope = json!({"agentId":agent.id,"workspaceId":workspace.id,
                        "projectId":workspace.project_id,"cwd":workspace.cwd,"provider":agent.provider});
                    principal.check(policy.as_ref(), "workspace.get", &scope)?;
                    principal.check(policy.as_ref(), "agent.get", &scope)?;
                    principal.check(policy.as_ref(), action, &scope)?;
                    let authorize_child = |review: &SwarmParentReview| {
                        let child = db.agent(&review.child_agent_id)?;
                        ensure!(
                            !child.archived && child.workspace_id == workspace.id
                                && child.parent_id.as_deref() == Some(&agent.id)
                                && child.id != agent.id,
                            "swarm parent review is unavailable or stale"
                        );
                        let scope = json!({"id":child.id,"agentId":child.id,"parentAgentId":agent.id,
                            "workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd,
                            "provider":child.provider,"approvalId":review.approval_id,"attemptId":review.attempt_id});
                        principal.check(policy.as_ref(), "agent.get", &scope)?;
                        principal.check(policy.as_ref(), action, &scope)
                    };
                    let now = chrono::Utc::now().to_rfc3339();
                    if let Some(decision) = decision {
                        authorize_child(&decision.review).context("swarm parent review is unavailable or stale")?;
                        db.decide_swarm_parent_review(&workspace.id, &agent.id, &decision, &now)?;
                        Ok(json!({"success":true}))
                    } else {
                        let mut reviews = db.swarm_parent_reviews(&workspace.id, &agent.id, &now)?;
                        reviews.retain(|review| authorize_child(review).is_ok());
                        Ok(json!({"reviews":reviews}))
                    }
                }
            )
        }).await
    }
}
