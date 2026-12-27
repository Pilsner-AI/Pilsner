//! Provider forks are adopted only after durable, independently verified evidence.
use super::*;
use crate::{
    access::{Origin, Principal},
    dispatch::string,
};
use pilsner_providers::{CodexRewindOutcome, Provider};
use pilsner_storage::RewindOutcome;
use std::sync::atomic::Ordering;

mod claude;
mod opencode;
mod pi;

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
        let revision = self.config.read().await.launch_revision.clone();
        let launch = self.launch_spec(&agent).await?;
        if launch.provider == Provider::Claude {
            return self
                .rewind_claude(
                    actor,
                    method,
                    args,
                    key,
                    &agent,
                    launch,
                    worker.as_ref(),
                    revision,
                )
                .await;
        }
        if launch.provider == Provider::Pi {
            return self
                .rewind_pi(
                    actor,
                    method,
                    args,
                    key,
                    &agent,
                    launch,
                    worker.as_ref(),
                    revision,
                )
                .await;
        }
        if launch.provider == Provider::OpenCode {
            return self
                .rewind_opencode(
                    actor,
                    method,
                    args,
                    key,
                    &agent,
                    launch,
                    worker.as_ref(),
                    revision,
                )
                .await;
        }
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

    #[allow(clippy::too_many_arguments)]
    async fn rewind_opencode(
        &self,
        actor: &Principal,
        method: &str,
        args: &Value,
        key: &str,
        agent: &pilsner_storage::Agent,
        mut launch: pilsner_providers::LaunchRequest,
        worker: Option<&crate::execution::Worker>,
        revision: Arc<()>,
    ) -> Result<Value> {
        ensure!(
            actor.origin == Origin::Local
                && !self.remote_listener
                && agent.provider == "opencode"
                && !launch.cwd.starts_with(&self.home),
            "OpenCode rewind requires the local owner and its registered checkout"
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
                && settings.catalog.enabled_adapter("opencode")
                    == Some(pilsner_catalog::Adapter::Opencode),
            "OpenCode configuration changed"
        );
        launch.args = settings
            .providers
            .get("opencode")
            .map(|p| p.args.clone())
            .unwrap_or_default();
        // Keep the provider/account configuration pinned for the entire receipt.
        let source = launch
            .session_id
            .as_deref()
            .context("OpenCode session has not started")?;
        if method == "agent.rewind.keep-original" {
            let aid = agent.id.clone();
            let pending = self
                .db
                .call(move |db| db.uncertain_rewind(&aid))
                .await?
                .context("no unresolved rewind")?;
            ensure!(
                args["requestId"] == pending.key && source == pending.source,
                "wrong rewind or native session"
            );
            let op = pending.clone();
            let local = self
                .db
                .call(move |db| db.opencode_rewind_prompts(&op))
                .await?;
            let api = opencode::Server::start(&launch).await?;
            let history = api.history(source).await?;
            let boundary = history.boundary(&local, pending.remove)?;
            if !history.revert.is_null() {
                let _edit = self.files.try_edit()?;
                ensure!(
                    boundary.matches_revert(&history.revert),
                    "Different OpenCode rewind was applied"
                );
                opencode::verify_checkouts(&launch, &history, &boundary, &boundary.first_snapshot)
                    .await?;
                boundary
                    .authorize_files(self, actor, &agent.workspace_id, &launch.cwd)
                    .await?;
                authorize()?;
                api.unrevert(&history).await?;
            }
            opencode::verify_checkouts(&launch, &history, &boundary, &boundary.last_snapshot)
                .await?;
            let verified = api.history(source).await?;
            ensure!(
                verified.revert.is_null(),
                "OpenCode still reports a reverted source"
            );
            verified.boundary(&local, pending.remove)?;
            authorize()?;
            self.db
                .call(move |db| db.finish_rewind(&pending, RewindOutcome::KeepSource))
                .await?;
            return Ok(json!({"ok":true,"keptOriginal":true}));
        }
        ensure!(
            args["mode"] == "both",
            "OpenCode rewind restores both conversation and files"
        );
        let target = string(args, "messageId")?
            .strip_prefix("prompt:")
            .context("invalid prompt reference")?
            .parse::<i64>()?;
        let aid = agent.id.clone();
        let key = key.to_owned();
        let Some(op) = self
            .db
            .call(move |db| db.reserve_opencode_rewind(&aid, &key, target))
            .await?
        else {
            return Ok(json!({"ok":true,"replayed":true}));
        };
        let mut may_have_changed = false;
        let result: Result<String> = async {
            ensure!(
                source == op.source,
                "OpenCode session changed before rewind"
            );
            if let Some(worker) = worker {
                worker.retired.store(true, Ordering::Release);
                worker.wake.notify_one();
                let _ = worker.runtime.shutdown().await;
                self.workers.lock().await.remove(&op.agent);
            }
            let proof = op.clone();
            let local = self
                .db
                .call(move |db| db.opencode_rewind_prompts(&proof))
                .await?;
            let api = opencode::Server::start(&launch).await?;
            let history = api.history(source).await?;
            ensure!(
                history.revert.is_null(),
                "OpenCode already reports a reverted source"
            );
            let boundary = history.boundary(&local, op.remove)?;
            boundary
                .authorize_files(self, actor, &agent.workspace_id, &launch.cwd)
                .await?;
            opencode::verify_checkouts(&launch, &history, &boundary, &boundary.last_snapshot)
                .await?;
            authorize()?;
            may_have_changed = true;
            let fork = api.fork(&history, &boundary).await?;
            let replacement = fork.clone();
            ensure!(
                self.db
                    .call(move |db| db.attached_opencode_sessions(&[replacement]))
                    .await?
                    .is_empty(),
                "OpenCode returned an already attached replacement session"
            );
            if boundary.has_file_changes() {
                let _edit = self.files.try_edit()?;
                ensure!(
                    api.history(source).await? == history,
                    "OpenCode source changed while preparing the rewind"
                );
                opencode::verify_checkouts(&launch, &history, &boundary, &boundary.last_snapshot)
                    .await?;
                let proof = op.clone();
                ensure!(
                    self.db
                        .call(move |db| db.opencode_rewind_prompts(&proof))
                        .await?
                        == local,
                    "OpenCode prompt history changed while preparing the rewind"
                );
                boundary
                    .authorize_files(self, actor, &agent.workspace_id, &launch.cwd)
                    .await?;
                authorize()?;
                api.revert(&history, &boundary).await?;
                opencode::verify_checkouts(&launch, &history, &boundary, &boundary.first_snapshot)
                    .await?;
            }
            authorize()?;
            Ok(fork)
        }
        .await;
        let (marker, error) = self
            .db
            .call(move |db| {
                let state = match &result {
                    Ok(session) => RewindOutcome::Confirmed {
                        session,
                        before: op.before,
                        after: op.before - op.remove,
                    },
                    Err(_) if may_have_changed => RewindOutcome::Unknown,
                    Err(_) => RewindOutcome::Rejected,
                };
                let marker = db.finish_rewind(&op, state)?;
                Ok((marker, result.err()))
            })
            .await?;
        drop(settings);
        if let Some(error) = error {
            return if may_have_changed {
                Err(error.context(
                    "OpenCode rewind not confirmed; review the original session before continuing",
                ))
            } else {
                Err(error)
            };
        }
        if let Some(event) = marker {
            let _ = self.events.send(json!(event));
        }
        Ok(json!({"ok":true}))
    }
}
