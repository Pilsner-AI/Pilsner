use super::*;
use pilsner_providers::{
    LaunchRequest,
    claude_rewind::{Boundary, RestoreError},
};

impl Host {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn rewind_claude(
        &self,
        actor: &Principal,
        method: &str,
        args: &Value,
        key: &str,
        agent: &pilsner_storage::Agent,
        launch: LaunchRequest,
        worker: Option<&crate::execution::Worker>,
        revision: Arc<()>,
    ) -> Result<Value> {
        ensure!(
            actor.origin == Origin::Local
                && actor.session.is_none()
                && !self.remote_listener
                && agent.provider == "claude"
                && !launch.cwd.starts_with(&self.home)
                && tokio::fs::canonicalize(&launch.cwd).await? == launch.cwd,
            "Claude rewind requires the local owner and its exact registered checkout"
        );
        let scope = json!({"id":agent.id,"workspaceId":agent.workspace_id,"provider":agent.provider,
            "model":launch.model,"modeId":agent.mode_id,"cwd":launch.cwd});
        let authorize = || -> Result<()> {
            actor.check(self.policy.as_ref(), "agent.turn", &scope)?;
            actor.check(self.policy.as_ref(), "agent.history.read", &scope)
        };
        authorize()?;
        let settings = self.config.read().await;
        ensure!(
            Arc::ptr_eq(&settings.launch_revision, &revision)
                && settings.catalog.enabled_adapter("claude")
                    == Some(pilsner_catalog::Adapter::Claude),
            "Claude configuration changed"
        );
        if method == "agent.rewind.keep-original" {
            let id = agent.id.clone();
            let op = self
                .db
                .call(move |db| db.uncertain_rewind(&id))
                .await?
                .context("no unresolved rewind")?;
            ensure!(
                args["requestId"] == op.key && launch.session_id.as_deref() == Some(&op.source),
                "wrong rewind or native session"
            );
            let proof = op.clone();
            let prompts = self
                .db
                .call(move |db| db.claude_rewind_prompts(&proof))
                .await?;
            let boundary = load(&launch, prompts, op.before - op.remove).await?;
            boundary.verify_original_files()?;
            authorize()?;
            self.db
                .call(move |db| db.finish_rewind(&op, RewindOutcome::KeepSource))
                .await?;
            return Ok(json!({"ok":true,"keptOriginal":true}));
        }
        let both = args["mode"] == "both";
        ensure!(
            args["mode"] == "conversation" || both,
            "Claude rewind supports conversation or both"
        );
        let _edit = if both {
            Some(self.files.try_edit()?)
        } else {
            None
        };
        let target = string(args, "messageId")?
            .strip_prefix("prompt:")
            .context("invalid prompt reference")?
            .parse()?;
        let id = agent.id.clone();
        let key = key.to_owned();
        let Some(op) = self
            .db
            .call(move |db| db.reserve_claude_rewind(&id, &key, target))
            .await?
        else {
            return Ok(json!({"ok":true,"replayed":true}));
        };
        if let Some(worker) = worker {
            worker.retired.store(true, Ordering::Release);
            worker.wake.notify_one();
            let _ = worker.runtime.shutdown().await;
            self.workers.lock().await.remove(&op.agent);
        }
        let mut may_have_restored = false;
        let operation = async {
            ensure!(
                launch.session_id.as_deref() == Some(&op.source),
                "Claude session changed before rewind"
            );
            let proof = op.clone();
            let prompts = self
                .db
                .call(move |db| db.claude_rewind_prompts(&proof))
                .await?;
            let boundary = load(&launch, prompts, op.before - op.remove).await?;
            authorize()?;
            boundary.unchanged()?;
            if both {
                match boundary.restore_files(&launch).await {
                    Ok(()) => may_have_restored = true,
                    Err(RestoreError::Rejected(error)) => return Err(error.into()),
                    Err(RestoreError::Unknown) => {
                        may_have_restored = true;
                        anyhow::bail!("Claude did not confirm file restoration");
                    }
                }
            }
            authorize()?;
            Ok::<_, anyhow::Error>(tokio::task::spawn_blocking(move || boundary.fork()).await??)
        }
        .await;
        let authorized = authorize().is_ok();
        let (marker, error) = self
            .db
            .call(move |db| {
                let unknown =
                    "Claude rewind is unresolved; review the original conversation and checkout";
                let (result, error) = match &operation {
                    Ok(Some(id)) if authorized => (
                        RewindOutcome::Confirmed {
                            session: id,
                            before: op.before,
                            after: op.before - op.remove,
                        },
                        None,
                    ),
                    Ok(None) if authorized => (RewindOutcome::ConfirmedEmptyClaude, None),
                    Err(error) if !may_have_restored => {
                        (RewindOutcome::Rejected, Some(error.to_string()))
                    }
                    _ => (RewindOutcome::Unknown, Some(unknown.to_owned())),
                };
                Ok((db.finish_rewind(&op, result)?, error))
            })
            .await?;
        drop(settings);
        if let Some(error) = error {
            anyhow::bail!("{error}");
        }
        if let Some(event) = marker {
            let _ = self.events.send(json!(event));
        }
        Ok(json!({"ok":true}))
    }
}

async fn load(launch: &LaunchRequest, prompts: Vec<String>, retained: u32) -> Result<Boundary> {
    let launch = launch.clone();
    Ok(
        tokio::task::spawn_blocking(move || Boundary::load(&launch, &prompts, retained as usize))
            .await??,
    )
}
