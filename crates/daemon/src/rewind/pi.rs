//! Apply Pi's conversation-only native fork through the durable rewind receipt.
use super::*;
use pilsner_providers::{
    LaunchRequest,
    pi_rewind::{PiRewind, PiRewindOutcome, rewind_pi, verify_pi_source},
};

impl Host {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn rewind_pi(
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
                && !self.remote_listener
                && agent.provider == "pi"
                && !launch.cwd.starts_with(&self.home)
                && tokio::fs::canonicalize(&launch.cwd).await? == launch.cwd,
            "Pi rewind needs a local owner and its exact registered workspace"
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
            Arc::ptr_eq(&settings.launch_revision, &revision),
            "Pi configuration changed"
        );
        if method == "agent.rewind.keep-original" {
            let aid = agent.id.clone();
            let op = self
                .db
                .call(move |db| db.uncertain_rewind(&aid))
                .await?
                .context("no unresolved rewind")?;
            ensure!(
                args["requestId"] == op.key && launch.session_id.as_deref() == Some(&op.source),
                "wrong rewind or native session"
            );
            let proof = op.clone();
            let local = self.db.call(move |db| db.pi_rewind_prompts(&proof)).await?;
            verify_pi_source(&launch, &local).await?;
            authorize()?;
            self.db
                .call(move |db| db.finish_rewind(&op, RewindOutcome::KeepSource))
                .await?;
            return Ok(json!({"ok":true,"keptOriginal":true}));
        }
        ensure!(
            args["mode"] == "conversation",
            "Pi supports only conversation rewind"
        );
        let target = string(args, "messageId")?
            .strip_prefix("prompt:")
            .context("invalid prompt reference")?
            .parse::<i64>()?;
        let aid = agent.id.clone();
        let key = key.to_owned();
        let Some(op) = self
            .db
            .call(move |db| db.reserve_pi_rewind(&aid, &key, target))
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
        let operation = async {
            ensure!(
                launch.session_id.as_deref() == Some(&op.source),
                "Pi session changed before rewind"
            );
            let proof = op.clone();
            let local = self.db.call(move |db| db.pi_rewind_prompts(&proof)).await?;
            authorize()?;
            Ok::<_, anyhow::Error>(
                rewind_pi(&launch, &local, (op.before - op.remove) as usize).await,
            )
        }
        .await;
        let authorized = authorize().is_ok();
        let (marker, error) = self
            .db
            .call(move |db| {
                let unknown =
                    "Pi rewind not confirmed; review the original session before continuing";
                let (outcome, error) = match &operation {
                    Ok(PiRewindOutcome::Confirmed(PiRewind::Saved(session))) if authorized => (
                        RewindOutcome::Confirmed {
                            session,
                            before: op.before,
                            after: op.before - op.remove,
                        },
                        None,
                    ),
                    Ok(PiRewindOutcome::Confirmed(PiRewind::Empty)) if authorized => {
                        (RewindOutcome::ConfirmedEmptyPi, None)
                    }
                    Ok(PiRewindOutcome::Rejected(error)) => {
                        (RewindOutcome::Rejected, Some(error.to_string()))
                    }
                    Err(error) => (RewindOutcome::Rejected, Some(error.to_string())),
                    _ => (RewindOutcome::Unknown, Some(unknown.into())),
                };
                Ok((db.finish_rewind(&op, outcome)?, error))
            })
            .await?;
        drop(settings);
        if let Some(error) = error {
            anyhow::bail!("{error}");
        }
        if let Some(marker) = marker {
            let _ = self.events.send(json!(marker));
        }
        Ok(json!({"ok":true}))
    }
}
