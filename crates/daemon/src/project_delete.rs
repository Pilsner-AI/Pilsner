//! Local-only removal of an empty project registration.
use super::*;

impl Host {
    pub(super) async fn delete_project(
        &self,
        actor: &access::Principal,
        args: &Value,
        key: &str,
    ) -> Result<Value> {
        ensure!(
            actor.origin == access::Origin::Local,
            "project deletion requires a local owner"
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
        actor.check(self.policy.as_ref(), "project.delete", args)?;
        let owned = id.to_owned();
        let key = key.to_owned();
        self.db
            .call(move |db| db.delete_empty_project(&key, &owned))
            .await?;
        Ok(json!({"projectId":id,"removedWorkspaceIds":[]}))
    }
}
