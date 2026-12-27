//! Local MCP callbacks. Authority lives only as long as this daemon.
use super::*;
use crate::access::Principal;
use pilsner_storage::Agent;
use std::collections::HashSet;

const LIMIT: usize = 4096;
pub(super) const GUIDANCE: &str =
    "A local completion notice will be queued for the calling agent if this work runs and settles.";

#[derive(Clone)]
pub(super) struct Request {
    pub(super) caller: String,
    pub(super) workspace: String,
    foreground: bool,
    delegation: Option<child_delegation::Grant>,
}

impl Request {
    pub(super) fn from_agent(caller: &Agent) -> Self {
        Self {
            caller: caller.id.clone(),
            workspace: caller.workspace_id.clone(),
            foreground: !caller.background,
            delegation: None,
        }
    }

    pub(super) fn from_child(caller: &Agent, grant: Option<child_delegation::Grant>) -> Self {
        Self {
            delegation: grant,
            ..Self::from_agent(caller)
        }
    }

    fn target_workspace(&self) -> &str {
        self.delegation
            .as_ref()
            .map_or(&self.workspace, |grant| &grant.scope.target_workspace_id)
    }

    pub(super) fn check(&self, db: &Store, workspace: &str) -> Result<()> {
        let caller = db.agent(&self.caller)?;
        ensure!(
            caller.workspace_id == self.workspace
                && self.target_workspace() == workspace
                && !caller.archived
                && caller.status != "closed"
                && !db.workspace(workspace)?.archived
                && !db.workspace(&self.workspace)?.archived,
            "completion notifications require an active caller and target workspace"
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
    turn: String,
    expected: HashSet<String>,
}

#[derive(Default)]
struct State {
    queued: HashMap<String, Notice>,
    running: HashMap<String, Vec<Notice>>,
    waiting: HashMap<String, Vec<Notice>>,
}

impl State {
    fn outstanding(&self) -> impl Iterator<Item = &Notice> {
        self.queued
            .values()
            .chain(self.running.values().flatten())
            .chain(self.waiting.values().flatten())
    }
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
        let mut state = self.state.lock().unwrap();
        state.queued.insert(
            message.to_owned(),
            Notice {
                request: request.clone(),
                target: target.to_owned(),
                message: message.to_owned(),
                actor,
                permit,
                at_ms: chrono::Utc::now().timestamp_millis().max(0) as u64,
                turn: message.to_owned(),
                expected: HashSet::new(),
            },
        );
        self.changed(&request);
    }

    fn changed(&self, request: &Request) {
        let _ = self.events.send(json!({
            "workspaceChanged":request.workspace,
            "completionCaller":request.caller,
        }));
    }

    pub(super) fn waiting_on(&self, caller: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .outstanding()
            .filter(|notice| notice.request.caller == caller)
            .count()
    }

    pub(super) fn add_waits(&self, priorities: &mut pilsner_storage::TerminalPriorities) {
        let state = self.state.lock().unwrap();
        for notice in state.outstanding() {
            if notice.request.foreground {
                priorities.add_wait(&notice.request.workspace, notice.at_ms);
            }
        }
    }

    pub(super) fn activate(&self, target: &str, message: &str, completion: Option<&str>) {
        let mut state = self.state.lock().unwrap();
        if let Some(source) = completion
            && let Some(notices) = state.waiting.remove(target)
        {
            for mut notice in notices {
                if notice.expected.contains(source) {
                    notice.expected.clear();
                    notice.turn = message.to_owned();
                    state
                        .running
                        .entry(target.to_owned())
                        .or_default()
                        .push(notice);
                } else {
                    state
                        .waiting
                        .entry(target.to_owned())
                        .or_default()
                        .push(notice);
                }
            }
        }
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
        let mut state = self.state.lock().unwrap();
        if let Some(notice) = state.queued.remove(message) {
            self.changed(&notice.request);
            self.forget_source(&mut state, &notice.request.caller, message);
        }
    }

    fn forget_source(&self, state: &mut State, target: &str, source: &str) {
        if let Some(notices) = state.waiting.get_mut(target) {
            notices.retain_mut(|notice| {
                notice.expected.remove(source);
                if notice.expected.is_empty() {
                    self.changed(&notice.request);
                    false
                } else {
                    true
                }
            });
            if notices.is_empty() {
                state.waiting.remove(target);
            }
        }
    }

    pub(super) fn hold(&self, target: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(notices) = state.waiting.remove(target) {
            for notice in notices {
                self.changed(&notice.request);
            }
        }
        state.queued.retain(|_, notice| {
            let keep = notice.target != target;
            if !keep {
                self.changed(&notice.request);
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
                self.changed(&n.request);
            }
            keep
        });
        state.running.retain(|_, notices| {
            notices.retain(|n| {
                let keep = n.request.caller != agent;
                if !keep {
                    self.changed(&n.request);
                }
                keep
            });
            !notices.is_empty()
        });
        state.waiting.retain(|target, notices| {
            notices.retain(|n| {
                let keep = target != agent && n.request.caller != agent;
                if !keep {
                    self.changed(&n.request);
                }
                keep
            });
            !notices.is_empty()
        });
    }

    pub(super) fn archive_workspace(&self, workspace: &str) {
        let mut state = self.state.lock().unwrap();
        state.queued.retain(|_, n| {
            n.request.workspace != workspace && n.request.target_workspace() != workspace
        });
        state.running.retain(|_, notices| {
            notices.retain(|n| {
                n.request.workspace != workspace && n.request.target_workspace() != workspace
            });
            !notices.is_empty()
        });
        state.waiting.retain(|_, notices| {
            notices.retain(|n| {
                n.request.workspace != workspace && n.request.target_workspace() != workspace
            });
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
    pub(super) child_delegations: child_delegation::Grants,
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
        let (notices, mut expected) = {
            let mut state = self.registrations.state.lock().unwrap();
            let notices = state.running.remove(target);
            let expected = state
                .outstanding()
                .filter(|notice| outcome == "completed" && notice.request.caller == target)
                .map(|notice| notice.message.clone())
                .collect::<HashSet<_>>();
            (notices, expected)
        };
        if kind != "completed" && !(kind == "cancelled" && replacing) {
            self.registrations.hold(target);
        }
        if *self.stop.borrow() {
            return;
        }
        if notices.is_some() && outcome == "completed" {
            expected.extend(db.pending_agent_notices(target).unwrap_or_default());
        }
        for notice in notices.into_iter().flatten() {
            let request = notice.request.clone();
            let source = notice.message.clone();
            if let Err(error) = self.enqueue(db, notice, outcome, &expected) {
                self.registrations.forget_source(
                    &mut self.registrations.state.lock().unwrap(),
                    &request.caller,
                    &source,
                );
                tracing::debug!(%error, "local agent completion notice was not queued");
            }
            self.registrations.changed(&request);
        }
    }

    fn enqueue(
        &self,
        db: &mut Store,
        notice: Notice,
        outcome: &str,
        expected: &HashSet<String>,
    ) -> Result<()> {
        if let Some(grant) = notice.request.delegation.clone() {
            return self.child_delegations.with_grant(&grant, || {
                grant.scope.check(db)?;
                grant
                    .scope
                    .check_policy(&notice.actor, self.policy.as_ref())?;
                self.deliver(db, notice, outcome, expected)
            });
        }
        self.deliver(db, notice, outcome, expected)
    }

    fn deliver(
        &self,
        db: &mut Store,
        notice: Notice,
        outcome: &str,
        expected: &HashSet<String>,
    ) -> Result<()> {
        let Notice {
            request,
            target,
            message,
            actor,
            permit,
            at_ms,
            turn,
            ..
        } = notice;
        let waiting = !expected.is_empty();
        let recipient = db.agent(&target)?;
        ensure!(!recipient.archived, "target agent is archived");
        request.check(db, &recipient.workspace_id)?;
        if request.delegation.is_some() {
            ensure!(
                recipient.parent_id.as_deref() == Some(&request.caller),
                "delegated child is detached"
            );
        }
        actor.check(self.policy.as_ref(), "connect", &Value::Null)?;
        actor.check(
            self.policy.as_ref(),
            "agent.get",
            &scope(&target, request.target_workspace()),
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
        // Only the original creator's observation follows the child's delegated
        // work. The next activation must be an actual local completion prompt.
        let again = if waiting && recipient.parent_id.as_deref() == Some(&request.caller) {
            self.registrations.reserve().ok()
        } else {
            None
        };
        let suffix = if waiting {
            " It still has agents it is waiting on."
        } else {
            ""
        };
        let text =
            format!("Agent completion notice: {subject} {outcome} (message {message}).{suffix}");
        let key = format!("agent-completion-{message}-{turn}");
        let parts = pilsner_storage::PromptParts {
            turn_trigger: Some(pilsner_storage::TurnTrigger::AgentCompletion {
                label: recipient.title.chars().take(512).collect(),
                outcome: outcome.to_owned(),
                waiting,
                source: message.clone(),
            }),
            ..Default::default()
        };
        let (id, fresh) = if request.delegation.is_some() {
            db.enqueue_delegated_completion(&request.caller, &key, &text, &parts)?
        } else {
            db.enqueue_with_parts(&request.caller, &key, &text, Some(&key), &parts)?
        };
        if fresh {
            let caller = db.agent(&request.caller)?;
            self.grants.assign_scoped(
                &request.caller,
                &id,
                actor.clone(),
                request
                    .delegation
                    .clone()
                    .map(|grant| (grant, target.clone())),
            );
            permit.send(caller);
            if let Some(permit) = again {
                self.registrations
                    .state
                    .lock()
                    .unwrap()
                    .waiting
                    .entry(target.clone())
                    .or_default()
                    .push(Notice {
                        request,
                        target,
                        message,
                        actor,
                        permit,
                        at_ms,
                        turn,
                        expected: expected.clone(),
                    });
            }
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
            child_delegations: self.child_delegations.clone(),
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
