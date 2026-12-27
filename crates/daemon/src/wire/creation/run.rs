use super::*;
use pilsner_storage::{CreationClaim, valid_selected_agent_id, valid_selected_workspace_id};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) async fn isolated_creation_gate(home: &Path, stage: &'static str) -> Result<()> {
    if std::env::var_os("PILSNER_E2E_CREATION_GATES").as_deref() != Some("1".as_ref()) {
        return Ok(());
    }
    let file = home.join("runtime").join(format!("e2e-creation-{stage}"));
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match tokio::fs::read(&file).await {
                Ok(bytes) if bytes == b"hold" => {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
                Ok(bytes) if bytes == b"fail" => {
                    tokio::fs::remove_file(&file).await?;
                    anyhow::bail!("isolated creation fixture rejected {stage}");
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Ok(_) => anyhow::bail!("invalid isolated creation fixture"),
                Err(error) => return Err(error.into()),
            }
        }
    })
    .await?
}

pub(super) struct Worker {
    pub(super) host: Arc<Host>,
    pub(super) actor: access::Principal,
    pub(super) sender: mpsc::Sender<Reply>,
    pub(super) observing: bool,
    pub(super) kind: &'static str,
}

impl Worker {
    pub(super) async fn execute(self, mut request: Value, slot: OwnedSemaphorePermit) {
        let id = request["requestId"].take();
        let fields = request.as_object_mut().expect("request object");
        fields.remove("requestId");
        let legacy = fields.remove("subscribe").is_none();
        let key = fields
            .remove("idempotencyKey")
            .expect("validated creation key");
        let result = self
            .run(request, key.as_str().expect("validated string"))
            .await;
        let frame = match result {
            Ok(snapshot) if readable(&self.host, &self.actor, &snapshot) && !retired(&snapshot) => {
                let mut frame = response(self.kind, &id, Some(&snapshot), None);
                // The receipt stays immutable. Existing graphical readers expect
                // current titles and labels in the top-level resource on replay.
                if snapshot["phase"] == "completed"
                    && let Some(agent) = snapshot["agentId"].as_str()
                {
                    match timeline::snapshot_for(&self.host, agent.to_owned()).await {
                        Ok(latest) if latest["workspaceId"] == snapshot["workspaceId"] => {
                            frame["message"]["payload"]["agent"] = latest
                        }
                        _ => frame = response(self.kind, &id, None, Some(DENIED)),
                    }
                }
                frame
            }
            Ok(_) => response(self.kind, &id, None, Some(DENIED)),
            Err("workspace_request_key_conflict" | "agent_request_key_conflict") if legacy => {
                response(
                    self.kind,
                    &id,
                    None,
                    Some("operation key already used for different input"),
                )
            }
            Err(message) => response(self.kind, &id, None, Some(message)),
        };
        let _ = self.sender.try_send(Reply {
            frame,
            _slot: Some(slot),
        });
    }

    fn notify(&self, snapshot: &Value) {
        if self.observing && readable(&self.host, &self.actor, snapshot) {
            let _ = self.sender.try_send(Reply {
                frame: update(snapshot),
                _slot: None,
            });
        }
    }

    fn broadcast(&self, snapshot: &Value) {
        self.notify(snapshot);
        let _ = self.host.events.send(json!({"creationProgress":snapshot}));
    }

    async fn advance(
        &self,
        snapshot: &mut Value,
        phase: &str,
        stage: Option<&'static str>,
    ) -> Result<()> {
        let mut next = snapshot.clone();
        next["phase"] = json!(phase);
        next["revision"] = json!(snapshot["revision"].as_u64().context("invalid revision")? + 1);
        *snapshot = self
            .host
            .db
            .call(move |db| {
                db.advance_creation(&next, stage)?;
                Ok(next)
            })
            .await?;
        self.broadcast(snapshot);
        Ok(())
    }
    async fn run(&self, mut request: Value, key: &str) -> Result<Value, &'static str> {
        let h = &self.host;
        let is_workspace = self.kind == "workspace";
        let invalid = "Invalid creation request";
        if directory::validate_creation_visibility(&request, is_workspace).is_err() {
            return Err(invalid);
        }
        let has_agent = !is_workspace || request["agent"].is_object();
        if request["internal"] == true
            || (is_workspace
                && (request
                    .get("workspaceId")
                    .is_some_and(|id| !id.as_str().is_some_and(valid_selected_workspace_id))
                    || request.get("agent").is_some_and(|agent| !agent.is_object())))
        {
            return Err(invalid);
        }
        let agent = if is_workspace {
            &request["agent"]
        } else {
            &request
        };
        if agent["internal"] == true
            || agent
                .get("agentId")
                .is_some_and(|id| !id.as_str().is_some_and(valid_selected_agent_id))
        {
            return Err(invalid);
        }
        // Refuse policy settings before reserving the request or its resources.
        directory::validate_creation_policy(h, &self.actor, agent)
            .map_err(|_| "Invalid or unauthorized tool policy")?;
        let mut hasher = Sha256::new();
        pilsner_storage::update_json_digest(&mut hasher, &request).map_err(|_| invalid)?;
        let digest = hasher.finalize().into();
        let mut snapshot = json!({
            "kind":self.kind,"idempotencyKey":key,"revision":0,"phase":"accepted","error":null,
            "workspaceId":request["workspaceId"],"agentId":agent["agentId"],
        });
        if !readable(h, &self.actor, &snapshot) || *h.stop.borrow() {
            return Err(DENIED);
        }
        let fresh = snapshot.clone();
        let mut updates = h.events.subscribe();
        let mut stopping = h.stop.subscribe();
        if *stopping.borrow() {
            return Err(UNAVAILABLE);
        }
        let claim =
            h.db.call(move |db| db.claim_creation(&digest, &fresh))
                .await
                .map_err(|_| UNAVAILABLE)?;
        match claim {
            CreationClaim::Conflict => {
                return Err(if is_workspace {
                    "workspace_request_key_conflict"
                } else {
                    "agent_request_key_conflict"
                });
            }
            CreationClaim::Existing(mut prior) => loop {
                if !readable(h, &self.actor, &prior) || retired(&prior) {
                    return Err(DENIED);
                }
                self.notify(&prior);
                if matches!(prior["phase"].as_str(), Some("completed" | "failed")) {
                    return Ok(prior);
                }
                prior = tokio::time::timeout(Duration::from_secs(180), async {
                    loop {
                        let event = tokio::select! {
                            event = updates.recv() => event.map_err(|_| UNAVAILABLE)?,
                            _ = stopping.changed() => return Err(UNAVAILABLE),
                        };
                        let next = &event["creationProgress"];
                        if matches_request(next, self.kind, key)
                            && next["revision"].as_u64() > prior["revision"].as_u64()
                        {
                            return Ok::<Value, &'static str>(next.clone());
                        }
                    }
                })
                .await
                .map_err(|_| UNAVAILABLE)??;
            },
            CreationClaim::Accepted => self.broadcast(&snapshot),
        }
        let mut stage = if is_workspace { "workspace" } else { "agent" };
        let run = async {
            let worktree = is_workspace && request["source"]["kind"] == "worktree";
            let mut resource_key = if worktree || key.len() <= 256 {
                key.to_owned()
            } else {
                managed::operation_key(key)?
            };
            if is_workspace {
                isolated_creation_gate(&h.home, "workspace").await?;
                // v26 fingerprints the whole worktree request, including its
                // initial agent. Preserve that body until the reservation commits.
                // Only the fresh directory claim may apply a local title.
                if request["source"]["kind"] == "directory"
                    && self
                        .actor
                        .check(h.policy.as_ref(), AGENT, &request["agent"])
                        .is_ok()
                    && h.config
                        .read()
                        .await
                        .metadata_generation
                        .has_preferred_provider()
                    && let Some(name) = title::from_initial_prompt(&request)
                {
                    request["title"] = json!(name);
                }
                let reply = provision(h, &self.actor, &request, &resource_key).await?;
                ensure!(reply["workspace"].is_object(), "workspace unavailable");
                snapshot["workspaceId"] = reply["workspace"]["id"].clone();
                snapshot["workspace"] = reply["workspace"].clone();
                if let Some(reason) = reply.get("setupSkippedReason") {
                    snapshot["setupSkippedReason"] = reason.clone();
                }
                self.advance(
                    &mut snapshot,
                    "workspace_ready",
                    Some(if has_agent { "agent" } else { "workspace" }),
                )
                .await?;
                ensure!(reply["error"].is_null(), "workspace setup failed");
                if let Some(agent) = request.as_object_mut().unwrap().remove("agent") {
                    ensure!(
                        reply.get("setupSkippedReason").is_none(),
                        "workspace setup requires review"
                    );
                    stage = "agent";
                    if worktree {
                        resource_key = format!("initial-{}", managed::operation_key(key)?);
                    }
                    request = agent;
                }
            }
            if has_agent {
                ensure!(!*h.stop.borrow(), "host is stopping");
                self.actor.check(h.policy.as_ref(), AGENT, &request)?;
                if request["config"]["provider"] == "mock" {
                    isolated_creation_gate(&h.home, "agent").await?;
                }
                let args = directory::creation_args(&request, snapshot["workspaceId"].as_str())?;
                let (registered, registration) = oneshot::channel();
                let attribution = mcp_create::Attribution {
                    registration: Some(registered),
                    ..Default::default()
                };
                let result = Box::pin(h.create_agent_with_attribution(
                    &self.actor,
                    args,
                    resource_key,
                    Some(attribution),
                ))
                .await;
                // Dispatch may fail after registration (for instance a disabled
                // launch profile). Preserve the saved agent in that case.
                let Ok(Registered { id, start }) = registration.await else {
                    result?;
                    anyhow::bail!("creation did not register an agent");
                };
                let agent = timeline::snapshot_for(h, id.clone()).await?;
                snapshot["workspaceId"] = agent["workspaceId"].clone();
                snapshot["agentId"] = agent["id"].clone();
                snapshot["agent"] = agent;
                if start.is_some() {
                    stage = "prompt";
                }
                self.advance(&mut snapshot, "agent_ready", Some(stage))
                    .await?;
                result?;
                if let Some(mut first) = start {
                    let started =
                        tokio::time::timeout(Duration::from_secs(30), first.admitted(h, &id))
                            .await??;
                    ensure!(started, "initial prompt did not start");
                    self.advance(&mut snapshot, "prompt_started", Some(stage))
                        .await?;
                }
            }
            self.advance(&mut snapshot, "completed", None).await
        };
        let outcome = tokio::select! {
            result=run => Some(result),
            _=stopping.changed() => None,
        };
        if !matches!(outcome, Some(Ok(()))) {
            let unknown = outcome.is_none()
                || matches!(&outcome, Some(Err(e)) if e.is::<tokio::time::error::Elapsed>());
            let error = match outcome {
                _ if unknown => format!("{}_request_outcome_unknown", self.kind),
                Some(Err(e)) if e.is::<prompts::ImageInputError>() => {
                    "The image attachment is invalid or unavailable.".to_owned()
                }
                Some(Err(e)) if e.to_string() == "agent identity already reserved" => {
                    "agent_id_conflict".to_owned()
                }
                Some(Err(e)) if e.to_string() == "workspace identity already reserved" => {
                    "workspace_id_conflict".to_owned()
                }
                _ => format!("{stage}_creation_failed"),
            };
            let (kind, key) = (self.kind, key.to_owned());
            snapshot =
                h.db.call(move |db| db.fail_creation(kind, &key, &error, unknown))
                    .await
                    .map_err(|_| UNAVAILABLE)?;
            self.broadcast(&snapshot);
        }
        Ok(snapshot)
    }
}

pub(in crate::wire) async fn provision(
    h: &Arc<Host>,
    actor: &access::Principal,
    m: &Value,
    key: &str,
) -> Result<Value> {
    directory::validate_creation_visibility(m, true)?;
    directory::validate_creation_policy(h, actor, &m["agent"])?;
    if m["source"]["kind"] == "worktree" {
        return managed::create(h, actor, m, key, true).await;
    }
    ensure!(
        m["source"]["kind"] == "directory" && m["internal"] != true,
        "Expected a directory"
    );
    let mut args = json!({"cwd":m["source"]["path"],"name":m["title"],"background":m["background"],"metadata":m["metadata"]});
    if let Some(project) = m["source"].get("projectId") {
        args["projectId"] = project.clone();
    }
    if let Some(id) = m.get("workspaceId") {
        args["requestedWorkspaceId"] = id.clone();
    }
    let w: Workspace = serde_json::from_value(
        h.dispatch(actor, "workspace.create", args, key.to_owned())
            .await?,
    )?;
    let pid = w.project_id.clone();
    let id = w.id.clone();
    let (parent, fields) =
        h.db.call(move |db| Ok((db.project(&pid)?, db.workspace_fields(&id)?)))
            .await?;
    let mut entry = managed::descriptor(&w, &parent, Some(&fields));
    if w.kind == "local_checkout" {
        let checkout = json!({
            "cwd": w.cwd, "workspaceId": w.id, "projectId": w.project_id,
            "requestId": m["requestId"],
        });
        if actor
            .check(h.policy.as_ref(), "checkout_status_request", &checkout)
            .is_ok()
            && let Ok(_permit) = h.history_reads.try_acquire()
        {
            // The workspace is already committed. Slow or unavailable Git
            // metadata must not turn creation into a failure.
            let _ = tokio::time::timeout(Duration::from_secs(2), directory::checkout(h, &checkout))
                .await;
            h.directories.checkout_observations.decorate(&w, &mut entry);
        }
    }
    Ok(json!({"workspace":entry,"setupTerminalId":null,"error":null}))
}
