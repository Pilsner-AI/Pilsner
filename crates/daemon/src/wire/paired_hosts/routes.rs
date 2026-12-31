//! One-hop device sessions. The owning WebSocket is the only route directory.
use super::*;
use pilsner_frame_transport::{Decoder, Frame, Framing};
use pilsner_host_links::{DeviceRevoked, LinkClient, Operation as LinkOperation, route_frame};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
    time::timeout,
};

const OPEN: &str = "hosts.route.open.request";
const FRAME: &str = "hosts.route.frame.request";
const CLOSE: &str = "hosts.route.close.request";
const OFFLINE: Problem = Problem("host_offline", "The paired host is unavailable.");
const DISABLED: Problem = Problem("host_disabled", "The paired host is disabled.");
const LIMITED: Problem = Problem("resource_limit", "Paired host channel limit reached.");
const BAD_FRAME: Problem = Problem("invalid_request", "Invalid paired host frame.");
const DENIED: Problem = Problem(
    "permission_denied",
    "Paired host access is no longer available.",
);
const MAX_INPUT: usize = 32 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(32);

fn link_problem(error: anyhow::Error) -> Problem {
    if error.is::<DeviceRevoked>() {
        DENIED
    } else {
        OFFLINE
    }
}

pub(in crate::wire) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        OPEN | FRAME | CLOSE | super::link::OPEN | super::link::ACK
    )
}

pub(in crate::wire) fn permitted(h: &Host, actor: &Principal, local: bool) -> bool {
    authorized(h, actor, local) && actor.check(h.policy.as_ref(), OPEN, &Value::Null).is_ok()
}

struct Channel {
    server: String,
    scope: String,
    opening: Option<Value>,
    tx: mpsc::Sender<Frame>,
    worker: JoinHandle<()>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

pub(super) enum Event {
    Ready,
    Data(Frame),
    End(Problem),
    Link(super::link::Event),
}

pub(super) type Output = (String, Event);

pub(in crate::wire) enum RoutedOutput {
    Json(Value),
    Binary(Vec<u8>),
}

pub(in crate::wire) struct Routes {
    entries: BTreeMap<String, Channel>,
    links: super::link::Links,
    output: mpsc::Sender<Output>,
    events: mpsc::Receiver<Output>,
}

impl Default for Routes {
    fn default() -> Self {
        let (output, events) = mpsc::channel(8);
        Self {
            entries: BTreeMap::new(),
            links: Default::default(),
            output,
            events,
        }
    }
}

impl Routes {
    pub(in crate::wire) async fn handle(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        len: usize,
    ) -> Option<Value> {
        match m["type"].as_str()? {
            super::link::OPEN | super::link::ACK => {
                self.links.control(h, actor, local, m, len, &self.output)
            }
            OPEN => {
                let id = &m["requestId"];
                if !pairing::valid_id(id) {
                    return Some(INVALID.frame(OPEN, &Value::Null));
                }
                self.open(h, actor, local, m, len)
                    .err()
                    .map(|problem| problem.frame(OPEN, id))
            }
            CLOSE => {
                if let Some(id) = m["routeId"].as_str() {
                    self.release(id);
                } else if let Some(scope) = m["scopeId"].as_str() {
                    self.entries.retain(|_, channel| channel.scope != scope);
                    self.links.release_scope(scope);
                }
                None
            }
            FRAME => {
                let id = m["routeId"].as_str()?;
                if self.links.contains(id) {
                    return self.links.feed(h, actor, local, id, m, len);
                }
                let channel = self.entries.get(id)?;
                let error = if !allowed(h, actor, local, OPEN, &channel.server) {
                    DENIED
                } else if channel.opening.is_some()
                    || len > MAX_INPUT * 6 + 1024
                    || m["binary"] != false
                    || m.as_object()?.len() != 4
                {
                    BAD_FRAME
                } else if let Some(data) = m["data"].as_str().filter(|s| s.len() <= MAX_INPUT) {
                    if channel.tx.try_send(Frame::Text(data.to_owned())).is_ok() {
                        return None;
                    }
                    LIMITED
                } else {
                    BAD_FRAME
                };
                self.end(id, error)
            }
            _ => None,
        }
    }

    fn open(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        len: usize,
    ) -> Outcome<()> {
        if !permitted(h, actor, local) {
            return Err(FORBIDDEN);
        }
        if len > 4096
            || !m.as_object().is_some_and(|fields| fields.len() == 4)
            || !pairing::valid_id(&m["serverId"])
            || !pairing::valid_id(&m["scopeId"])
        {
            return Err(INVALID);
        }
        let server = m["serverId"].as_str().ok_or(INVALID)?;
        let scope = m["scopeId"].as_str().ok_or(INVALID)?;
        if server.len() > 128
            || scope.len() > 256
            || self
                .entries
                .values()
                .any(|c| c.scope == scope || c.opening.as_ref() == Some(&m["requestId"]))
        {
            return Err(INVALID);
        }
        if !allowed(h, actor, local, OPEN, server) {
            return Err(FORBIDDEN);
        }
        if self.entries.len() >= 4 {
            return Err(LIMITED);
        }
        let permit = SLOTS.try_acquire().map_err(|_| LIMITED)?;
        let id = pilsner_domain::id("sub");
        let (tx, rx) = mpsc::channel(4);
        let peer = Peer {
            host: h.clone(),
            actor: actor.clone(),
            server: server.into(),
            id: id.clone(),
            output: self.output.clone(),
        };
        let worker = tokio::spawn(async move {
            let _permit = permit;
            if let Err(problem) = peer.serve(rx).await {
                let _ = peer.emit(Event::End(problem)).await;
            }
        });
        self.entries.insert(
            id,
            Channel {
                server: server.into(),
                scope: scope.into(),
                opening: Some(m["requestId"].clone()),
                tx,
                worker,
            },
        );
        Ok(())
    }

    pub(in crate::wire) fn release(&mut self, id: &str) {
        self.entries.remove(id);
        self.links.release(id);
    }

    fn end(&mut self, id: &str, problem: Problem) -> Option<Value> {
        let mut channel = self.entries.remove(id)?;
        if let Some(request) = channel.opening.take() {
            return Some(problem.frame(OPEN, &request));
        }
        Some(session_frame(
            "hosts.route.closed",
            json!({
                "subscriptionId":id, "code":problem.0, "message":problem.1
            }),
        ))
    }

    pub(in crate::wire) fn binary(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        bytes: &[u8],
    ) -> Option<Value> {
        let frame = route_frame::decode(bytes)?;
        if self.links.contains(frame.route_id) {
            return Some(self.links.close(frame.route_id, UNSUPPORTED));
        }
        let channel = self.entries.get(frame.route_id)?;
        let problem = if !allowed(h, actor, local, OPEN, &channel.server) {
            DENIED
        } else if frame.payload.first() != Some(&0x31) {
            // Raw binary cannot become a routed filesystem or terminal request.
            UNSUPPORTED
        } else if channel.opening.is_some() || frame.payload.len() > MAX_INPUT + 4 {
            BAD_FRAME
        } else if channel
            .tx
            .try_send(Frame::Binary(axum::body::Bytes::copy_from_slice(
                frame.payload,
            )))
            .is_ok()
        {
            return None;
        } else {
            LIMITED
        };
        self.end(frame.route_id, problem)
    }

    pub(in crate::wire) async fn next(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
    ) -> RoutedOutput {
        loop {
            let (id, event) = self
                .events
                .recv()
                .await
                .expect("socket owns its output sender");
            let event = match event {
                Event::Link(event) => {
                    if let Some(frame) = self.links.deliver(h, actor, local, &id, event) {
                        return RoutedOutput::Json(frame);
                    }
                    continue;
                }
                event => event,
            };
            let Some(channel) = self.entries.get_mut(&id) else {
                continue;
            };
            if !allowed(h, actor, local, OPEN, &channel.server) {
                return RoutedOutput::Json(self.end(&id, DENIED).expect("live route"));
            }
            match event {
                Event::Ready => {
                    let Some(request) = channel.opening.take() else {
                        continue;
                    };
                    return RoutedOutput::Json(session_frame(
                        "hosts.route.open.response",
                        json!({"routeId":id,"requestId":request}),
                    ));
                }
                Event::Data(Frame::Text(data)) => {
                    return RoutedOutput::Json(session_frame(
                        "hosts.route.frame",
                        json!({
                            "subscriptionId":id,"data":data,"binary":false
                        }),
                    ));
                }
                Event::Data(Frame::Binary(data)) => {
                    return match route_frame::encode(&id, &data) {
                        Some(bytes) => RoutedOutput::Binary(bytes),
                        None => RoutedOutput::Json(self.end(&id, BAD_FRAME).expect("live route")),
                    };
                }
                Event::End(problem) => {
                    return RoutedOutput::Json(self.end(&id, problem).expect("live route"));
                }
                Event::Link(_) => unreachable!(),
            }
        }
    }
}

#[derive(Clone, Copy)]
struct RouteCapabilities {
    queue: bool,
    experiments: bool,
    memory: bool,
    swarm_handoffs: bool,
    package_inventory: bool,
    sweeps: bool,
    swarm: bool,
    swarm_retry: bool,
    swarm_dispatch: bool,
    swarm_run_creation: bool,
    swarm_draft_creation: bool,
}

impl RouteCapabilities {
    fn permits_swarm(&self, message: &Value) -> bool {
        self.swarm
            && (message["action"] != "retry" || self.swarm_retry)
            && (message["type"] != "workspace.swarm.node.request" || self.swarm_dispatch)
            && (message["action"] != "run" || self.swarm_run_creation)
            && (message["type"] != "workspace.swarm.draft.request" || self.swarm_draft_creation)
    }

    fn permits_experiment(&self, message: &Value) -> bool {
        self.experiments
            && (self.sweeps
                || (message["definition"].get("sweep").is_none()
                    && message.get("sweepDigest").is_none()))
    }
}

struct Peer {
    host: Arc<Host>,
    actor: Principal,
    server: String,
    id: String,
    output: mpsc::Sender<Output>,
}

#[test]
fn older_paired_hosts_only_receive_plain_experiments() {
    let legacy = RouteCapabilities {
        queue: false,
        experiments: true,
        memory: false,
        swarm_handoffs: false,
        package_inventory: false,
        sweeps: false,
        swarm: false,
        swarm_retry: false,
        swarm_dispatch: false,
        swarm_run_creation: false,
        swarm_draft_creation: false,
    };
    assert!(legacy.permits_experiment(&json!({"definition":{"id":"exp"}})));
    assert!(!legacy.permits_experiment(&json!({"definition":{"sweep":{"path":"README.md"}}})));
    assert!(!legacy.permits_experiment(&json!({"decision":"keep","sweepDigest":"a".repeat(64)})));
    let previous = RouteCapabilities {
        swarm: true,
        ..legacy
    };
    assert!(previous.permits_swarm(&json!({"action":"resume"})));
    assert!(!previous.permits_swarm(&json!({"action":"retry","nodeId":"one"})));
    let dispatch = json!({"type":"workspace.swarm.node.request","operation":{"action":"dispatch"}});
    assert!(!previous.permits_swarm(&dispatch));
    let start = json!({"type":"workspace.swarm.control.request","action":"run"});
    let draft = json!({"type":"workspace.swarm.draft.request"});
    assert!(!previous.permits_swarm(&draft));
    assert!(
        RouteCapabilities {
            swarm_draft_creation: true,
            ..previous
        }
        .permits_swarm(&draft)
    );
    assert!(!previous.permits_swarm(&start));
    assert!(
        RouteCapabilities {
            swarm_run_creation: true,
            ..previous
        }
        .permits_swarm(&start)
    );
    assert!(
        RouteCapabilities {
            swarm_dispatch: true,
            ..previous
        }
        .permits_swarm(&dispatch)
    );
}

impl Peer {
    fn check(&self) -> Outcome<()> {
        if allowed(&self.host, &self.actor, true, OPEN, &self.server) {
            Ok(())
        } else {
            Err(DENIED)
        }
    }

    async fn emit(&self, event: Event) -> Outcome<()> {
        self.output
            .send((self.id.clone(), event))
            .await
            .map_err(|_| OFFLINE)
    }

    async fn connect(&self) -> Outcome<(LinkClient, RouteCapabilities)> {
        let path = self.host.home.join("identities/links");
        let server = self.server.clone();
        let (registry, registration) = tokio::task::spawn_blocking(move || {
            let entry = Registry::summaries(&path)
                .map_err(|_| FAILED)?
                .into_iter()
                .find(|entry| entry.server_id == server)
                .ok_or(UNKNOWN)?;
            if !entry.enabled {
                return Err(DISABLED);
            }
            Ok((
                Registry::open(&path).map_err(|_| FAILED)?,
                entry.registration_id,
            ))
        })
        .await
        .map_err(|_| FAILED)??;
        self.check()?;
        let mut link = registry
            .connect_registration(&registration)
            .await
            .map_err(link_problem)?;
        if link.host().id != self.server {
            return Err(UNKNOWN);
        }
        self.check()?;
        let status = link
            .request(LinkOperation::Status)
            .await
            .map_err(link_problem)?;
        if status["serverId"] != self.server || status["status"] != "running" {
            return Err(OFFLINE);
        }
        let queue = link.host().scope == pilsner_host_links::Scope::Interact
            && status["pairedQueuePrompt"] == true;
        let experiment = link.host().scope == pilsner_host_links::Scope::Interact
            && status["pairedExperiments"] == true
            && self
                .actor
                .check(
                    self.host.policy.as_ref(),
                    "hosts.route.experiment",
                    &json!({"serverId": self.server}),
                )
                .is_ok();
        let caps = RouteCapabilities {
            queue,
            experiments: experiment,
            memory: link.host().scope == pilsner_host_links::Scope::Interact
                && status["pairedSharedMemory"] == 1
                && self
                    .actor
                    .check(
                        self.host.policy.as_ref(),
                        "hosts.route.memory",
                        &json!({"serverId":self.server}),
                    )
                    .is_ok(),
            swarm_handoffs: link.host().scope == pilsner_host_links::Scope::Interact
                && status["pairedSwarmHandoffs"] == 1
                && self
                    .actor
                    .check(
                        self.host.policy.as_ref(),
                        "hosts.route.swarm",
                        &json!({"serverId":self.server}),
                    )
                    .is_ok(),
            package_inventory: link.host().scope == pilsner_host_links::Scope::Interact
                && status["pairedPackageInventory"] == 1
                && self
                    .actor
                    .check(
                        self.host.policy.as_ref(),
                        "hosts.route.package_inventory",
                        &json!({"serverId":self.server}),
                    )
                    .is_ok(),
            sweeps: experiment && status["pairedExperimentSweeps"] == 1,
            swarm_retry: status["pairedSwarmRetry"] == 1,
            swarm_dispatch: status["pairedSwarmDispatch"] == 1,
            swarm_run_creation: status["pairedSwarmRunCreation"] == 1,
            swarm_draft_creation: status["pairedSwarmDraftCreation"] == 1,
            swarm: link.host().scope == pilsner_host_links::Scope::Interact
                && status["pairedSwarm"] == 1
                && self
                    .actor
                    .check(
                        self.host.policy.as_ref(),
                        "hosts.route.swarm",
                        &json!({"serverId":self.server}),
                    )
                    .is_ok(),
        };
        Ok((link, caps))
    }

    async fn serve(&self, mut input: mpsc::Receiver<Frame>) -> Outcome<()> {
        let (mut link, route) = timeout(Duration::from_secs(8), self.connect())
            .await
            .map_err(|_| OFFLINE)??;
        let observe = link.host().scope == pilsner_host_links::Scope::Observe;
        self.check()?;
        self.emit(Event::Ready).await?;
        let mut decoder = None::<Decoder>;
        let mut framing = Framing::default();
        let mut waiting_status = false;
        let mut reasoning_merge = false;
        let until = Instant::now() + Duration::from_secs(15);
        let mut recheck = tokio::time::interval(Duration::from_secs(3));
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let data = tokio::select! {
                closed = link.closed() => return Err(closed.err().map_or(OFFLINE, link_problem)),
                _ = tokio::time::sleep_until(until), if decoder.is_none() => return Err(BAD_FRAME),
                _ = recheck.tick() => { self.check()?; continue; }
                next = input.recv() => next.ok_or(OFFLINE)?,
            };
            self.check()?;
            let data = if let Some(decoder) = &mut decoder {
                decoder.push(data).map_err(|_| BAD_FRAME)?;
                let Some(frame) = decoder.take().await.map_err(|_| BAD_FRAME)? else {
                    continue;
                };
                frame
            } else {
                data
            };
            let Frame::Text(data) = data else {
                return Err(BAD_FRAME);
            };
            let frame: Value = serde_json::from_str(&data).map_err(|_| BAD_FRAME)?;
            if decoder.is_none() {
                let caps = &frame["capabilities"];
                waiting_status = caps["workspace_waiting_status"] == true;
                reasoning_merge = caps["reasoning_merge_enum"] == true;
                let mut reply = server_info(&self.server, &frame, route.queue)?;
                if route.experiments {
                    reply["message"]["payload"]["experimentLaunchReceipts"] = json!(1);
                }
                if route.memory {
                    reply["message"]["payload"]["pairedSharedMemory"] = json!(1);
                }
                if route.swarm_handoffs {
                    reply["message"]["payload"]["pairedSwarmHandoffs"] = json!(1);
                }
                if route.package_inventory {
                    reply["message"]["payload"]["pairedPackageInventory"] = json!(1);
                }
                if route.sweeps {
                    reply["message"]["payload"]["experimentSweeps"] = json!(1);
                }
                if route.swarm {
                    reply["message"]["payload"]["pairedSwarm"] = json!(1);
                    if route.swarm_retry {
                        reply["message"]["payload"]["pairedSwarmRetry"] = json!(1);
                    }
                    if route.swarm_dispatch {
                        reply["message"]["payload"]["pairedSwarmDispatch"] = json!(1);
                    }
                    if route.swarm_run_creation {
                        reply["message"]["payload"]["pairedSwarmRunCreation"] = json!(1);
                    }
                    if route.swarm_draft_creation {
                        reply["message"]["payload"]["pairedSwarmDraftCreation"] = json!(1);
                    }
                }
                reply["message"]["payload"]["features"]["pairedObserveRecovery"] = json!(observe);
                reply["message"]["payload"]["features"]["binaryChunkingV1"] = json!(true);
                reply["message"]["payload"]["features"]["frameCodecs"] = json!(["deflate-raw"]);
                // The hello reply stays plain; later messages use only this route's codec.
                self.emit(Event::Data(Frame::Text(reply.to_string())))
                    .await?;
                framing = super::super::socket::client_framing(caps);
                decoder = Some(Decoder::with_limit(framing, MAX_INPUT));
                continue;
            }
            let Some(mut reply) = self.handle(&mut link, frame, route).await? else {
                continue;
            };
            self.check()?;
            if !waiting_status {
                super::super::directory::legacy_status(&mut reply);
            }
            if !reasoning_merge {
                super::super::timeline::legacy_merge_markers(&mut reply);
            }
            let frames = framing
                .encode(Frame::Text(reply.to_string()))
                .await
                .map_err(|_| BAD_FRAME)?;
            for part in frames {
                self.emit(Event::Data(part)).await?;
            }
        }
    }

    async fn handle(
        &self,
        link: &mut LinkClient,
        frame: Value,
        route: RouteCapabilities,
    ) -> Outcome<Option<Value>> {
        match frame["type"].as_str() {
            Some("ping") => return Ok(Some(json!({"type":"pong"}))),
            Some("session") => {}
            _ => return Err(BAD_FRAME),
        }
        let m = &frame["message"];
        let kind = m["type"]
            .as_str()
            .filter(|t| t.len() <= 128 && t.is_ascii())
            .ok_or(BAD_FRAME)?;
        if kind == "client_heartbeat" {
            return Ok(None);
        }
        let id = &m["requestId"];
        if !pairing::valid_id(id) {
            return Err(BAD_FRAME);
        }
        if kind == "ping" {
            let now = chrono::Utc::now().timestamp_millis();
            let mut payload = json!({"requestId":id,"serverReceivedAt":now,"serverSentAt":now});
            if let Some(sent) = m["clientSentAt"].as_i64() {
                payload["clientSentAt"] = json!(sent);
            }
            return Ok(Some(session_frame("pong", payload)));
        }
        if kind == "send_agent_message_request" && route.queue {
            return self.queue(link, m).await.map(Some);
        }
        if route.swarm_handoffs
            && kind == "workspace.swarm.handoffs.request"
            && let Ok(operation) = LinkOperation::swarm_handoffs(m.clone())
        {
            return self
                .scoped_request(link, operation, kind, id)
                .await
                .map(Some);
        }
        if route.package_inventory
            && kind == "workspace.packages.inventory.request"
            && let Ok(operation) = LinkOperation::package_inventory(m.clone())
        {
            return self
                .scoped_request(link, operation, kind, id)
                .await
                .map(Some);
        }
        if route.memory
            && kind.starts_with("workspace.memory.")
            && let Ok(operation) = LinkOperation::memory(m.clone())
        {
            return self
                .scoped_request(link, operation, kind, id)
                .await
                .map(Some);
        }
        if kind.starts_with("workspace.experiment.")
            && route.permits_experiment(m)
            && let Ok(operation) = LinkOperation::experiment(m.clone())
        {
            return self
                .scoped_request(link, operation, kind, id)
                .await
                .map(Some);
        }
        if route.permits_swarm(m)
            && kind.starts_with("workspace.swarm.")
            && let Ok(operation) = LinkOperation::swarm(m.clone())
        {
            return self
                .scoped_request(link, operation, kind, id)
                .await
                .map(Some);
        }
        let Ok(operation) = LinkOperation::directory_read(m.clone()) else {
            return Ok(Some(
                Problem(
                    "unsupported_capability",
                    "This action is unavailable on the paired session.",
                )
                .frame(kind, id),
            ));
        };
        let reply = link.request(operation).await.map_err(link_problem)?;
        let message = &reply["message"];
        let payload = &message["payload"];
        if reply["type"] != "session" || payload["requestId"] != *id {
            return Err(BAD_FRAME);
        }
        if message["type"] == "rpc_error" {
            return Ok(Some(
                Problem("host_operation_failed", "Paired host read unavailable.").frame(kind, id),
            ));
        }
        if message["type"] != kind.replace("_request", "_response") {
            return Err(BAD_FRAME);
        }
        Ok(Some(reply))
    }

    async fn scoped_request(
        &self,
        link: &mut LinkClient,
        op: LinkOperation,
        kind: &str,
        id: &Value,
    ) -> Outcome<Value> {
        let action = match &op {
            LinkOperation::Experiment { .. } => "hosts.route.experiment",
            LinkOperation::Memory { .. } => "hosts.route.memory",
            LinkOperation::SwarmHandoffs { .. } => "hosts.route.swarm",
            LinkOperation::PackageInventory { .. } => "hosts.route.package_inventory",
            LinkOperation::Swarm { .. } => "hosts.route.swarm",
            _ => return Err(BAD_FRAME),
        };
        if self
            .actor
            .check(
                self.host.policy.as_ref(),
                action,
                &json!({"serverId": self.server, "requestType":kind}),
            )
            .is_err()
        {
            return Ok(DENIED.frame(kind, id));
        }
        let reply = match link.request(op).await {
            Ok(reply) => reply,
            Err(error) if error.is::<DeviceRevoked>() => return Err(DENIED),
            Err(_) if !link.is_closed() => {
                return Ok(Problem(
                    "host_operation_failed",
                    "The paired host did not confirm the workspace request.",
                )
                .frame(kind, id));
            }
            Err(_) => {
                return Err(Problem(
                    "host_outcome_unknown",
                    "Request outcome unknown. Check the paired host before retrying.",
                ));
            }
        };
        if reply["type"] != "session"
            || reply["message"]["payload"]["requestId"] != *id
            || reply["message"]["type"] != kind.replace(".request", ".response")
        {
            return Err(BAD_FRAME);
        }
        Ok(reply)
    }

    async fn queue(&self, link: &mut LinkClient, m: &Value) -> Outcome<Value> {
        let error =
            |code, text| Problem(code, text).frame("send_agent_message_request", &m["requestId"]);
        let invalid = || {
            error(
                "invalid_request",
                "Send plain text with an explicit queue choice and message ID.",
            )
        };
        if m["activeTurnBehavior"] != "queue"
            || !m.as_object().is_some_and(|fields| fields.len() == 6)
        {
            return Ok(invalid());
        }
        let (Some(id), Some(prompt), Some(message)) = (
            m["agentId"].as_str(),
            m["text"].as_str(),
            m["messageId"].as_str(),
        ) else {
            return Ok(invalid());
        };
        let Ok(op) = LinkOperation::queue_prompt(id.into(), prompt.into(), message.into()) else {
            return Ok(invalid());
        };
        let target = json!({"serverId":self.server,"agentId":id,"activeTurnBehavior":"queue"});
        if self
            .actor
            .check(self.host.policy.as_ref(), "hosts.route.queue", &target)
            .is_err()
        {
            return Ok(error(
                "permission_denied",
                "Paired prompt submission is unavailable.",
            ));
        }
        let expected =
            json!({"accepted":true,"agentId":id,"messageId":message,"activeTurnBehavior":"queue"});
        match link.request(op).await {
            Ok(receipt) if receipt == expected => {
                let mut response = expected;
                response["requestId"] = m["requestId"].clone();
                response["error"] = Value::Null;
                Ok(session_frame("send_agent_message_response", response))
            }
            Err(_) if !link.is_closed() => Ok(error(
                "host_operation_failed",
                "The paired host refused the prompt.",
            )),
            _ => Err(Problem(
                "host_outcome_unknown",
                "Queue outcome unknown. Check the paired host before retrying.",
            )),
        }
    }
}

pub(super) fn server_info(server: &str, frame: &Value, queue: bool) -> Outcome<Value> {
    if frame["type"] != "hello"
        || !pairing::valid_id(&frame["clientId"])
        || frame["protocolVersion"]
            .as_i64()
            .is_none_or(|version| version < 1)
        || !matches!(
            frame["clientType"].as_str(),
            Some("cli" | "browser" | "mobile" | "mcp")
        )
        || !frame["auth"].is_null()
        || frame.get("sessionPermissions").is_some()
        || frame["hostLink"] == true
        || frame.get("producer").is_some()
    {
        return Err(BAD_FRAME);
    }
    Ok(session_frame(
        "status",
        json!({
            "status":"server_info","serverId":server,"protocolVersion":1,
            "hostname":"Paired Pilsner host",
            "features":{"nonAgentMessageQueue":queue,"workspaceMultiplicity":true}
        }),
    ))
}
