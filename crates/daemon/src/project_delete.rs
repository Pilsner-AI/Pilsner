//! Local-only removal of an empty project registration.
use super::*;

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
