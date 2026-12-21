//! Socket-owned waits use the existing event stream; no task or polling loop per caller.
use super::*;
use crate::access::Principal;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Waits(HashMap<String, Wait>);

struct Wait {
    agent: String,
    deadline: Option<Instant>,
    record: bool,
    run_output: bool,
    message: Option<String>,
}

#[derive(Default)]
struct ReadPlan {
    snapshot: bool,
    history: bool,
    run_output: bool,
    messages: HashSet<String>,
}

struct Read {
    state: pilsner_storage::FinishState,
    workspace: Option<Workspace>,
    outcomes: HashMap<String, String>,
    prior: Option<Result<Option<String>>>,
}

impl ReadPlan {
    fn add(&mut self, wait: &Wait) {
        self.run_output |= wait.run_output;
        if let Some(message) = &wait.message {
            self.messages.insert(message.clone());
        } else {
            self.history = true;
            self.snapshot |= !wait.run_output;
        }
    }

    fn read(self, db: &Store, id: &str) -> Result<Read> {
        let state = if self.history {
            db.finish_state(id)?
        } else {
            pilsner_storage::FinishState {
                agent: db.agent(id)?,
                last_message: None,
                error: None,
            }
        };
        let workspace = self
            .snapshot
            .then(|| db.workspace(&state.agent.workspace_id))
            .transpose()?;
        let mut outcomes = HashMap::new();
        for message in self.messages {
            if let Some(outcome) = db.send_outcome(id, &message)? {
                outcomes.insert(message, outcome);
            }
        }
        let prior = self.run_output.then(|| db.prior_run_output(id));
        Ok(Read {
            state,
            workspace,
            outcomes,
            prior,
        })
    }
}

fn error(id: &Value, message: &str) -> Value {
    session_frame(
        "wait_for_finish_response",
        json!({"requestId":id,"status":"error",
        "error":message,"lastMessage":null,"final":null}),
    )
}

impl Waits {
    pub async fn deadline(&self) {
        match self.0.values().filter_map(|w| w.deadline).min() {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }

    pub async fn expire(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
    ) -> Result<()> {
        let now = Instant::now();
        let due: HashSet<_> = self
            .0
            .values()
            .filter(|w| w.deadline.is_some_and(|at| at <= now))
            .map(|w| w.agent.clone())
            .collect();
        for id in due {
            self.update(host, actor, ws, &id).await?;
        }
        Ok(())
    }

    pub async fn register(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
        m: &Value,
    ) -> Result<()> {
        let result: Result<_> = async {
            let req = dispatch::string(m, "requestId")?;
            ensure!(req.len() <= 512, "invalid wait request ID");
            ensure!(!self.0.contains_key(&req), "duplicate wait request ID");
            ensure!(self.0.len() < 16, "too many outstanding waits");
            let identifier = dispatch::string(m, "agentId")?;
            ensure!(identifier.len() <= 1024, "agent identifier is too long");
            let deadline = if let Some(raw) = m.get("timeoutMs") {
                let ms = raw
                    .as_u64()
                    .filter(|x| *x > 0)
                    .context("invalid wait timeout")?;
                Some(
                    Instant::now()
                        .checked_add(Duration::from_millis(ms))
                        .context("wait timeout is too long")?,
                )
            } else {
                None
            };
            let record = m["pilsnerRecord"] == true;
            let run_output = m["pilsnerRunOutput"] == true;
            ensure!(
                !run_output || (!record && m.get("pilsnerMessageId").is_none()),
                "cannot combine run output with other wait projections"
            );
            let message = m
                .get("pilsnerMessageId")
                .map(|v| {
                    v.as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 256 && !record)
                        .map(str::to_owned)
                        .context("invalid send wait")
                })
                .transpose()?;
            let mut plans = HashMap::<String, ReadPlan>::new();
            for wait in self.0.values() {
                plans.entry(wait.agent.clone()).or_default().add(wait);
            }
            let actor = actor.clone();
            let policy = host.policy.clone();
            let (wait, read) = host
                .db
                .call(move |db| {
                    let agent = db.resolve_agent_id(&identifier)?;
                    if record || run_output {
                        actor.check(policy.as_ref(), "agent.get", &json!({"id":agent}))?;
                    }
                    actor.check(
                        policy.as_ref(),
                        "wait_for_finish_request",
                        &json!({"agentId":agent}),
                    )?;
                    let wait = Wait {
                        agent,
                        deadline,
                        record,
                        run_output,
                        message,
                    };
                    // Authorize the resolved identifier before reading its state and
                    // keep both reads in one writer job for newly registered waits.
                    let mut plan = plans.remove(&wait.agent).unwrap_or_default();
                    plan.add(&wait);
                    let read = plan.read(db, &wait.agent);
                    Ok((wait, read))
                })
                .await?;
            let agent = wait.agent.clone();
            self.0.insert(req, wait);
            Ok((agent, read))
        }
        .await;
        match result {
            Ok((agent, read)) => self.deliver(host, actor, ws, &agent, read).await,
            Err(e) => send(ws, error(&m["requestId"], &e.to_string())).await,
        }
    }

    pub async fn update(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
        id: &str,
    ) -> Result<()> {
        let mut plan = ReadPlan::default();
        let mut relevant = false;
        for wait in self.0.values().filter(|w| w.agent == id) {
            relevant = true;
            plan.add(wait);
        }
        if !relevant {
            return Ok(());
        }
        // Events are hints: another queued turn may already own the agent.
        let target = id.to_owned();
        let read = host.db.call(move |db| plan.read(db, &target)).await;
        self.deliver(host, actor, ws, id, read).await
    }

    async fn deliver(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
        id: &str,
        read: Result<Read>,
    ) -> Result<()> {
        let Read {
            state,
            workspace,
            outcomes,
            prior,
        } = match read {
            Ok(read) => read,
            Err(e) => {
                let keys: Vec<_> = self
                    .0
                    .iter()
                    .filter(|(_, w)| w.agent == id)
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    self.0.remove(&key);
                    send(ws, error(&json!(key), &e.to_string())).await?;
                }
                return Ok(());
            }
        };
        let final_state = if let Some(workspace) = workspace {
            let mut state = snapshot(&state.agent, &workspace);
            host.decorate(&mut state).await;
            Some(state)
        } else {
            None
        };
        let permission = if let Some(snapshot) = &final_state {
            snapshot["attentionReason"] == "permission"
        } else {
            state.agent.attention_reason.as_deref() == Some("permission")
                || !host.pending_permissions(id).await.is_empty()
        };
        let status = if permission {
            Some("permission")
        } else {
            match state.agent.status.as_str() {
                "running" | "initializing" => None,
                "error" => Some("error"),
                _ => Some("idle"),
            }
        };
        let now = Instant::now();
        let ready: Vec<_> = self
            .0
            .iter()
            .filter(|(_, w)| w.agent == id)
            .filter_map(|(key, w)| {
                let (status, error) = if w.run_output && matches!(prior, Some(Err(_))) {
                    (Some("error"), Some("structured turn unavailable"))
                } else if w.run_output && matches!(prior, Some(Ok(Some(_)))) {
                    (Some("idle"), None)
                } else if let Some(message) = w.message.as_ref() {
                    let outcome = outcomes.get(message).map(String::as_str);
                    match outcome {
                        Some("completed") => (status.map(|_| "idle"), None),
                        Some("queued" | "running") if status == Some("permission") => {
                            (status, None)
                        }
                        Some("queued" | "running") if status.is_none() => (None, None),
                        Some(reason @ ("withdrawn" | "held" | "failed" | "cancelled")) => {
                            (Some("error"), Some(reason))
                        }
                        _ => (Some("error"), Some("interrupted")),
                    }
                } else {
                    (status, state.error.as_deref())
                };
                (status.is_some() || w.deadline.is_some_and(|t| now >= t))
                    .then(|| (key.clone(), status, error))
            })
            .collect();
        for (key, status, reason) in ready {
            let Some(wait) = self.0.remove(&key) else {
                continue;
            };
            let mut agent = if wait.message.is_some() || wait.run_output {
                json!({"id":id})
            } else {
                final_state.as_ref().expect("requested snapshot").clone()
            };
            if wait.record || wait.run_output {
                if let Err(e) = actor.check(host.policy.as_ref(), "agent.get", &json!({"id":id})) {
                    send(ws, error(&json!(key), &e.to_string())).await?;
                    continue;
                }
                if wait.record {
                    agent["pilsnerRecord"] = json!(state.agent);
                }
            }
            let output = if wait.run_output
                && let Some(Ok(Some(text))) = &prior
            {
                agent["pilsnerEarlierTurn"] = json!(true);
                Some(text)
            } else if status.is_some()
                && wait.message.is_none()
                && (!wait.run_output || status != Some("error"))
            {
                state.last_message.as_ref()
            } else {
                None
            };
            let request = json!({"agentId":id,"requestId":key});
            let reply = match actor.check(host.policy.as_ref(), "wait_for_finish_request", &request)
            {
                Ok(()) => session_frame(
                    "wait_for_finish_response",
                    json!({"requestId":key,
                    "status":status.unwrap_or("timeout"),"final":agent,"error":reason,
                    "lastMessage":output}),
                ),
                Err(e) => error(&json!(key), &e.to_string()),
            };
            send(ws, reply).await?;
        }
        Ok(())
    }
}
