//! Resolve and authorize activity before reading private conversation data.
use super::*;
use crate::{access::Principal, dispatch};
use tokio::sync::Semaphore;

static READERS: Semaphore = Semaphore::const_new(2);

pub(super) fn workspace_scope(args: &Value) -> Result<Option<String>> {
    args.get("workspaceId")
        .map(|_| {
            let id = dispatch::string(args, "workspaceId")?;
            ensure!(id.len() <= 256, "invalid launch workspace");
            Ok(id)
        })
        .transpose()
}

impl Host {
    pub(super) async fn agent_activity(
        &self,
        principal: &Principal,
        args: &Value,
    ) -> Result<Value> {
        ensure!(
            args.as_object().is_some_and(|a| a
                .keys()
                .all(|k| { matches!(k.as_str(), "agentId" | "limit" | "workspaceId") })),
            "unknown activity argument"
        );
        let identifier = dispatch::string(args, "agentId")?;
        let workspace = workspace_scope(args)?;
        let limit = args
            .get("limit")
            .map(|v| v.as_f64().context("invalid activity limit"))
            .transpose()?;
        let permit = READERS
            .try_acquire()
            .context("activity readers busy; retry shortly")?;
        let path = self.home.join("data/pilsner.db");
        let actor = principal.clone();
        let policy = self.policy.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Store::read_snapshot(&path, |db| {
                let id = db.resolve_tool_agent(&identifier, workspace.as_deref())?;
                actor.check(
                    policy.as_ref(),
                    "agent.activity",
                    &json!({"id":id,"agentId":id}),
                )?;
                db.agent_activity(&id, limit)
            })
        })
        .await?
    }
}
