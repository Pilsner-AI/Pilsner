use super::{
    AcpDialect, LaunchRequest, PermissionListener, Provider, ProviderError, ProviderEvent,
};
use crate::acp_dialects::{ANTIGRAVITY_FAILURE, AntigravityText, HopliteWorkspace};
use crate::acp_selection::Selection;
use crate::background_jobs::{self, CLAUDE_ROSTER, Jobs, OMP_STATUS};
use crate::images::{LocalImages, inline_images, inline_prompt};
use crate::permission::Permissions;
use crate::process::text_input;
use crate::{PROVIDER_USAGE_EVENT, ProviderUsage, TokenUsage, usage};
use crate::{codex_children::Children, codex_instructions};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

type Reply = oneshot::Sender<Result<(), ProviderError>>;
const CODEX_CONFIG_ID: u64 = 5;
const CODEX_CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CODEX_WARNINGS: usize = 64;
const MAX_CODEX_WARNING_BYTES: usize = 4 * 1024;
const MAX_CODEX_COMPACTIONS: usize = 64;
const CLAUDE_INIT_ID: &str = "pilsner-init";
const CLAUDE_MCP_ID: &str = "pilsner-mcp";
const CLAUDE_INIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CLAUDE_PRIVATE_TOOLS: usize = 256;

#[derive(Default)]
pub struct Step {
    pub writes: Vec<Value>,
    pub events: Vec<ProviderEvent>,
    pub terminal: Option<ProviderEvent>,
}

pub struct Session {
    pub(crate) request: LaunchRequest,
    pub(crate) private_mcp: crate::mcp_servers::PrivateMcp,
    local_images: Option<LocalImages>,
    pub(crate) permissions: Permissions,
    session_id: Option<String>,
    turn_id: Option<String>,
    pending: BTreeMap<u64, (Instant, Reply)>,
    next_id: u64,
    has_delta: bool,
    muse: Option<crate::muse::State>,
    saw_done: bool,
    pub(crate) opencode_v2: bool,
    opencode_ended_text: bool,
    latest_usage: Option<ProviderUsage>,
    jobs: Jobs,
    tasks: crate::task_inventory::Inventory,
    pi_last_usage: Option<TokenUsage>,
    opencode_parts: HashSet<String>,
    opencode_cost: Option<f64>,
    opencode_cost_complete: bool,
    acp_selection: Option<Selection>,
    acp_phase: AcpPhase,
    acp_tools: crate::acp_tools::AcpTools,
    hoplite_workspace: HopliteWorkspace,
    antigravity_text: AntigravityText,
    pi_thinking_phase: u8,
    codex_setup: Option<CodexSetup>,
    codex_interrupt_requested: bool,
    codex_interrupt_ack: bool,
    codex_children: Children,
    codex_compactions: Compactions,
    codex_plan: Option<String>,
    codex_background_turn: Option<Value>,
    codex_background_candidate: bool,
    codex_review: Option<crate::PermissionId>,
    codex_review_result: Option<ProviderEvent>,
    codex_warnings: HashSet<String>,
    claude_interactive: bool,
    claude_init: Option<(&'static str, Instant)>,
    claude_private_tools: HashSet<String>,
    claude_question_snapshots: HashSet<String>,
    claude_workflows: crate::claude_workflows::Workflows,
    claude_subagents: crate::claude_subagents::Subagents,
}

enum CodexSetup {
    Initializing,
    ReadingConfig(Instant),
    OpeningThread,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AcpPhase {
    Initializing,
    Opening,
    Selecting,
    Prompting,
    Settled,
}

#[derive(Default)]
struct Compactions {
    pending: Vec<String>,
    seen: HashSet<String>,
    unpaired_notifications: usize,
    unpaired_items: usize,
}

impl Compactions {
    fn emit(status: &str, next: &mut Step) {
        next.events.push(ProviderEvent::Native {
            kind: "codex_context_compaction".into(),
            payload: json!({"status":status}),
        });
    }

    fn item(&mut self, item: &Value, finished: bool, next: &mut Step) {
        let Some(id) = item["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
        else {
            return;
        };
        if !finished {
            if self.seen.len() < MAX_CODEX_COMPACTIONS && self.seen.insert(id.into()) {
                self.pending.push(id.into());
                Self::emit("loading", next);
            }
        } else if let Some(position) = self.pending.iter().position(|pending| pending == id) {
            self.pending.remove(position);
            self.unpaired_items += 1;
            Self::emit("completed", next);
        } else if self.pending.is_empty()
            && self.seen.len() < MAX_CODEX_COMPACTIONS
            && self.seen.insert(id.into())
        {
            if self.unpaired_notifications > 0 {
                self.unpaired_notifications -= 1;
            } else {
                self.unpaired_items += 1;
                Self::emit("completed", next);
            }
        }
    }

    fn notification(&mut self, next: &mut Step) {
        if self.unpaired_items > 0 {
            self.unpaired_items -= 1;
        } else if !self.pending.is_empty() {
            self.pending.remove(0);
            Self::emit("completed", next);
        } else if self.unpaired_notifications < MAX_CODEX_COMPACTIONS {
            self.unpaired_notifications += 1;
            Self::emit("completed", next);
        }
    }

    fn settle(&mut self, next: &mut Step) {
        for _ in self.pending.drain(..) {
            Self::emit("completed", next);
        }
    }
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params})
}

fn failure(message: impl Into<String>) -> ProviderEvent {
    ProviderEvent::Failed {
        message: message.into(),
    }
}

fn str_at<'a>(value: &'a Value, paths: &[&str]) -> Option<&'a str> {
    paths
        .iter()
        .find_map(|path| value.pointer(path).and_then(Value::as_str))
}

fn message(value: &Value, fallback: &str) -> String {
    let mut text = str_at(
        value,
        &[
            "/error/message",
            "/error/data/message",
            "/error",
            "/message",
            "/result",
        ],
    )
    .unwrap_or(fallback)
    .to_owned();
    if text.len() > 2048 {
        text.truncate(text.floor_char_boundary(2048));
    }
    text
}

fn expect_string<'a>(
    value: &'a Value,
    paths: &[&str],
    description: &str,
) -> Result<&'a str, ProviderError> {
    str_at(value, paths)
        .filter(|it| !it.is_empty())
        .ok_or_else(|| ProviderError::Protocol(format!("provider response has no {description}")))
}

impl Session {
    pub(crate) fn has_images(&self) -> bool {
        self.local_images.is_some() || !self.request.images.is_empty()
    }
    pub fn new(
        request: LaunchRequest,
        listener: Option<PermissionListener>,
        local_images: Option<LocalImages>,
    ) -> Self {
        let muse = (request.provider == Provider::Muse).then(crate::muse::State::new);
        let codex_setup = codex_instructions::custom(&request).map(|_| CodexSetup::Initializing);
        let permissions = Permissions::new(listener);
        // Claude's bypass/dontAsk modes are explicitly non-prompting. Keep the
        // native stream for those modes while spawn() omits the prompt tool.
        let claude_non_prompting =
            request.provider == Provider::Claude && claude_non_prompting_args(&request.args);
        let claude_interactive = request.provider == Provider::Claude
            && !claude_non_prompting
            && (permissions.interactive() || request.mcp_servers.is_some());
        Self {
            request,
            private_mcp: Default::default(),
            local_images,
            permissions,
            session_id: None,
            turn_id: None,
            pending: BTreeMap::new(),
            next_id: 10,
            has_delta: false,
            muse,
            saw_done: false,
            opencode_v2: false,
            opencode_ended_text: false,
            latest_usage: None,
            jobs: Jobs::default(),
            tasks: Default::default(),
            pi_last_usage: None,
            opencode_parts: HashSet::new(),
            opencode_cost: None,
            opencode_cost_complete: true,
            acp_selection: None,
            acp_phase: AcpPhase::Initializing,
            acp_tools: Default::default(),
            hoplite_workspace: HopliteWorkspace::default(),
            antigravity_text: AntigravityText::default(),
            pi_thinking_phase: 0,
            codex_setup,
            codex_interrupt_requested: false,
            codex_interrupt_ack: false,
            codex_children: Children::default(),
            codex_compactions: Compactions::default(),
            codex_plan: None,
            codex_background_turn: None,
            codex_background_candidate: false,
            codex_review: None,
            codex_review_result: None,
            codex_warnings: HashSet::new(),
            claude_interactive,
            claude_init: None,
            claude_private_tools: HashSet::new(),
            claude_question_snapshots: HashSet::new(),
            claude_workflows: Default::default(),
            claude_subagents: Default::default(),
        }
    }

    pub fn initial(&mut self) -> Vec<Value> {
        match self.request.provider {
            Provider::Codex => vec![rpc(
                1,
                "initialize",
                json!({
                    "clientInfo":{"name":"pilsner","title":"Pilsner","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi": self.request.codex_plan_mode == Some(true) || self.codex_background_enabled()}
                }),
            )],
            Provider::Acp => vec![rpc(
                1,
                "initialize",
                json!({
                    "protocolVersion":1,
                    "clientCapabilities":{},
                    "clientInfo":{"name":"pilsner","title":"Pilsner","version":env!("CARGO_PKG_VERSION")}
                }),
            )],
            Provider::Claude
                if self.claude_interactive && !claude_non_prompting_args(&self.request.args) =>
            {
                self.claude_init = Some((CLAUDE_INIT_ID, Instant::now() + CLAUDE_INIT_TIMEOUT));
                vec![json!({
                    "type": "control_request",
                    "request_id": CLAUDE_INIT_ID,
                    "request": {"subtype": "initialize"}
                })]
            }
            Provider::Claude => vec![self.claude_user_frame()],
            Provider::Pi | Provider::Omp => vec![json!({"type":"get_state","id":"state"})],
            Provider::OpenCode => vec![],
            Provider::Muse => vec![crate::muse::initial(self.permissions.interactive())],
            Provider::Mock => vec![],
        }
    }

    pub(crate) fn retain_claude(&self) -> bool {
        self.claude_interactive
            && self.request.retain_native_background
            && self.request.mcp_servers.is_none()
            && !self.private_mcp.configured()
            && self.jobs.has_jobs()
    }

    fn codex_background_enabled(&self) -> bool {
        self.request.provider == Provider::Codex
            && self.request.retain_native_background
            && self.request.mcp_servers.is_none()
            && self.request.system_prompt.is_none()
            && self.request.codex_plan_mode != Some(true)
            && !self.private_mcp.configured()
    }

    pub(crate) fn codex_background_thread(&self) -> Option<&str> {
        if self.codex_background_enabled() {
            self.session_id.as_deref()
        } else {
            None
        }
    }

    pub(crate) fn codex_background_candidate(&self) -> bool {
        self.codex_background_candidate
    }

    pub(crate) fn continue_background(
        &mut self,
        prompt: String,
        images: Vec<crate::PromptImage>,
    ) -> Option<Value> {
        if self.retain_claude() {
            self.request.prompt = prompt;
            self.request.images = images;
            self.has_delta = false;
            self.latest_usage = None;
            return Some(self.claude_user_frame());
        }
        if !images.is_empty() || self.codex_background_thread().is_none() {
            return None;
        }
        let mut params = self.codex_background_turn.clone()?;
        params["input"] = text_input(&prompt);
        self.request.prompt = prompt;
        self.request.images.clear();
        self.local_images = None;
        self.has_delta = false;
        self.latest_usage = None;
        self.turn_id = None;
        self.codex_interrupt_ack = false;
        self.codex_interrupt_requested = false;
        self.codex_background_candidate = false;
        self.codex_warnings.clear();
        Some(rpc(3, "turn/start", params))
    }

    pub(crate) fn claude_job_control(&mut self, id: &str) -> Option<Value> {
        if !self.retain_claude() || !self.jobs.has_stoppable_job(id) {
            return None;
        }
        self.next_id += 1;
        Some(claude_control(
            &format!("job-{}", self.next_id),
            "stop_task",
            json!({"task_id":id}),
        ))
    }

    fn claude_user_frame(&self) -> Value {
        json!({
            "type":"user","message":{"role":"user","content":inline_prompt(Provider::Claude,&self.request.prompt,&self.request.images)},
            "parent_tool_use_id":null,"session_id":""
        })
    }

    pub(crate) fn claude_interactive(&self) -> bool {
        self.claude_interactive
    }

    pub(crate) fn claude_init_deadline(&self) -> Option<Instant> {
        self.claude_init.map(|(_, until)| until)
    }

    pub fn one_shot_input(&self) -> bool {
        self.request.provider == Provider::OpenCode
            || (self.request.provider == Provider::Claude && !self.claude_interactive)
    }

    pub fn exit_is_complete(&self) -> bool {
        self.request.provider == Provider::OpenCode && (self.saw_done || self.opencode_ended_text)
    }

    pub(crate) fn opencode_session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(crate) fn codex_config_deadline(&self) -> Option<Instant> {
        match self.codex_setup {
            Some(CodexSetup::ReadingConfig(until)) => Some(until),
            _ => None,
        }
    }

    pub fn control_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|(until, _)| *until).min()
    }

    pub fn expire_controls(&mut self) {
        let now = Instant::now();
        let expired: Vec<u64> = self
            .pending
            .iter()
            .filter_map(|(id, (until, _))| (*until <= now).then_some(*id))
            .collect();
        for id in expired {
            if let Some((_, reply)) = self.pending.remove(&id) {
                let _ = reply.send(Err(ProviderError::Timeout));
            }
        }
    }

    pub(crate) fn muse_deadline(&self) -> Option<Instant> {
        self.muse.as_ref()?.deadline()
    }

    pub(crate) fn take_codex_review_result(&mut self) -> Option<ProviderEvent> {
        self.codex_review_result.take()
    }

    pub(crate) fn permission_delivered(
        &mut self,
        settlement: crate::permission::Settlement,
        reply: Option<Reply>,
    ) -> Result<(), ProviderError> {
        if self.codex_review == Some(settlement.id()) {
            self.codex_review = None;
            self.codex_review_result =
                Some(if settlement.choice() == crate::PermissionChoice::Cancel {
                    ProviderEvent::Cancelled
                } else {
                    ProviderEvent::Completed
                });
        }
        if let Some(muse) = self.muse.as_mut() {
            muse.permission_delivered(settlement, reply)
        } else {
            settlement.delivered();
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
            Ok(())
        }
    }

    pub fn cancel(&mut self) -> Option<Value> {
        match self.request.provider {
            Provider::Codex
                if self.codex_review_result.is_none() && self.codex_review.is_none() =>
            {
                let scope =
                    json!({"threadId":self.session_id.as_ref()?, "turnId":self.turn_id.as_ref()?});
                self.codex_interrupt_requested = true;
                Some(rpc(6, "turn/interrupt", scope))
            }
            Provider::Muse => self.muse.as_mut()?.interrupt(),
            Provider::Acp => Some(notification(
                "session/cancel",
                json!({"sessionId":self.session_id.as_ref()?}),
            )),
            Provider::Pi | Provider::Omp if self.session_id.is_some() => {
                Some(json!({"id":"cancel","type":"abort"}))
            }
            _ => None,
        }
    }

    pub fn steer(&mut self, prompt: String, reply: Reply, wait: Duration) -> Option<Value> {
        let id = self.next_id;
        let frame = match self.request.provider {
            Provider::Codex if self.turn_id.is_some() && self.codex_review.is_none() => Some(rpc(
                id,
                "turn/steer",
                json!({
                    "threadId":self.session_id, "expectedTurnId":self.turn_id, "input":text_input(&prompt)
                }),
            )),
            Provider::Pi | Provider::Omp if self.session_id.is_some() => {
                Some(json!({"id":format!("ctl{id}"),"type":"steer","message":prompt}))
            }
            _ => None,
        };
        if frame.is_some() {
            self.next_id += 1;
            self.pending.insert(id, (Instant::now() + wait, reply));
        } else {
            let _ = reply.send(Err(ProviderError::Unsupported("steering")));
        }
        frame
    }

    fn update_session(&mut self, id: &str, next: &mut Step) {
        if self.session_id.as_deref() != Some(id) {
            self.permissions.clear_codex_items();
            self.session_id = Some(id.to_owned());
            next.events.push(ProviderEvent::SessionStarted {
                session_id: id.into(),
            });
        }
    }

    fn update_codex_turn(&mut self, id: &str) {
        if self.turn_id.as_deref() != Some(id) {
            self.permissions.clear_codex_items();
            self.codex_compactions = Compactions::default();
            self.codex_plan = None;
            self.turn_id = Some(id.to_owned());
        }
    }

    fn text(&mut self, text: &str, next: &mut Step) {
        if !text.is_empty() {
            self.has_delta = true;
            next.events
                .push(ProviderEvent::TextDelta { text: text.into() });
        }
    }

    fn reasoning(text: &str, next: &mut Step) {
        if !text.is_empty() {
            next.events
                .push(ProviderEvent::ReasoningDelta { text: text.into() });
        }
    }

    fn finish_control(&mut self, id: u64, error: Option<String>) {
        if let Some((_, reply)) = self.pending.remove(&id) {
            let _ = reply.send(error.map_or(Ok(()), |err| Err(ProviderError::Protocol(err))));
        }
    }

    pub fn process(&mut self, mut frame: Value) -> Result<Step, ProviderError> {
        let mut next = Step::default();
        let valid = frame.is_object();
        if !valid {
            return Err(ProviderError::Protocol(
                "provider sent a non-object JSON line".into(),
            ));
        }
        // Capability names can also be the owner's literal header values.
        // Read these booleans before redacting data that may leave the adapter.
        let acp_mcp = (self.request.provider == Provider::Acp && frame["id"] == 1).then(|| {
            let capabilities = &frame["result"]["agentCapabilities"]["mcpCapabilities"];
            (capabilities["http"] == true, capabilities["sse"] == true)
        });
        self.private_mcp.redact(&mut frame);
        let native = match self.request.provider {
            Provider::Codex | Provider::Acp => self.jsonrpc(&frame, &mut next, acp_mcp)?,
            Provider::Claude => self.claude(&frame, &mut next)?,
            Provider::Pi | Provider::Omp => self.pi(&frame, &mut next)?,
            Provider::OpenCode => self.opencode(&frame, &mut next),
            Provider::Muse => {
                self.muse.as_mut().expect("Muse launch state").process(
                    &self.request,
                    &frame,
                    &mut self.permissions,
                    &mut next,
                )?;
                None
            }
            Provider::Mock => None,
        };
        if let Some(kind) = native {
            if self.request.provider == Provider::Codex
                && matches!(kind.as_str(), "item/started" | "item/completed")
                && frame["params"]["item"]["type"] == "mcpToolCall"
                && let Some(fields) = frame.as_object_mut()
            {
                fields.remove("pilsnerBundledMcp");
                if self
                    .request
                    .bundled_mcp_server
                    .as_deref()
                    .is_some_and(|server| {
                        fields
                            .get("params")
                            .is_some_and(|p| p["item"]["server"] == server)
                    })
                {
                    fields.insert("pilsnerBundledMcp".into(), json!(true));
                }
            }
            if self.request.provider == Provider::Acp && kind == "session/update" {
                self.acp_tools.observe(&mut frame["params"]["update"]);
            }
            if self.has_images() {
                crate::images::omit_echoed_images(&mut frame);
            }
            next.events.push(ProviderEvent::Native {
                kind,
                payload: frame,
            });
        }
        Ok(next)
    }

    fn emit_usage(&mut self, sample: Option<ProviderUsage>, next: &mut Step) {
        if let Some(sample) = sample
            && self.latest_usage.as_ref() != Some(&sample)
        {
            next.events.push(ProviderEvent::Native {
                kind: PROVIDER_USAGE_EVENT.into(),
                payload: json!(sample),
            });
            self.latest_usage = Some(sample);
        }
    }

    pub fn final_pi_usage(&mut self, stats: &Value) -> Vec<ProviderEvent> {
        let sample = usage::pi(
            self.request.provider,
            self.session_id.as_deref(),
            stats,
            self.pi_last_usage.take(),
        );
        let mut step = Step::default();
        self.emit_usage(sample, &mut step);
        step.events
    }

    fn codex_thread_request(&self, instructions: Option<String>) -> Value {
        let approval = if self.permissions.interactive() {
            "on-request"
        } else {
            "never"
        };
        let mut params = json!({"cwd":self.request.cwd, "approvalPolicy":approval});
        if let Some(servers) = &self.request.mcp_servers {
            params["config"] = json!({"mcp_servers":servers});
        }
        if let Some(model) = &self.request.model {
            params["model"] = json!(model);
        }
        crate::codex_controls::add_service_tier(&mut params, &self.request);
        crate::native_approval::codex_thread(&self.request, &mut params);
        if let Some(instructions) = instructions {
            params["developerInstructions"] = Value::String(instructions);
        }
        let method = if let Some(id) = &self.request.session_id {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            "thread/start"
        };
        rpc(2, method, params)
    }

    fn codex_warning(&mut self, params: &Value, next: &mut Step) {
        let matches_id = |id: &Value, expected: Option<&str>| {
            id.as_str()
                .is_some_and(|id| !id.is_empty() && Some(id) == expected)
        };
        // Both Paseo pins treat an absent or null thread ID as an unscoped warning.
        if params
            .get("threadId")
            .filter(|id| !id.is_null())
            .is_some_and(|id| !matches_id(id, self.session_id.as_deref()))
            || params
                .get("turnId")
                .is_some_and(|id| !matches_id(id, self.turn_id.as_deref()))
        {
            return;
        }
        let Some(message) = params
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| {
                message.len() <= MAX_CODEX_WARNING_BYTES && !message.trim().is_empty()
            })
        else {
            return;
        };
        // Stop at the cap rather than evicting messages that could repeat on later turns.
        if self.codex_warnings.len() < MAX_CODEX_WARNINGS && !self.codex_warnings.contains(message)
        {
            self.codex_warnings.insert(message.into());
            next.events.push(ProviderEvent::Warning {
                message: message.into(),
            });
        }
    }

    fn jsonrpc(
        &mut self,
        frame: &Value,
        next: &mut Step,
        acp_mcp: Option<(bool, bool)>,
    ) -> Result<Option<String>, ProviderError> {
        let codex = self.request.provider == Provider::Codex;
        let private_setup = codex_instructions::custom(&self.request);
        if let Some(method) = frame.get("method").and_then(Value::as_str) {
            let p = frame.get("params").unwrap_or(&Value::Null);
            if let Some(id) = frame.get("id") {
                let current = if codex {
                    self.session_id
                        .as_deref()
                        .is_some_and(|s| str_at(p, &["/threadId"]) == Some(s))
                        && str_at(p, &["/turnId"])
                            .is_none_or(|t| self.turn_id.as_deref() == Some(t))
                } else {
                    self.session_id
                        .as_deref()
                        .is_some_and(|s| str_at(p, &["/sessionId"]) == Some(s))
                };
                if let Some(reply) =
                    self.permissions
                        .request(self.request.provider, method, id, p, current)
                {
                    next.writes.push(reply);
                }
                // Do not copy raw approval arguments into the timeline.
                return Ok(None);
            }
            if codex {
                if private_setup.is_some()
                    && (self.codex_setup.is_some()
                        || method.starts_with("config/")
                        || matches!(method, "configWarning" | "error" | "warning"))
                {
                    return Ok(None);
                }
                if method == "warning" {
                    self.codex_warning(p, next);
                    return Ok(None);
                }
                if self.session_id.as_deref().is_none_or(|root| {
                    self.codex_children.route(
                        root,
                        self.turn_id.as_deref(),
                        method,
                        p,
                        &mut next.events,
                    )
                }) {
                    if matches!(method, "item/started" | "item/completed")
                        && let (Some(root), Some(call)) =
                            (self.session_id.as_deref(), p["item"]["id"].as_str())
                        && p["threadId"] == root
                        && self
                            .turn_id
                            .as_deref()
                            .is_some_and(|turn| p["turnId"] == turn)
                        && p["item"]
                            .get("senderThreadId")
                            .is_none_or(|sender| sender == root)
                        && self.codex_children.owns_call(root, call)
                        && matches!(
                            p["item"]["type"].as_str(),
                            Some(
                                "collabAgentToolCall"
                                    | "collab_agent_tool_call"
                                    | "subAgentActivity"
                                    | "sub_agent_activity"
                            )
                        )
                    {
                        let status = if p["item"]["kind"] == "interrupted" {
                            "canceled"
                        } else if method == "item/started" || p["item"]["kind"] == "started" {
                            "running"
                        } else {
                            p["item"]["status"].as_str().unwrap_or("completed")
                        };
                        next.events.push(ProviderEvent::Native {
                            kind: "codex_sub_agent".into(),
                            payload: json!({"callId":call,"status":status}),
                        });
                    }
                    return Ok(None);
                }
                if matches!(
                    method,
                    "item/started" | "item/completed" | "turn/plan/updated"
                ) && p
                    .get("turnId")
                    .is_some_and(|turn| turn.as_str() != self.turn_id.as_deref())
                {
                    return Ok(None);
                }
                if matches!(method, "item/started" | "item/completed")
                    && self
                        .session_id
                        .as_deref()
                        .is_some_and(|thread| str_at(p, &["/threadId"]) == Some(thread))
                    && self
                        .turn_id
                        .as_deref()
                        .is_some_and(|turn| str_at(p, &["/turnId"]) == Some(turn))
                {
                    self.permissions.observe_codex_item(method, &p["item"]);
                    if self.codex_background_enabled()
                        && method == "item/started"
                        && p["item"]["type"] == "commandExecution"
                        && p["item"]["source"] == "unifiedExecStartup"
                    {
                        self.codex_background_candidate = true;
                    }
                }
                match method {
                    "item/started" | "item/completed"
                        if matches!(
                            str_at(p, &["/item/type"]),
                            Some("contextCompaction" | "context_compaction")
                        ) =>
                    {
                        if self
                            .turn_id
                            .as_deref()
                            .is_some_and(|turn| p["turnId"] == turn)
                        {
                            self.codex_compactions.item(
                                &p["item"],
                                method == "item/completed",
                                next,
                            );
                        }
                        return Ok(None);
                    }
                    "thread/compacted" => {
                        if self.turn_id.as_deref().is_some_and(|turn| {
                            p.get("turnId").is_none_or(|id| id.is_null() || id == turn)
                        }) {
                            self.codex_compactions.notification(next);
                        }
                        return Ok(None);
                    }
                    "thread/tokenUsage/updated" => {
                        let sample = self
                            .session_id
                            .as_deref()
                            .and_then(|id| usage::codex(p, id, self.turn_id.as_deref()));
                        self.emit_usage(sample, next);
                    }
                    "turn/started" => {
                        if let Some(id) = str_at(p, &["/turn/id"]) {
                            self.update_codex_turn(id);
                        }
                    }
                    "item/agentMessage/delta" => {
                        if let Some(delta) = str_at(p, &["/delta"]) {
                            self.text(delta, next);
                        }
                        return Ok(None);
                    }
                    "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                        if let Some(delta) = str_at(p, &["/delta"]) {
                            Self::reasoning(delta, next);
                        }
                        return Ok(None);
                    }
                    "item/plan/delta" => return Ok(None),
                    "item/started" if p["item"]["type"] == "plan" => return Ok(None),
                    "item/completed" if p["item"]["type"] == "plan" => {
                        if self.request.codex_plan_mode == Some(true)
                            && self.codex_review.is_none()
                            && self
                                .session_id
                                .as_deref()
                                .is_some_and(|id| p["threadId"] == id)
                            && self.turn_id.as_deref().is_some_and(|id| p["turnId"] == id)
                            && p["item"]["id"].as_str().is_some_and(|id| {
                                crate::permission::valid_text(id, 512)
                                    && !id.chars().any(char::is_control)
                            })
                            && let Some(text) = str_at(p, &["/item/text"])
                                .filter(|text| crate::permission::valid_text(text, 32 * 1024))
                        {
                            self.codex_plan = Some(text.to_owned());
                        }
                        return Ok(None);
                    }
                    "item/completed"
                        if str_at(p, &["/item/type"]) == Some("agentMessage")
                            && !self.has_delta =>
                    {
                        if let Some(text) = str_at(p, &["/item/text"]) {
                            self.text(text, next);
                        }
                    }
                    "turn/completed" => {
                        if self.codex_review.is_some() {
                            return Ok(None);
                        }
                        if str_at(p, &["/turn/id"]).is_some_and(|id| {
                            self.turn_id.as_deref().is_some_and(|turn| turn != id)
                        }) {
                            return Ok(None);
                        }
                        self.permissions.clear_codex_items();
                        self.codex_compactions.settle(next);
                        if let Some(plan) = self.codex_plan.take()
                            && p["turn"]["status"] == "completed"
                            && !self.codex_interrupt_requested
                            && self
                                .session_id
                                .as_deref()
                                .is_some_and(|id| p["threadId"] == id)
                            && self
                                .turn_id
                                .as_deref()
                                .is_some_and(|id| p["turn"]["id"] == id)
                        {
                            self.codex_review = self.permissions.offer_codex_plan(plan);
                            if self.codex_review.is_some() {
                                return Ok(None);
                            }
                        }
                        next.terminal = Some(match str_at(p, &["/turn/status"]) {
                            Some("completed") => ProviderEvent::Completed,
                            Some("interrupted") | Some("cancelled") | Some("canceled") => {
                                if self.codex_interrupt_ack
                                    && self
                                        .session_id
                                        .as_deref()
                                        .is_some_and(|id| str_at(p, &["/threadId"]) == Some(id))
                                    && self
                                        .turn_id
                                        .as_deref()
                                        .is_some_and(|id| str_at(p, &["/turn/id"]) == Some(id))
                                {
                                    next.events.push(ProviderEvent::Native {
                                        kind: crate::PROVIDER_CONFIRMED_INTERRUPT.into(),
                                        payload: Value::Null,
                                    });
                                }
                                ProviderEvent::Cancelled
                            }
                            _ if private_setup.is_some() => {
                                // Keep the completion status without publishing a raw error payload.
                                next.terminal = Some(failure("Codex turn did not complete"));
                                return Ok(None);
                            }
                            _ => failure(message(&p["turn"], "Codex turn did not complete")),
                        });
                        return Ok(None);
                    }
                    _ => {}
                }
            } else if method == "_hoplite/run_phase"
                && self.request.acp_dialect == AcpDialect::Hoplite
            {
                if self.acp_phase == AcpPhase::Prompting
                    && let Some(session) = self.session_id.as_deref()
                    && let Some(event) = self.hoplite_workspace.phase(p, session)
                {
                    next.events.push(event);
                }
                return Ok(None);
            } else if method == "session/update" {
                let prompting = self.acp_phase == AcpPhase::Prompting;
                if self.acp_phase == AcpPhase::Settled
                    || !self
                        .session_id
                        .as_deref()
                        .is_some_and(|session| p["sessionId"] == session)
                {
                    return Ok(None);
                }
                let update = &p["update"];
                if update["sessionUpdate"] == "usage_update" {
                    if prompting && let Some(session) = self.session_id.as_deref() {
                        let sample = usage::acp(update, session, self.latest_usage.as_ref());
                        self.emit_usage(sample, next);
                    }
                    return Ok(None);
                }
                // Load replay is legal, but the daemon owns the stored transcript.
                // Allow scoped setup metadata without appending turn activity.
                if matches!(
                    update["sessionUpdate"].as_str(),
                    Some(
                        "tool_call"
                            | "tool_call_update"
                            | "plan"
                            | "agent_message_chunk"
                            | "agent_thought_chunk"
                            | "user_message_chunk"
                    )
                ) && !prompting
                {
                    return Ok(None);
                }
                if let Some(text) = str_at(update, &["/content/text"]) {
                    match str_at(update, &["/sessionUpdate"]) {
                        Some("agent_message_chunk") => {
                            if self.request.acp_dialect == AcpDialect::Antigravity {
                                let ready = self.antigravity_text.push(text);
                                self.text(&ready, next);
                            } else {
                                self.text(text, next);
                            }
                            return Ok(None);
                        }
                        Some("agent_thought_chunk") => {
                            Self::reasoning(text, next);
                            return Ok(None);
                        }
                        _ => {}
                    }
                }
            }
            return Ok(Some(method.into()));
        }
        let Some(id) = frame.get("id").and_then(Value::as_u64) else {
            return Ok(None);
        };
        let error = frame.get("error").is_some_and(|value| !value.is_null());
        if let Some(extra) = private_setup {
            let expected = match self.codex_setup {
                Some(CodexSetup::Initializing) => Some(1),
                Some(CodexSetup::ReadingConfig(_)) => Some(CODEX_CONFIG_ID),
                Some(CodexSetup::OpeningThread) => Some(2),
                None => None,
            };
            if expected.is_some_and(|expected| expected != id)
                || (expected.is_none() && matches!(id, 1 | 2 | CODEX_CONFIG_ID))
            {
                return Ok(None);
            }
            if id == CODEX_CONFIG_ID {
                let instructions = (!error)
                    .then(|| codex_instructions::resolved(extra, &frame["result"]))
                    .flatten()
                    .ok_or_else(|| {
                        ProviderError::Protocol(codex_instructions::CONFIG_FAILED.into())
                    })?;
                self.codex_setup = Some(CodexSetup::OpeningThread);
                next.writes
                    .push(self.codex_thread_request(Some(instructions)));
                return Ok(None);
            }
        }
        if !codex {
            if let Some(selection) = self.acp_selection.as_mut()
                && selection.expects(id)
            {
                if error
                    && id < 10
                    && !matches!(
                        self.request.acp_dialect,
                        AcpDialect::Goose | AcpDialect::Hermes
                    )
                {
                    return Err(ProviderError::Protocol(message(frame, "request rejected")));
                }
                selection.accept(id, &frame["result"], error)?;
                self.advance_acp_selection(next)?;
                return Ok(None);
            }
            if !matches!(
                (id, self.acp_phase),
                (1, AcpPhase::Initializing) | (2, AcpPhase::Opening) | (4, AcpPhase::Prompting)
            ) {
                return Ok(None);
            }
        }
        if id >= 10 {
            self.finish_control(
                id,
                frame.get("error").map(|_| {
                    if private_setup.is_some() {
                        "steering rejected".into()
                    } else {
                        message(frame, "steering rejected")
                    }
                }),
            );
            return Ok(None);
        }
        if error {
            if private_setup.is_some() {
                return if id == 6 {
                    Ok(None)
                } else {
                    Err(ProviderError::Protocol(
                        match id {
                            1 => "Codex could not initialize",
                            2 => "Codex rejected the thread request with custom instructions",
                            _ => "Codex rejected the request",
                        }
                        .into(),
                    ))
                };
            }
            if id == 6 {
                return Ok(Some("interrupt_rejected".into()));
            }
            if id == 2 && self.private_mcp.configured() {
                return Err(ProviderError::Protocol(
                    "provider rejected session startup; check the MCP server settings and endpoint"
                        .into(),
                ));
            }
            return Err(ProviderError::Protocol(message(frame, "request rejected")));
        }
        let r = &frame["result"];
        match id {
            1 if codex => {
                next.writes.push(notification("initialized", json!({})));
                if private_setup.is_some() {
                    self.codex_setup = Some(CodexSetup::ReadingConfig(
                        Instant::now() + CODEX_CONFIG_TIMEOUT,
                    ));
                    next.writes.push(rpc(
                        CODEX_CONFIG_ID,
                        "config/read",
                        codex_instructions::config_params(&self.request),
                    ));
                } else {
                    next.writes.push(self.codex_thread_request(None));
                }
            }
            1 => {
                if !self.request.images.is_empty()
                    && r.pointer("/agentCapabilities/promptCapabilities/image")
                        .and_then(Value::as_bool)
                        != Some(true)
                {
                    return Err(ProviderError::Unsupported("ACP image prompts"));
                }
                let mcp_servers = self
                    .request
                    .mcp_servers
                    .as_ref()
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                crate::mcp_servers::check_acp(mcp_servers, acp_mcp.unwrap_or_default())?;
                let mut params = json!({"cwd":self.request.cwd, "mcpServers":mcp_servers});
                let method = if let Some(id) = &self.request.session_id {
                    params["sessionId"] = json!(id);
                    let capabilities = &r["agentCapabilities"];
                    // Paseo 0.21.3's ACP adapter prefers load over the resume extension.
                    if capabilities["loadSession"].as_bool() == Some(true) {
                        "session/load"
                    } else if capabilities["sessionCapabilities"]["resume"].is_object() {
                        "session/resume"
                    } else {
                        return Err(ProviderError::Unsupported("ACP session resume"));
                    }
                } else {
                    "session/new"
                };
                self.acp_phase = AcpPhase::Opening;
                next.writes.push(rpc(2, method, params));
            }
            2 if codex => {
                let thread = expect_string(r, &["/thread/id"], "thread id")?;
                if self
                    .request
                    .session_id
                    .as_deref()
                    .is_some_and(|expected| expected != thread)
                {
                    return Err(ProviderError::Protocol(
                        "Codex returned a different thread ID".into(),
                    ));
                }
                let input = self.local_images.as_ref().map_or_else(
                    || text_input(&self.request.prompt),
                    |images| images.input(&self.request.prompt),
                );
                let mut params = json!({"threadId":thread,"input":input});
                if let Some(model) = &self.request.model {
                    params["model"] = json!(model);
                }
                if let Some(effort) = &self.request.thinking_option_id {
                    params["effort"] = json!(effort);
                }
                crate::codex_controls::add_turn_controls(&mut params, &self.request, r)?;
                crate::native_approval::codex_turn(&self.request, &mut params);
                if self.codex_background_enabled() {
                    let mut continuation = params.clone();
                    continuation
                        .as_object_mut()
                        .expect("turn params")
                        .remove("input");
                    self.codex_background_turn = Some(continuation);
                }
                if let Some(schema) = self.request.output_schema.take() {
                    params["outputSchema"] = schema;
                }
                self.codex_setup = None;
                self.update_session(thread, next);
                next.writes.push(rpc(3, "turn/start", params));
            }
            2 => {
                if !r.is_object() {
                    return Err(ProviderError::Protocol(
                        "ACP session open returned an invalid result".into(),
                    ));
                }
                // Load and resume may acknowledge the session without echoing its ID.
                let id = match r.get("sessionId") {
                    Some(value) => value.as_str(),
                    None => self.request.session_id.as_deref(),
                }
                .ok_or_else(|| ProviderError::Protocol("ACP response has no session id".into()))?
                .to_owned();
                if id.is_empty()
                    || self
                        .request
                        .session_id
                        .as_deref()
                        .is_some_and(|expected| expected != id)
                {
                    return Err(ProviderError::Protocol(
                        "ACP returned a different session ID".into(),
                    ));
                }
                self.update_session(&id, next);
                self.acp_phase = AcpPhase::Selecting;
                self.acp_selection = Some(Selection::new(r));
                self.advance_acp_selection(next)?;
            }
            6 if codex && self.codex_interrupt_requested && r.is_object() => {
                self.codex_interrupt_ack = true
            }
            3 if codex => {
                if let Some(id) = str_at(r, &["/turn/id"]) {
                    self.update_codex_turn(id);
                }
            }
            4 if !codex => {
                self.acp_phase = AcpPhase::Settled;
                let stop = str_at(r, &["/stopReason"]);
                if self.request.acp_dialect == AcpDialect::Antigravity {
                    let (tail, executor_failed) = self.antigravity_text.finish();
                    self.text(&tail, next);
                    if executor_failed && stop == Some("end_turn") {
                        next.terminal = Some(failure(ANTIGRAVITY_FAILURE));
                        return Ok(None);
                    }
                }
                next.terminal = Some(match stop {
                    Some("cancelled") | Some("canceled") => ProviderEvent::Cancelled,
                    Some("end_turn")
                    | Some("max_tokens")
                    | Some("max_turn_requests")
                    | Some("stop_sequence") => ProviderEvent::Completed,
                    Some("refusal") => failure("ACP provider refused the prompt"),
                    _ => failure("ACP prompt returned no recognized stop reason"),
                });
            }
            _ => {}
        }
        Ok(None)
    }

    fn acp_prompt(&mut self, next: &mut Step) {
        self.acp_phase = AcpPhase::Prompting;
        next.writes.push(rpc(
            4,
            "session/prompt",
            json!({
                "sessionId":self.session_id,"prompt":inline_prompt(Provider::Acp,&self.request.prompt,&self.request.images)
            }),
        ));
    }

    fn advance_acp_selection(&mut self, next: &mut Step) -> Result<(), ProviderError> {
        let selection = self.acp_selection.as_mut().expect("starting ACP selection");
        let session = self.session_id.as_deref().expect("ACP session started");
        if let Some((id, method, params)) = selection.next(&self.request, session)? {
            next.writes.push(rpc(id, method, params));
        } else {
            self.acp_selection = None;
            self.acp_prompt(next);
        }
        Ok(())
    }

    fn claude_assistant_text(&mut self, frame: &Value, next: &mut Step) {
        if !self.has_delta
            && let Some(content) = frame.pointer("/message/content").and_then(Value::as_array)
        {
            for item in content {
                if item["type"] == "text"
                    && let Some(text) = item["text"].as_str()
                {
                    self.text(text, next);
                }
            }
        }
    }

    fn claude_private_echo(
        &mut self,
        frame: &Value,
        kind: &str,
        next: &mut Step,
    ) -> Result<bool, ProviderError> {
        let plans = crate::claude_workflows::config_dir(&self.request).map(|dir| dir.join("plans"));
        let trigger = self
            .request
            .mcp_servers
            .as_ref()
            .is_some_and(|servers| servers.get("pilsner_hub_trigger").is_some());
        let private = |item: &Value| {
            item["type"] == "tool_use"
                && match item["name"].as_str() {
                    Some("AskUserQuestion" | "ExitPlanMode") => true,
                    Some(name) if trigger && name.starts_with("mcp__pilsner_hub_trigger__") => true,
                    Some("Write" | "Edit" | "Read") => plans.as_ref().is_some_and(|plans| {
                        item["input"]["file_path"]
                            .as_str()
                            .is_some_and(|path| std::path::Path::new(path).starts_with(plans))
                    }),
                    _ => false,
                }
        };
        let block = &frame["event"]["content_block"];
        let content = frame.pointer("/message/content").and_then(Value::as_array);
        let mut saw_private = false;
        for item in std::iter::once(block).chain(content.into_iter().flatten()) {
            if private(item) {
                saw_private = true;
                let id = item["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 512)
                    .ok_or_else(|| {
                        ProviderError::Protocol("invalid Claude question tool ID".into())
                    })?;
                self.claude_remember_question(id)?;
            }
        }
        if saw_private {
            // Only top-level narration before the question is public. A child
            // echo or a replayed snapshot must never append a second copy.
            let expected = self
                .session_id
                .as_deref()
                .or(self.request.session_id.as_deref());
            if kind == "assistant"
                && frame["parent_tool_use_id"].is_null()
                && expected.is_some()
                && frame["session_id"].as_str() == expected
                && let Some(items) = content
                && let Some(index) = items.iter().position(private)
                && let Some(id) = items[index]["id"].as_str()
                && self.claude_question_snapshots.insert(id.to_owned())
            {
                if !self.has_delta {
                    for item in &items[..index] {
                        if item["type"] == "text"
                            && let Some(text) = item["text"].as_str()
                        {
                            self.text(text, next);
                        }
                    }
                }
                // The response after the question is a new assistant message.
                self.has_delta = false;
            }
            return Ok(true);
        }
        if kind == "stream_event" && frame["event"]["delta"]["type"] == "input_json_delta" {
            // The complete non-private tool input is carried by the assistant block.
            return Ok(true);
        }
        for item in std::iter::once(block).chain(content.into_iter().flatten()) {
            if item["type"] == "tool_result"
                && item["tool_use_id"]
                    .as_str()
                    .is_some_and(|id| self.claude_private_tools.contains(id))
            {
                return Ok(true);
            }
        }
        Ok(frame["parent_tool_use_id"]
            .as_str()
            .is_some_and(|id| self.claude_private_tools.contains(id)))
    }

    fn claude_remember_question(&mut self, id: &str) -> Result<(), ProviderError> {
        if self.claude_private_tools.contains(id) {
            return Ok(());
        }
        if self.claude_private_tools.len() >= MAX_CLAUDE_PRIVATE_TOOLS {
            return Err(ProviderError::Protocol(
                "too many Claude question tool IDs".into(),
            ));
        }
        self.claude_private_tools.insert(id.into());
        Ok(())
    }

    fn claude(&mut self, frame: &Value, next: &mut Step) -> Result<Option<String>, ProviderError> {
        let kind = str_at(frame, &["/type"]).unwrap_or("unknown");
        match kind {
            "control_response" => {
                if let Some((id, _)) = self.claude_init
                    && frame["response"]["request_id"] == id
                {
                    if frame["response"]["subtype"] != "success" {
                        return Err(ProviderError::Protocol(
                            "Claude Code refused stream initialization".into(),
                        ));
                    }
                    if let Some(servers) = &self.request.mcp_servers {
                        if id == CLAUDE_INIT_ID {
                            self.claude_init =
                                Some((CLAUDE_MCP_ID, Instant::now() + Duration::from_secs(30)));
                            next.writes.push(json!({
                                "type":"control_request","request_id":CLAUDE_MCP_ID,
                                "request":{"subtype":"mcp_set_servers","servers":servers}
                            }));
                            return Ok(None);
                        }
                        // Claude can report success and still include per-server connection errors.
                        let result = &frame["response"]["response"];
                        let added = result["added"].as_array();
                        if !result["errors"]
                            .as_object()
                            .is_some_and(|errors| errors.is_empty())
                            || !result["removed"].as_array().is_some_and(Vec::is_empty)
                            || !servers.as_object().is_some_and(|wanted| {
                                added.is_some_and(|names| {
                                    names.len() == wanted.len()
                                        && wanted.keys().all(|key| names.iter().any(|v| v == key))
                                })
                            })
                        {
                            return Err(ProviderError::Protocol(
                                "Claude Code could not activate all MCP servers; check the MCP server settings and endpoint".into(),
                            ));
                        }
                        self.permissions.claude_servers_ready(servers);
                    }
                    self.claude_init = None;
                    next.writes.push(self.claude_user_frame());
                }
                return Ok(None);
            }
            "control_request" | "control_cancel_request" => {
                if self.claude_interactive {
                    if kind == "control_request"
                        && frame["request"]["subtype"] == "can_use_tool"
                        && frame["request"]["tool_name"] == "AskUserQuestion"
                        && let Some(id) = frame["request"]["tool_use_id"]
                            .as_str()
                            .filter(|id| !id.is_empty() && id.len() <= 512)
                    {
                        self.claude_remember_question(id)?;
                    }
                    if let Some(response) = self.permissions.claude_control(frame)? {
                        next.writes.push(response);
                    }
                }
                return Ok(None);
            }
            kind if kind.starts_with("control_") => return Ok(None),
            "result" if self.claude_init.is_some() => {
                return Err(ProviderError::Protocol(
                    "Claude Code ended before stream initialization".into(),
                ));
            }
            _ => {}
        }
        if self.claude_interactive && self.claude_private_echo(frame, kind, next)? {
            return Ok(None);
        }

        let matched = background_jobs::matches_session(
            frame,
            "session_id",
            self.session_id
                .as_deref()
                .or(self.request.session_id.as_deref()),
        );
        if let Some(root) = self
            .session_id
            .as_deref()
            .or(self.request.session_id.as_deref())
            && self
                .claude_workflows
                .route(root, frame, &self.request, &mut next.events)
        {
            if matched && kind == "assistant" && frame["parent_tool_use_id"].is_null() {
                self.claude_assistant_text(frame, next);
            }
            return Ok(None);
        }
        if let Some(root) = self
            .session_id
            .as_deref()
            .or(self.request.session_id.as_deref())
            && self
                .claude_subagents
                .route(root, frame, &self.request, &mut next.events)
        {
            if matched && kind == "assistant" && frame["parent_tool_use_id"].is_null() {
                self.claude_assistant_text(frame, next);
            }
            return Ok(None);
        }
        if frame["subtype"] == CLAUDE_ROSTER {
            if kind == "system"
                && matched
                && let Some(items) = self.jobs.claude_roster(frame)
            {
                next.events.push(ProviderEvent::BackgroundWork { items });
            }
            return Ok(None);
        }
        let job_metadata = background_jobs::claude_job_metadata(frame);
        if !matched && job_metadata {
            return Ok(None);
        }
        if matched && let Some(tasks) = self.tasks.claude(frame) {
            next.events.push(tasks);
        }
        if matched && let Some(items) = self.jobs.claude_metadata(frame) {
            next.events.push(ProviderEvent::BackgroundWork { items });
        }
        if !job_metadata && let Some(id) = str_at(frame, &["/session_id"]) {
            self.update_session(id, next);
        }
        match kind {
            "stream_event" => match str_at(frame, &["/event/delta/type"]) {
                Some("text_delta") => {
                    if let Some(delta) = str_at(frame, &["/event/delta/text"]) {
                        self.text(delta, next);
                    }
                    return Ok(None);
                }
                Some("thinking_delta") => {
                    if let Some(delta) = str_at(frame, &["/event/delta/thinking"]) {
                        Self::reasoning(delta, next);
                    }
                    return Ok(None);
                }
                _ => {}
            },
            "assistant" => self.claude_assistant_text(frame, next),
            "result" => {
                let sample = usage::claude(
                    frame,
                    self.session_id.as_deref(),
                    self.request.model.as_deref(),
                );
                self.emit_usage(sample, next);
                let success = frame.get("is_error").and_then(Value::as_bool) != Some(true)
                    && str_at(frame, &["/subtype"]) == Some("success");
                if success
                    && !self.has_delta
                    && let Some(text) = str_at(frame, &["/result"])
                {
                    self.text(text, next);
                }
                next.terminal = Some(if success {
                    ProviderEvent::Completed
                } else {
                    let detail = if self.claude_interactive {
                        "Claude Code failed".into()
                    } else {
                        str_at(frame, &["/errors/0"])
                            .map(str::to_owned)
                            .unwrap_or_else(|| message(frame, "Claude Code failed"))
                    };
                    failure(detail)
                });
            }
            _ => {}
        }
        // Monitor bindings and task IDs are private to the current process.
        // Assistant text above still belongs to the conversation.
        // A result may include raw permission denials and echoed tool input.
        if kind == "system" && frame["subtype"] == "init" && self.private_mcp.configured() {
            // Includes dynamic MCP server names, the full tool list and connection state.
            return Ok(None);
        }
        Ok((!job_metadata && !(self.claude_interactive && kind == "result")).then(|| kind.into()))
    }

    fn pi(&mut self, frame: &Value, next: &mut Step) -> Result<Option<String>, ProviderError> {
        let kind = str_at(frame, &["/type"]).unwrap_or("unknown");
        if frame["statusKey"] == OMP_STATUS {
            let expected = self
                .session_id
                .as_deref()
                .or(self.request.session_id.as_deref());
            if self.request.provider == Provider::Omp
                && kind == "extension_ui_request"
                && frame["method"] == "setStatus"
                && frame["id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && id.len() <= 128)
                && background_jobs::matches_session(frame, "sessionId", expected)
                && background_jobs::matches_session(frame, "session_id", expected)
                && let Some(items) = self.jobs.omp_roster(frame)
            {
                next.events.push(ProviderEvent::BackgroundWork { items });
            }
            return Ok(None);
        }
        match kind {
            "response" => {
                let id = str_at(frame, &["/id"]).unwrap_or("");
                let command = str_at(frame, &["/command"]).unwrap_or("");
                let ok = frame.get("success").and_then(Value::as_bool) == Some(true);
                if let Some(control) = id.strip_prefix("ctl").and_then(|id| id.parse().ok()) {
                    if command != "steer" {
                        return Ok(None);
                    }
                    self.finish_control(
                        control,
                        (!ok).then(|| message(frame, "steering rejected")),
                    );
                } else if id == "thinking-set" && self.pi_thinking_phase == 1 {
                    if !ok || command != "set_thinking_level" {
                        return Err(ProviderError::Protocol(message(
                            frame,
                            "Pi/OMP rejected its thinking option",
                        )));
                    }
                    self.pi_thinking_phase = 2;
                    next.writes
                        .push(json!({"type":"get_state","id":"thinking-verify"}));
                } else if id == "thinking-verify" && self.pi_thinking_phase == 2 {
                    if !ok
                        || command != "get_state"
                        || str_at(frame, &["/data/thinkingLevel"])
                            != self.request.thinking_option_id.as_deref()
                    {
                        return Err(ProviderError::Protocol(
                            "Pi/OMP did not apply the requested thinking option".into(),
                        ));
                    }
                    self.pi_thinking_phase = 3;
                    self.pi_prompt(next);
                } else if matches!(id, "state" | "prompt") {
                    if !ok {
                        return Err(ProviderError::Protocol(message(
                            frame,
                            "Pi/OMP request rejected",
                        )));
                    }
                    if id == "state" && command == "get_state" && self.pi_thinking_phase == 0 {
                        if let Some(id) = str_at(frame, &["/data/sessionFile", "/data/sessionId"]) {
                            self.update_session(id, next);
                        }
                        if let Some(level) = &self.request.thinking_option_id
                            && str_at(frame, &["/data/thinkingLevel"]) != Some(level)
                        {
                            self.pi_thinking_phase = 1;
                            next.writes.push(json!({"type":"set_thinking_level","id":"thinking-set","level":level}));
                        } else {
                            self.pi_thinking_phase = 3;
                            self.pi_prompt(next);
                        }
                    }
                }
                return Ok(None);
            }
            "message_update" => {
                let update = &frame["assistantMessageEvent"];
                match str_at(update, &["/type"]) {
                    Some("text_delta") => {
                        if let Some(delta) = str_at(update, &["/delta"]) {
                            self.text(delta, next);
                        }
                        return Ok(None);
                    }
                    Some("thinking_delta") => {
                        if let Some(delta) = str_at(update, &["/delta"]) {
                            Self::reasoning(delta, next);
                        }
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            "extension_ui_request" => {
                if let Some(id) = frame.get("id") {
                    next.writes
                        .push(json!({"type":"extension_ui_response","id":id,"cancelled":true}));
                }
            }
            "agent_end" => {
                let last_model_message =
                    frame
                        .get("messages")
                        .and_then(Value::as_array)
                        .and_then(|messages| {
                            messages
                                .iter()
                                .rev()
                                .find(|item| str_at(item, &["/role"]) == Some("assistant"))
                        });
                self.pi_last_usage =
                    last_model_message.and_then(|item| usage::pi_tokens(&item["usage"]));
                next.terminal = Some(
                    match last_model_message.and_then(|item| str_at(item, &["/stopReason"])) {
                        Some("aborted") => ProviderEvent::Cancelled,
                        Some("error") => failure(
                            last_model_message
                                .and_then(|item| str_at(item, &["/errorMessage"]))
                                .unwrap_or("Pi/OMP turn failed"),
                        ),
                        _ => ProviderEvent::Completed,
                    },
                );
            }
            _ => {}
        }
        Ok(Some(kind.into()))
    }

    fn opencode(&mut self, frame: &Value, next: &mut Step) -> Option<String> {
        let kind = str_at(frame, &["/type"]).unwrap_or("unknown");
        if self.opencode_v2 {
            let envelope = frame["sessionID"].as_str();
            let part = frame["part"]["sessionID"].as_str();
            let part_event = matches!(
                kind,
                "step_start" | "step_finish" | "text" | "reasoning" | "tool_use"
            );
            if !envelope.is_some_and(crate::opencode::session_id)
                || self
                    .session_id
                    .as_deref()
                    .is_some_and(|id| envelope != Some(id))
                || (part_event && part != envelope)
                || part.is_some_and(|id| envelope != Some(id))
            {
                // Returning a kind would forward the rejected frame as a raw native event.
                return None;
            }
            if matches!(
                kind,
                "step_start" | "text" | "reasoning" | "tool_use" | "background_wait"
            ) {
                self.saw_done = false;
                self.opencode_ended_text = false;
            }
            self.update_session(envelope.expect("validated session ID"), next);
        } else if let Some(id) = str_at(frame, &["/sessionID", "/sessionId", "/part/sessionID"]) {
            if self
                .session_id
                .as_deref()
                .is_some_and(|existing| existing != id)
            {
                return Some(kind.into());
            }
            self.update_session(id, next);
        }
        match kind {
            "text" => {
                if let Some(text) = str_at(frame, &["/part/text", "/text"]) {
                    // OpenCode v2 can exit successfully after an ended text part
                    // without emitting step_finish.
                    if self.opencode_v2
                        && !text.is_empty()
                        && frame
                            .pointer("/part/time/end")
                            .and_then(Value::as_u64)
                            .is_some()
                    {
                        self.opencode_ended_text = true;
                    }
                    self.text(text, next);
                }
                return None;
            }
            "reasoning" => {
                if let Some(text) = str_at(frame, &["/part/text", "/text"]) {
                    Self::reasoning(text, next);
                }
                return None;
            }
            "tool_use"
                if self.session_id.as_deref().is_some_and(|id| {
                    frame["part"]["sessionID"] == id || frame["sessionID"] == id
                }) =>
            {
                if let Some(tasks) = self.tasks.opencode(&frame["part"]) {
                    next.events.push(tasks);
                }
            }
            "error" => next.terminal = Some(failure(message(frame, "OpenCode failed"))),
            // A multi-step turn can finish multiple tool steps; successful EOF is the turn boundary.
            "step_finish" => {
                let part = &frame["part"];
                if !self.opencode_v2 {
                    self.saw_done = true;
                }
                let id = part["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 512);
                if id.is_some_and(|id| self.opencode_parts.contains(id)) {
                    return Some(kind.into());
                }
                if self.opencode_v2 {
                    self.saw_done = id.is_some() && part["reason"] == "stop";
                    self.opencode_ended_text = false;
                }
                if !part["tokens"].is_object() && usage::opencode_cost(part).is_none() {
                    if self.opencode_v2
                        && let Some(id) = id
                        && self.opencode_parts.len() < 4096
                    {
                        self.opencode_parts.insert(id.into());
                    }
                    return Some(kind.into());
                }
                if let Some(id) = id
                    && self.opencode_parts.len() < 4096
                {
                    self.opencode_parts.insert(id.into());
                    if let Some(cost) = usage::opencode_cost(part) {
                        self.opencode_cost = Some(self.opencode_cost.unwrap_or(0.0) + cost)
                            .filter(|sum| sum.is_finite());
                    }
                } else if usage::opencode_cost(part).is_some() {
                    // No stable ID or no room to retain it: avoid claiming a complete sum.
                    self.opencode_cost_complete = false;
                }
                let cost = self.opencode_cost.filter(|_| self.opencode_cost_complete);
                let sample = usage::opencode(part, self.session_id.as_deref(), cost);
                self.emit_usage(sample, next);
            }
            _ => {}
        }
        Some(kind.into())
    }

    fn pi_prompt(&self, next: &mut Step) {
        let mut prompt = json!({"type":"prompt","id":"prompt","message":self.request.prompt});
        if !self.request.images.is_empty() {
            prompt["images"] = json!(inline_images(&self.request.images));
        }
        next.writes.push(prompt);
    }
}

pub(crate) fn claude_control(id: &str, action: &str, fields: Value) -> Value {
    let mut request = fields;
    request["subtype"] = json!(action);
    json!({"type":"control_request","request_id":id,"request":request})
}

fn claude_non_prompting_args(args: &[String]) -> bool {
    args.windows(2).any(|pair| {
        pair[0] == "--permission-mode"
            && matches!(pair[1].as_str(), "bypassPermissions" | "dontAsk")
    }) || args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--permission-mode=bypassPermissions" | "--permission-mode=dontAsk"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn warning(session: &mut Session, params: Value) -> Vec<ProviderEvent> {
        let step = session.process(notification("warning", params)).unwrap();
        assert!(step.terminal.is_none() && step.writes.is_empty());
        step.events
    }

    #[test]
    fn codex_warning_deduplicates_across_turns_within_a_provider_session() {
        let new_session = || {
            Session::new(
                LaunchRequest::new(Provider::Codex, ".", "fixture"),
                None,
                None,
            )
        };
        let mut session = new_session();
        let first = json!({"message":"Model metadata missing","private":"discard me"});
        let expected = [ProviderEvent::Warning {
            message: "Model metadata missing".into(),
        }];
        assert_eq!(warning(&mut session, first.clone()), expected);
        session
            .process(json!({"id":2,"result":{"thread":{"id":"root"}}}))
            .unwrap();
        for turn in ["initial", "next"] {
            session
                .process(notification(
                    "turn/started",
                    json!({"threadId":"root","turn":{"id":turn}}),
                ))
                .unwrap();
            assert!(
                warning(
                    &mut session,
                    json!({"threadId":"root","turnId":turn,"message":"Model metadata missing"}),
                )
                .is_empty()
            );
        }
        assert_eq!(
            warning(
                &mut session,
                json!({"threadId":null,"message":"Different message"})
            ),
            [ProviderEvent::Warning {
                message: "Different message".into(),
            }]
        );
        assert_eq!(warning(&mut new_session(), first), expected);
    }

    #[test]
    fn codex_warning_routes_only_valid_root_notifications() {
        let mut session = Session::new(
            LaunchRequest::new(Provider::Codex, ".", "fixture"),
            None,
            None,
        );
        session
            .process(json!({"id":2,"result":{"thread":{"id":"root"}}}))
            .unwrap();
        assert!(
            warning(
                &mut session,
                json!({"turnId":"turn","message":"Check provenance"})
            )
            .is_empty()
        );
        session
            .process(json!({"id":3,"result":{"turn":{"id":"turn"}}}))
            .unwrap();
        session
            .process(notification(
                "item/started",
                json!({"threadId":"root","turnId":"turn","item":{"id":"spawn",
                    "type":"collabAgentToolCall","tool":"spawnAgent","receiverThreadIds":["child"]}}),
            ))
            .unwrap();

        for params in [
            json!({"threadId":"child","message":"Check provenance"}),
            json!({"threadId":"foreign","message":"Check provenance"}),
            json!({"threadId":91,"message":"Check provenance"}),
            json!({"threadId":"","message":"Check provenance"}),
            json!({"threadId":"root","turnId":"stale","message":"Check provenance"}),
            json!({"threadId":"root","turnId":false,"message":"Check provenance"}),
            json!({"threadId":"root","turnId":null,"message":"Check provenance"}),
            json!({"threadId":"root","message":false}),
            json!({"threadId":"root"}),
            json!({"message":"  "}),
            json!(["unrelated value"]),
            Value::Null,
        ] {
            assert!(warning(&mut session, params).is_empty());
        }
        assert_eq!(
            warning(
                &mut session,
                json!({"threadId":"root","turnId":"turn","message":"Check provenance"}),
            ),
            [ProviderEvent::Warning {
                message: "Check provenance".into(),
            }]
        );

        let retry = notification(
            "error",
            json!({"threadId":"root","turnId":"turn","willRetry":true,"error":{"message":"retry"}}),
        );
        let step = session.process(retry.clone()).unwrap();
        assert_eq!(
            step.events,
            [ProviderEvent::Native {
                kind: "error".into(),
                payload: retry,
            }]
        );
        assert!(step.terminal.is_none());
    }

    #[test]
    fn codex_warning_caps_message_size_and_count() {
        let mut session = Session::new(
            LaunchRequest::new(Provider::Codex, ".", "fixture"),
            None,
            None,
        );
        assert!(
            warning(
                &mut session,
                json!({"message":"x".repeat(MAX_CODEX_WARNING_BYTES + 1)}),
            )
            .is_empty()
        );
        let boundary = "x".repeat(MAX_CODEX_WARNING_BYTES);
        assert_eq!(
            warning(&mut session, json!({"message":boundary})),
            [ProviderEvent::Warning { message: boundary }]
        );
        for index in 1..MAX_CODEX_WARNINGS {
            let message = format!("warning {index}");
            assert_eq!(
                warning(&mut session, json!({"message":message})),
                [ProviderEvent::Warning { message }]
            );
        }
        for message in ["overflow", "warning 1"] {
            assert!(warning(&mut session, json!({"message":message})).is_empty());
        }
    }

    #[test]
    fn codex_warning_does_not_expose_private_instructions() {
        let mut request = LaunchRequest::new(Provider::Codex, ".", "fixture");
        request.system_prompt = Some("private instructions".into());
        let mut session = Session::new(request, None, None);
        let unscoped = json!({"message":"private instructions"});
        assert!(warning(&mut session, unscoped.clone()).is_empty());
        session.process(json!({"id":1,"result":{}})).unwrap();
        assert!(warning(&mut session, unscoped.clone()).is_empty());
        session
            .process(json!({"id":CODEX_CONFIG_ID,"result":{"config":{}}}))
            .unwrap();
        assert!(warning(&mut session, unscoped).is_empty());
        session
            .process(json!({"id":2,"result":{"thread":{"id":"root"}}}))
            .unwrap();
        assert!(
            warning(
                &mut session,
                json!({"threadId":"root","message":"private instructions"}),
            )
            .is_empty()
        );
    }

    #[test]
    fn claude_interactive_stream_releases_input_only_after_matching_init() {
        let request = || LaunchRequest::new(Provider::Claude, ".", "fixture question");
        let mut one_shot = Session::new(request(), None, None);
        assert!(one_shot.one_shot_input());
        let user_frame = one_shot.initial().pop().unwrap();
        assert_eq!(user_frame["type"], "user");

        let (tx, _rx) = mpsc::channel(8);
        let mut session = Session::new(
            request(),
            Some(PermissionListener::new(tx, Duration::from_secs(3))),
            None,
        );
        assert!(!session.one_shot_input());
        let init = session.initial().pop().unwrap();
        assert_eq!(init["type"], "control_request");
        assert_eq!(init["request"]["subtype"], "initialize");
        assert!(session.claude_init_deadline().is_some());
        let response = |id, subtype| {
            json!({
                "type": "control_response",
                "response": {"request_id": id, "subtype": subtype, "response": {}}
            })
        };
        let unrelated = session
            .process(response("other-request", "success"))
            .unwrap();
        assert!(unrelated.events.is_empty() && unrelated.writes.is_empty());
        let rejected = session
            .process(response(CLAUDE_INIT_ID, "error"))
            .err()
            .unwrap();
        assert_eq!(
            rejected.to_string(),
            "provider protocol: Claude Code refused stream initialization"
        );
        let accepted = session
            .process(response(CLAUDE_INIT_ID, "success"))
            .unwrap();
        assert!(accepted.events.is_empty());
        assert_eq!(accepted.writes, vec![user_frame]);
        assert!(session.claude_init_deadline().is_none());
        let replay = session
            .process(response(CLAUDE_INIT_ID, "success"))
            .unwrap();
        assert!(replay.events.is_empty() && replay.writes.is_empty());
    }

    #[test]
    fn claude_native_question_echoes_are_not_timeline_events() {
        let (tx, _rx) = mpsc::channel(8);
        let mut session = Session::new(
            LaunchRequest::new(Provider::Claude, ".", "fixture"),
            Some(PermissionListener::new(tx, Duration::from_secs(3))),
            None,
        );
        let private = json!({"type":"tool_use","id":"private","name":"AskUserQuestion","input":{"questions":["secret"]}});
        let result =
            json!({"type":"tool_result","tool_use_id":"private","content":"secret answer"});
        for frame in [
            json!({"type":"assistant","message":{"content":[private]}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta",
                "delta":{"type":"input_json_delta","partial_json":"secret"}}}),
            json!({"type":"user","message":{"content":[result]},"tool_use_result":"secret"}),
            json!({"type":"control_cancel_request","request_id":"unknown"}),
        ] {
            let next = session.process(frame).unwrap();
            assert!(next.events.is_empty() && next.writes.is_empty());
        }
        let sample = session
            .process(json!({"type":"assistant",
            "message":{"content":[{"type":"text","text":"Public result"}]}}))
            .unwrap();
        assert!(
            sample
                .events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Native { .. }))
        );
    }

    #[test]
    fn claude_non_prompting_modes_keep_session_lifecycle_without_prompts() {
        for args in [
            vec!["--permission-mode".into(), "bypassPermissions".into()],
            vec!["--permission-mode=dontAsk".into()],
        ] {
            let mut request = LaunchRequest::new(Provider::Claude, ".", "fixture");
            request.args = args;
            let (tx, _rx) = mpsc::channel(8);
            let mut session = Session::new(
                request,
                Some(PermissionListener::new(tx, Duration::from_secs(3))),
                None,
            );
            assert!(session.one_shot_input());
            assert_eq!(session.initial()[0]["type"], "user");
        }
    }
}
