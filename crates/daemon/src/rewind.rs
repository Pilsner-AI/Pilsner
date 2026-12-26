//! Provider forks are adopted only after durable, independently verified evidence.
use super::*;
use crate::{access::Principal, dispatch::string};
use pilsner_providers::{CodexRewindOutcome, Provider};
use pilsner_storage::RewindOutcome;
use std::sync::atomic::Ordering;

impl Host {
    pub(super) async fn rewind(
        &self,
        actor: &Principal,
        method: &str,
        args: &Value,
        key: &str,
    ) -> Result<Value> {
        let id = string(args, "id")?;
        let worker = self.workers.lock().await.get(&id).cloned();
        let _gate = if let Some(w) = &worker {
            Some(w.dispatch.lock().await)
        } else {
            None
        };
        let aid = id.clone();
        let (agent, unknown) = self
            .db
            .call(move |db| Ok((db.agent(&aid)?, db.uncertain_rewind(&aid)?)))
            .await?;
        if method == "agent.rewind.status" {
            return Ok(
                json!({"needsReview":unknown.is_some(),"requestId":unknown.as_ref().map(|r|&r.key),"retireFromSeq":unknown.as_ref().map(|r|r.target)}),
            );
        }
        let launch = self.launch_spec(&agent).await?;
        ensure!(
            matches!(launch.provider, Provider::Codex | Provider::Mock),
            "conversation rewind requires Codex or Mock"
        );
        let scope = json!({"id":agent.id,"workspaceId":agent.workspace_id,"provider":agent.provider,
                           "model":launch.model,"modeId":agent.mode_id});
        let authorize = || actor.check(self.policy.as_ref(), "agent.turn", &scope);
        authorize()?;
        if method == "agent.rewind.keep-original" {
            let pending = unknown.context("no unresolved rewind")?;
            ensure!(
                args["requestId"] == pending.key
                    && launch.session_id.as_deref() == Some(&pending.source),
                "wrong rewind or native session"
            );
            pilsner_providers::verify_codex_source(launch, pending.before).await?;
            authorize()?;
            self.db
                .call(move |db| db.finish_rewind(&pending, RewindOutcome::KeepSource))
                .await?;
            return Ok(json!({"ok":true,"keptOriginal":true}));
        }
        ensure!(
            args["mode"] == "conversation"
                || (launch.provider == Provider::Mock
                    && matches!(args["mode"].as_str(), Some("files" | "both"))),
            "only conversation rewind is supported"
        );
        let target = string(args, "messageId")?
            .strip_prefix("prompt:")
            .context("invalid prompt reference")?
            .parse::<i64>()?;
        if launch.provider == Provider::Mock {
            if let Some(message) = launch.mock_fixture.as_ref().and_then(|f| f.rewind_error()) {
                anyhow::bail!("{message}");
            }
            ensure!(
                agent.session_id.is_some()
                    && !matches!(agent.status.as_str(), "initializing" | "running"),
                "Cannot rewind before the provider acknowledges the submitted prompt"
            );
            let aid = id.clone();
            let provider = agent.provider.clone();
            let files_only = args["mode"] == "files";
            let key = key.to_owned();
            if files_only {
                self.db
                    .call(move |db| db.check_mock_file_target(&aid, &key, target, &provider))
                    .await?;
                return Ok(json!({"ok":true}));
            }
            let marker = self
                .db
                .call(move |db| db.rewind_mock(&aid, &key, target, &provider))
                .await?;
            if let Some(event) = marker {
                if let Some(worker) = &worker {
                    worker.retired.store(true, Ordering::Release);
                    worker.wake.notify_one();
                    let _ = worker.runtime.shutdown().await;
                    self.workers.lock().await.remove(&id);
                }
                let _ = self.events.send(json!(event));
                return Ok(json!({"ok":true}));
            }
            return Ok(json!({"ok":true,"replayed":true}));
        }
        let aid = id.clone();
        let key = key.to_owned();
        let Some(op) = self
            .db
            .call(move |db| db.reserve_rewind(&aid, &key, target))
            .await?
        else {
            return Ok(json!({"ok":true,"replayed":true}));
        };
        if launch.session_id.as_deref() != Some(&op.source) {
            self.db
                .call(move |db| db.finish_rewind(&op, RewindOutcome::Rejected))
                .await?;
            anyhow::bail!("session changed before rewind");
        }
        if let Some(worker) = &worker {
            worker.retired.store(true, Ordering::Release);
            worker.wake.notify_one();
            let _ = worker.runtime.shutdown().await;
            self.workers.lock().await.remove(&id);
        }
        let outcome = pilsner_providers::rewind_codex(launch, op.remove, Some(op.before)).await;
        let authorized = authorize().is_ok();
        let (marker, error) = self.db.call(move |db| {
            let (state, error) = match &outcome {
                CodexRewindOutcome::Confirmed(ev)
                    if authorized && ev.original_thread_id == op.source
                    && ev.turns_before == op.before && ev.turns_after == op.before - op.remove
                    && !ev.thread_id.is_empty() && ev.thread_id != op.source =>
                (
                    RewindOutcome::Confirmed {
                        session: &ev.thread_id,
                        before: ev.turns_before,
                        after: ev.turns_after,
                    },
                    None,
                ),
                CodexRewindOutcome::NoEffect { reason } =>
                    (RewindOutcome::Rejected, Some(reason.clone())),
                _ => (RewindOutcome::Unknown, Some(
                    "Codex rewind not confirmed; inspect the original thread before continuing".to_owned(),
                )),
            };
            Ok((db.finish_rewind(&op, state)?, error))
        }).await?;
        if let Some(error) = error {
            anyhow::bail!("{error}");
        }
        if let Some(event) = marker {
            let _ = self.events.send(json!(event));
        }
        Ok(json!({"ok":true}))
    }
}
