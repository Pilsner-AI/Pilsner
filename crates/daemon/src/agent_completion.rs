//! One-shot local MCP callbacks. Authority lives only as long as this daemon.
use super::*;
use crate::access::Principal;
use pilsner_storage::Agent;

const LIMIT: usize = 4096;
pub(super) const GUIDANCE: &str =
    "A local completion notice will be queued for the calling agent if this work runs and settles.";

#[derive(Clone)]
pub(super) struct Request {
    pub(super) caller: String,
    pub(super) workspace: String,
    foreground: bool,
}

impl Request {
    pub(super) fn from_agent(caller: &Agent) -> Self {
        Self {
            caller: caller.id.clone(),
            workspace: caller.workspace_id.clone(),
            foreground: !caller.background,
        }
    }

    pub(super) fn check(&self, db: &Store, workspace: &str) -> Result<()> {
        let caller = db.agent(&self.caller)?;
        ensure!(
            caller.workspace_id == workspace
                && self.workspace == workspace
                && !caller.archived
                && caller.status != "closed"
                && !db.workspace(workspace)?.archived,
            "completion notifications require an active caller in the target workspace"
        );
        Ok(())
    }
}

struct Notice {
    request: Request,
    target: String,
    message: String,
    actor: Principal,
    permit: mpsc::OwnedPermit<Agent>,
    at_ms: u64,
}

#[derive(Default)]
struct State {
    queued: HashMap<String, Notice>,
    running: HashMap<String, Vec<Notice>>,
}

#[derive(Clone)]
pub(super) struct Registrations {
    state: Arc<std::sync::Mutex<State>>,
    wakes: mpsc::Sender<Agent>,
    events: broadcast::Sender<Value>,
}

impl Registrations {
    pub(super) fn new(events: broadcast::Sender<Value>) -> (Self, mpsc::Receiver<Agent>) {
        let (wakes, receiver) = mpsc::channel(LIMIT);
        (
            Self {
                state: Default::default(),
                wakes,
                events,
            },
            receiver,
        )
    }

    // Reserve room before accepting the operation. Dropping an unconsumed
    // registration frees its slot; delivering one transfers it to the wake queue.
    pub(super) fn reserve(&self) -> Result<mpsc::OwnedPermit<Agent>> {
        self.wakes.clone().try_reserve_owned().map_err(|_| {
            anyhow::anyhow!("local agent completion notification capacity unavailable")
        })
    }

    pub(super) fn register(
        &self,
        request: Request,
        target: &str,
        message: &str,
        actor: Principal,
        permit: mpsc::OwnedPermit<Agent>,
    ) {
        let workspace = request.workspace.clone();
        self.state.lock().unwrap().queued.insert(
            message.to_owned(),
            Notice {
                request,
                target: target.to_owned(),
                message: message.to_owned(),
                actor,
                permit,
                at_ms: chrono::Utc::now().timestamp_millis().max(0) as u64,
            },
        );
        self.changed(&workspace);
    }

    fn changed(&self, workspace: &str) {
        let _ = self.events.send(json!({"workspaceChanged":workspace}));
    }

    pub(super) fn add_waits(&self, priorities: &mut pilsner_storage::TerminalPriorities) {
        let state = self.state.lock().unwrap();
        for notice in state
            .queued
            .values()
            .chain(state.running.values().flatten())
        {
            if notice.request.foreground {
                priorities.add_wait(&notice.request.workspace, notice.at_ms);
            }
        }
    }

    pub(super) fn activate(&self, target: &str, message: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(notice) = state.queued.remove(message)
            && notice.target == target
        {
            state
                .running
                .entry(target.to_owned())
                .or_default()
                .push(notice);
        }
    }

    pub(super) fn withdraw(&self, message: &str) {
        if let Some(notice) = self.state.lock().unwrap().queued.remove(message) {
            self.changed(&notice.request.workspace);
        }
    }

    pub(super) fn hold(&self, target: &str) {
        self.state.lock().unwrap().queued.retain(|_, notice| {
            let keep = notice.target != target;
            if !keep {
                self.changed(&notice.request.workspace);
            }
            keep
        });
    }

    // A stop or close also revokes all callbacks requested by that caller.
    // Preserve observations of its running turn for other callers.
    pub(super) fn stop(&self, agent: &str) {
        let mut state = self.state.lock().unwrap();
        state.queued.retain(|_, n| {
            let keep = n.target != agent && n.request.caller != agent;
            if !keep {
                self.changed(&n.request.workspace);
            }
            keep
        });
        state.running.retain(|_, notices| {
            notices.retain(|n| {
                let keep = n.request.caller != agent;
                if !keep {
                    self.changed(&n.request.workspace);
                }
                keep
            });
            !notices.is_empty()
        });
    }

    pub(super) fn archive_workspace(&self, workspace: &str) {
        let mut state = self.state.lock().unwrap();
        state.queued.retain(|_, n| n.request.workspace != workspace);
        state.running.retain(|_, notices| {
            notices.retain(|n| n.request.workspace != workspace);
            !notices.is_empty()
        });
    }
}

#[derive(Clone)]
pub(super) struct Delivery {
    pub(super) registrations: Registrations,
    pub(super) grants: access::DispatchGrants,
    pub(super) policy: Arc<dyn access::AccessPolicy>,
    pub(super) stop: watch::Receiver<bool>,
}

impl Delivery {
    // Run on the database actor after committing the terminal event, so stop,
    // close and archive cannot slip between validating and enqueuing a notice.
    pub(super) fn settle(&self, db: &mut Store, target: &str, kind: &str, replacing: bool) {
        let outcome = match kind {
            "completed" => "completed",
            "failed" => "failed",
            "cancelled" => "cancelled",
            _ => return,
        };
        let notices = self
            .registrations
            .state
            .lock()
            .unwrap()
            .running
            .remove(target);
        if kind != "completed" && !(kind == "cancelled" && replacing) {
            self.registrations.hold(target);
        }
        if *self.stop.borrow() {
            return;
        }
        for notice in notices.into_iter().flatten() {
            self.registrations.changed(&notice.request.workspace);
            if let Err(error) = self.enqueue(db, notice, outcome) {
                tracing::debug!(%error, "local agent completion notice was not queued");
            }
        }
    }

    fn enqueue(&self, db: &mut Store, notice: Notice, outcome: &str) -> Result<()> {
        let Notice {
            request,
            target,
            message,
            actor,
            permit,
            ..
        } = notice;
        let recipient = db.agent(&target)?;
        ensure!(!recipient.archived, "target agent is archived");
        request.check(db, &recipient.workspace_id)?;
        actor.check(self.policy.as_ref(), "connect", &Value::Null)?;
        actor.check(
            self.policy.as_ref(),
            "agent.get",
            &scope(&target, &request.workspace),
        )?;
        let caller = scope(&request.caller, &request.workspace);
        actor.check(self.policy.as_ref(), "agent.get", &caller)?;
        actor.check(self.policy.as_ref(), "agent.send", &caller)?;
        // Imported agent identifiers need not be UUIDs. Keep arbitrary legacy
        // strings out of the notice; the host message ID still identifies the work.
        let subject = if safe_agent_id(&target) {
            format!("agent {target}")
        } else {
            "the delegated agent".to_owned()
        };
        let text = format!("Agent completion notice: {subject} {outcome} (message {message}).");
        let key = format!("agent-completion-{message}");
        let (id, fresh) = db.enqueue_with_message(&request.caller, &key, &text, Some(&key))?;
        if fresh {
            self.grants.assign(&request.caller, &id, actor);
            permit.send(db.agent(&request.caller)?);
        }
        Ok(())
    }
}

fn safe_agent_id(id: &str) -> bool {
    let hex = |text: &str, size| text.len() == size && text.bytes().all(|b| b.is_ascii_hexdigit());
    if let Some(id) = id.strip_prefix("agt_") {
        return hex(id, 32);
    }
    let mut fields = id.split('-');
    [8, 4, 4, 4, 12]
        .into_iter()
        .all(|size| fields.next().is_some_and(|field| hex(field, size)))
        && fields.next().is_none()
}

fn scope(agent: &str, workspace: &str) -> Value {
    json!({"id":agent,"agentId":agent,"workspaceId":workspace})
}

impl Host {
    pub(super) fn completion_delivery(&self) -> Delivery {
        Delivery {
            registrations: self.completion.clone(),
            grants: self.grants.clone(),
            policy: self.policy.clone(),
            stop: self.stop.subscribe(),
        }
    }

    pub(super) async fn wake_completion_callers(self: Arc<Self>, mut wakes: mpsc::Receiver<Agent>) {
        let mut stop = self.stop.subscribe();
        while !*stop.borrow() {
            let caller = tokio::select! {
                biased;
                _ = stop.changed() => break,
                caller = wakes.recv() => match caller {
                    Some(caller) => caller,
                    None => break,
                }
            };
            self.queue_changed(&caller.id);
            if let Err(error) = self.kick(caller).await {
                tracing::debug!(%error, "local agent completion notice could not dispatch");
            }
        }
    }
}
