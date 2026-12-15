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
}

impl Request {
    pub(super) fn from_agent(caller: &Agent) -> Self {
        Self {
            caller: caller.id.clone(),
            workspace: caller.workspace_id.clone(),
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
}

#[derive(Default)]
struct State {
    queued: HashMap<String, Notice>,
    running: HashMap<String, Vec<Notice>>,
}

#[derive(Clone, Default)]
pub(super) struct Registrations(Arc<std::sync::Mutex<State>>);

impl Registrations {
    // Admission and registration both happen on the database actor.
    pub(super) fn check_capacity(&self) -> Result<()> {
        let state = self.0.lock().unwrap();
        ensure!(
            state.queued.len() + state.running.values().map(Vec::len).sum::<usize>() < LIMIT,
            "too many pending agent completion notifications"
        );
        Ok(())
    }

    pub(super) fn register(&self, request: Request, target: &str, message: &str, actor: Principal) {
        self.0.lock().unwrap().queued.insert(
            message.to_owned(),
            Notice {
                request,
                target: target.to_owned(),
                message: message.to_owned(),
                actor,
            },
        );
    }

    pub(super) fn activate(&self, target: &str, message: &str) {
        let mut state = self.0.lock().unwrap();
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
        self.0.lock().unwrap().queued.remove(message);
    }

    pub(super) fn hold(&self, target: &str) {
        self.0
            .lock()
            .unwrap()
            .queued
            .retain(|_, notice| notice.target != target);
    }

    // A stop or close also revokes all callbacks requested by that caller.
    // Preserve observations of its running turn for other callers.
    pub(super) fn stop(&self, agent: &str) {
        let mut state = self.0.lock().unwrap();
        state
            .queued
            .retain(|_, n| n.target != agent && n.request.caller != agent);
        state.running.retain(|_, notices| {
            notices.retain(|n| n.request.caller != agent);
            !notices.is_empty()
        });
    }

    pub(super) fn archive_workspace(&self, workspace: &str) {
        let mut state = self.0.lock().unwrap();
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
    pub(super) wakes: mpsc::UnboundedSender<Agent>,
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
        let notices = self.registrations.0.lock().unwrap().running.remove(target);
        if kind != "completed" && !(kind == "cancelled" && replacing) {
            self.registrations.hold(target);
        }
        if *self.stop.borrow() {
            return;
        }
        for notice in notices.into_iter().flatten() {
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
        // All interpolated values are host-generated IDs or host-defined
        // outcomes. Never turn provider output, titles or errors into a prompt.
        let text =
            format!("Agent completion notice: agent {target} {outcome} (message {message}).");
        let key = format!("agent-completion-{message}");
        let (id, fresh) = db.enqueue_with_message(&request.caller, &key, &text, Some(&key))?;
        if fresh {
            self.grants.assign(&request.caller, &id, actor);
            let _ = self.wakes.send(db.agent(&request.caller)?);
        }
        Ok(())
    }
}

fn scope(agent: &str, workspace: &str) -> Value {
    json!({"id":agent,"agentId":agent,"workspaceId":workspace})
}

impl Host {
    pub(super) fn completion_delivery(&self) -> Delivery {
        Delivery {
            registrations: self.completion.clone(),
            wakes: self.completion_wakes.clone(),
            grants: self.grants.clone(),
            policy: self.policy.clone(),
            stop: self.stop.subscribe(),
        }
    }

    pub(super) async fn wake_completion_callers(
        self: Arc<Self>,
        mut wakes: mpsc::UnboundedReceiver<Agent>,
    ) {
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
