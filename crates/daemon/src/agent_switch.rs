//! A switch is a durable prompt, not a change to the currently running turn.
use super::*;
use crate::{access::Principal, dispatch::string, execution::Worker};
use pilsner_providers::LaunchRequest;
use pilsner_storage::{Agent, ClaimedPrompt, switch_target};

fn target(m: &Value) -> Result<Value> {
    let provider = agent_config::choice(&m["provider"])?.context("missing provider")?;
    let mut target = json!({"provider": provider});
    for key in ["model", "modeId", "thinkingOptionId"] {
        if let Some(value) = m.get(key) {
            target[key] = json!(agent_config::choice(value)?);
        }
    }
    if let Some(options) = m.get("providerOptions") {
        provider_options::apply(&mut Default::default(), options)?;
        target["providerOptions"] = options.clone();
    }
    Ok(target)
}

pub(super) fn scope(a: &Agent, launch: &LaunchRequest) -> Value {
    json!({"id":a.id, "workspaceId":a.workspace_id, "provider":a.provider,
        "model":launch.model, "modeId":a.mode_id, "thinkingOptionId":a.thinking_option_id,
        "options":a.provider_options})
}

impl Host {
    pub(super) async fn prepare_switch(
        &self,
        actor: &Principal,
        current: &Agent,
        target: &Value,
        images: bool,
    ) -> Result<(LaunchRequest, Value)> {
        let next = switch_target(current, target)?;
        let old = pilsner_domain::native_approval::select(&current.provider_options);
        let new = pilsner_domain::native_approval::select(&next.provider_options);
        ensure!(
            old == new && (old == Ok(None) || current.provider == next.provider),
            "start a new agent to change native approval settings"
        );
        let mode_only = target["sessionModeOnly"] == true;
        if mode_only {
            let mode = next.mode_id.as_ref().context("missing session mode")?;
            let settings = self.config.read().await;
            let profile = settings.providers.get(&current.provider);
            if target["delegated"] == true {
                let source = current.mode_id.as_ref().or_else(|| {
                    if current.session_id.is_none() {
                        profile?.default_mode_id.as_ref()
                    } else {
                        None
                    }
                });
                ensure!(
                    source == Some(mode)
                        || source
                            .and_then(|id| profile?.agent_mode_transitions.get(id))
                            .is_some_and(|allowed| allowed.contains(mode)),
                    "agent cannot request this mode transition"
                );
            }
            actor.check(
                self.policy.as_ref(),
                "agent.configure",
                &json!({"agentId":current.id,"id":current.id,"workspaceId":current.workspace_id,
                    "config":{"modeId":mode}}),
            )?;
        }
        if images {
            prompts::check_adapter(&self.config.read().await.catalog, &next.provider)?;
        }
        let launch = self.launch_spec(&next).await?;
        let effective = scope(&next, &launch);
        actor.check(
            self.policy.as_ref(),
            "agent.configure.effective",
            &effective,
        )?;
        if !mode_only {
            self.validate_options(
                actor,
                &effective,
                &next.provider,
                next.model.as_deref(),
                &next.provider_options,
            )
            .await?;
        }
        Ok((launch, effective))
    }

    pub(super) async fn switch_provider(
        self: &Arc<Self>,
        actor: &Principal,
        m: &Value,
    ) -> Result<Value> {
        let identifier = string(m, "agentId")?;
        let key = string(m, "messageId")?;
        ensure!(key.len() <= 256, "invalid message id");
        let queued = m.get("activeTurnBehavior").is_some();
        ensure!(
            !queued || m["activeTurnBehavior"] == "queue",
            "invalid switch behavior"
        );
        let text = m["text"].as_str().context("missing text")?.to_owned();
        let target = target(m)?;
        let id = self
            .db
            .call(move |db| db.resolve_agent_id(&identifier))
            .await?;
        actor.check(self.policy.as_ref(), "agent.get", &json!({"id":id}))?;
        let mut parts = prompts::prepare(
            self,
            actor,
            &json!({"prompt":text, "attachments":m["attachments"], "images":m["images"]}),
        )
        .await?;
        let aid = id.clone();
        let receipt = key.clone();
        let (before, replay) = self
            .db
            .call(move |db| Ok((db.agent(&aid)?, db.has_message_receipt(&receipt)?)))
            .await?;
        if !replay {
            self.prepare_switch(actor, &before, &target, !parts.images.is_empty())
                .await?;
        }
        parts.provider_switch = Some(target);
        let worker = self.workers.lock().await.get(&id).cloned();
        let guard = if let Some(w) = &worker {
            Some(w.dispatch.lock().await)
        } else {
            None
        };
        let mut events = self.events.subscribe();
        let grants = self.grants.clone();
        let principal = actor.clone();
        let client_id = key.clone();
        let expected = m.get("expectedOrigin").cloned();
        let (agent, new, pending) = self
            .db
            .call(move |db| {
                let id = &before.id;
                let agent = db.agent(id)?;
                if !db.has_message_receipt(&key)? {
                    if let Some(origin) = &expected {
                        let workspace = db.workspace(&agent.workspace_id)?;
                        ensure!(
                            !agent.archived
                                && !workspace.archived
                                && origin["provider"] == agent.provider
                                && origin["workspaceId"] == workspace.id
                                && origin["cwd"] == workspace.cwd,
                            "the provider or workspace changed; review the draft before sending"
                        );
                    }
                    db.queue_revision(id)?;
                    ensure!(
                        queued || matches!(agent.status.as_str(), "idle" | "error"),
                        "agent is busy; queue the provider switch"
                    );
                    ensure!(
                        agent.provider == before.provider
                            && agent.model == before.model
                            && agent.mode_id == before.mode_id
                            && agent.thinking_option_id == before.thinking_option_id
                            && agent.provider_options == before.provider_options,
                        "agent configuration changed; retry the switch"
                    );
                }
                let (msg, new) = db.enqueue_with_parts(id, &key, &text, Some(&key), &parts)?;
                if new {
                    grants.assign(id, &msg, principal);
                }
                let pending = !new
                    && db.resolve_queue_id(id, &key)?.is_some()
                    && !db.dispatching(id, &msg)?;
                Ok((agent, new, pending))
            })
            .await?;
        drop(guard);
        if new {
            self.queue_changed(&id);
            self.kick(agent).await?;
        }
        let mut result = json!({"agentId":id,"accepted":true,"error":null});
        if queued || pending {
            result["deliveryStatus"] = json!("queued");
            result["messageId"] = json!(client_id);
        } else if new {
            // The accepted work outlives this socket. Do not send an old provider
            // snapshot while the worker is still checking the destination.
            let started = tokio::time::timeout(Duration::from_secs(10), async {
                while let Ok(event) = events.recv().await {
                    if event["agentId"] != id {
                        continue;
                    }
                    if event["kind"] == "user_message"
                        && event["data"]["clientMessageId"] == client_id
                    {
                        return Ok(true);
                    }
                    if event["kind"] == "failed" {
                        anyhow::bail!(
                            "{}",
                            event["data"]["message"]
                                .as_str()
                                .unwrap_or("provider switch failed")
                        );
                    }
                }
                Ok::<_, anyhow::Error>(false)
            })
            .await
            .unwrap_or(Ok(false))?;
            if !started {
                result["deliveryStatus"] = json!("queued");
                result["messageId"] = json!(client_id);
            }
        }
        Ok(result)
    }

    // The worker dispatch gate remains held across preflight, claim and rebind.
    // Never consult a provider or wait for discovery on the SQLite actor.
    pub(super) async fn authorized_claim(
        self: &Arc<Self>,
        id: &str,
        worker: &Worker,
    ) -> Result<
        Option<(
            ClaimedPrompt,
            Principal,
            Option<child_delegation::ActiveLaunch>,
        )>,
    > {
        let aid = id.to_owned();
        let grants = self.grants.clone();
        let queue_host = Arc::clone(self);
        let Some((head, authority, current)) = self
            .db
            .call(move |db| {
                loop {
                    let Some(head) = db.next_dispatch(&aid)? else {
                        return Ok(None);
                    };
                    let actor = grants.take(&aid, &head.id);
                    if pilsner_storage::swarm_queue_message(&head.id)
                        && actor
                            .as_ref()
                            .is_none_or(|authority| authority.swarm.is_none())
                    {
                        db.update_pending(&aid, &head.id, "remove", None)?;
                        queue_host.queue_changed(&aid);
                        continue;
                    }
                    let actor = actor.context("queued prompt requires fresh authorization")?;
                    let current = db.agent(&aid)?;
                    return Ok(Some((head, actor, current)));
                }
            })
            .await?
        else {
            return Ok(None);
        };
        let actor = authority.principal;
        let delegation = authority.delegation;
        let swarm = authority.swarm;
        let is_swarm = swarm.is_some();
        let mode_revision = if is_swarm
            || head
                .target
                .as_ref()
                .is_some_and(|t| t["sessionModeOnly"] == true)
        {
            Some(self.config.read().await.launch_revision.clone())
        } else {
            None
        };
        let mut delegation_launch = None;
        let (mut template, effective) = if let Some(target) = &head.target {
            self.prepare_switch(&actor, &current, target, head.has_images)
                .await?
        } else {
            // The first pending switch may have been withdrawn or held after
            // the worker was created. Never inherit its provisional template.
            let template = self.launch_spec(&current).await?;
            if head.has_images {
                prompts::check_adapter(&self.config.read().await.catalog, &current.provider)?;
            }
            let effective = scope(&current, &template);
            (template, effective)
        };
        if !is_swarm
            && delegation.is_none()
            && !head.attributed
            && self.delegation_local(&actor)
            && head.target.is_none()
        {
            let scopes = self.child_delegations.targets(&current);
            let workspace = current.workspace_id.clone();
            let parent_review = self
                .db
                .call(move |db| db.swarm_parent_review_enabled(&workspace))
                .await?;
            if !scopes.is_empty() || parent_review {
                let (token, launch) = self.child_launches.issue(&current, scopes, parent_review);
                template = self.launch_settings(&current, Some(&token)).await?.0;
                delegation_launch = Some(launch);
            }
        }
        let aid = id.to_owned();
        let policy = self.policy.clone();
        let principal = actor.clone();
        let checked = effective.clone();
        // Keep the validated mode arguments and transition rules pinned
        // until the same queue head is committed.
        let settings = if let Some(revision) = mode_revision {
            let settings = self.config.read().await;
            ensure!(
                Arc::ptr_eq(&settings.launch_revision, &revision),
                "session mode configuration changed"
            );
            Some(settings)
        } else {
            None
        };
        let child_delegations = self.child_delegations.clone();
        let host = Arc::clone(self);
        let adapter = template.provider;
        // Rebinding does not launch a provider. Refuse a swarm entry before
        // claiming it if rebinding would discard existing native jobs.
        if is_swarm {
            template.retain_native_background = false;
        }
        let swarm = swarm.map(|grant| (grant, wire::swarm_agent::BoundLaunch::from(&template)));
        let swarm_bound = if is_swarm {
            worker
                .runtime
                .rebind_idle_preserving_jobs(template.clone())
                .await
                .is_ok()
        } else {
            true
        };
        let claim = self
            .db
            .call(move |db| {
                if let Some((grant, launch)) = swarm {
                    if db
                        .next_dispatch(&aid)?
                        .is_none_or(|pending| pending.id != head.id)
                    {
                        return Ok(None);
                    }
                    if !swarm_bound
                        || grant
                            .validate(db, &host, &principal, &aid, &launch)
                            .and_then(|_| principal.check(policy.as_ref(), "agent.turn", &checked))
                            .is_err()
                    {
                        db.update_pending(&aid, &head.id, "remove", None)?;
                        host.queue_changed(&aid);
                        return Ok(None);
                    }
                    db.claim_swarm_turn(&aid, &head.id, adapter.id())
                } else if let Some((grant, child)) = delegation {
                    principal.check(policy.as_ref(), "agent.turn", &checked)?;
                    child_delegations.with_grant(&grant, || {
                        grant.scope.check_child(db, &child)?;
                        grant.scope.check_policy(&principal, policy.as_ref())?;
                        db.claim_delegated(&aid, &head.id)
                    })
                } else {
                    principal.check(policy.as_ref(), "agent.turn", &checked)?;
                    db.claim_authorized(&aid, &head.id)
                }
            })
            .await?;
        drop(settings);
        let Some(claim) = claim else {
            if is_swarm {
                worker.wake.notify_one();
            }
            return Ok(None);
        };
        // Cross-turn provider processes carry local owner context. A delegated
        // or remote caller always gets a new process for its authorized turn.
        template.retain_native_background &= !head.attributed
            && delegation_launch.is_none()
            && matches!(
                actor.origin,
                access::Origin::Local
                    | access::Origin::ManagedLocal
                    | access::Origin::RecoveryLocal
            )
            && actor.session.is_none();
        if !is_swarm {
            worker.runtime.rebind_idle(template).await?;
        }
        worker.set_scope(effective);
        Ok(Some((claim, actor, delegation_launch)))
    }
}
