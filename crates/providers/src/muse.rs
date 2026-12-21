//! Bounded single-turn MSP runtime for the opt-in Muse provider.
use crate::{
    LaunchRequest, Provider, ProviderError, ProviderEvent, protocol::Step, usage::MuseUsage,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};
use tokio::time::Instant;
use uuid::Uuid;

pub const MUSE_MSP_FINGERPRINT: &str =
    "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f";

const PORTION_LIMIT: usize = 1024 * 1024;
const ITEM_LIMIT: usize = 256;
const SUMMARY_PART_LIMIT: usize = 64;

fn invalid(reason: &'static str) -> ProviderError {
    ProviderError::Protocol(reason.into())
}

fn valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

pub(crate) fn validate(request: &LaunchRequest) -> Result<(), ProviderError> {
    if request.provider != Provider::Muse {
        if request.muse_mode.is_some() {
            return Err(ProviderError::Unsupported("Muse approval mode"));
        }
        return Ok(());
    }
    if request.acp_mode.is_some() {
        return Err(ProviderError::Unsupported("ACP mode for Muse"));
    }
    if (request.prompt.trim().is_empty() && request.images.is_empty())
        || !request.cwd.is_absolute()
        || request.cwd.to_str().is_none()
        || request.model.as_deref().is_some_and(|id| !valid(id))
        || request.session_id.as_deref().is_some_and(|id| !valid(id))
        || request
            .muse_mode
            .as_deref()
            .is_some_and(|mode| !matches!(mode, "onRequest" | "promptUnmatched" | "denyUnmatched"))
        || request.thinking_option_id.as_deref().is_some_and(|effort| {
            !matches!(
                effort,
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
            )
        })
    {
        return Err(invalid("Invalid or unsupported Muse launch settings"));
    }
    Ok(())
}

pub(crate) fn initial(questions: bool) -> Value {
    rpc(
        1,
        "initialize",
        json!({
            "clientInfo":{"name":"pilsner","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true,"requestedCapabilities":[],"userInputDialogs":questions}
        }),
    )
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub(crate) fn command_id() -> String {
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut bytes = *Uuid::new_v4().as_bytes();
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    Uuid::from_bytes(bytes).to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Initialize,
    Open,
    Mode,
    Model,
    Prompt,
    Active,
}

pub(crate) struct State {
    phase: Phase,
    approvals: crate::muse_permission::MuseApprovals,
    questions: crate::muse_questions::MuseQuestions,
    deadline: Option<Instant>,
    command: String,
    session: String,
    provider: Option<String>,
    opened_model: Option<String>,
    turn: Option<String>,
    terminal: Option<ProviderEvent>,
    interrupt: Option<(String, bool)>,
    items: HashMap<String, Item>,
    tools: HashMap<String, Tool>,
    usage: Option<MuseUsage>,
    bytes: usize,
}

struct Item {
    text: String,
    summary_parts: Option<usize>,
    revision: u64,
    completed: bool,
}

impl Item {
    fn new(reasoning: bool) -> Self {
        Self {
            text: String::new(),
            summary_parts: reasoning.then_some(0),
            revision: 0,
            completed: false,
        }
    }

    fn snapshot(
        &mut self,
        item: &Value,
        bytes: &mut usize,
        next: &mut Step,
    ) -> Result<(), ProviderError> {
        let (text, mismatch) = if let Some(previous_parts) = self.summary_parts {
            let (summary, parts) = summary_snapshot(item, previous_parts)?;
            self.summary_parts = Some(parts);
            (
                std::borrow::Cow::Owned(summary),
                "Muse reasoning summary disagrees with its streamed text",
            )
        } else {
            (
                std::borrow::Cow::Borrowed(item["text"].as_str().unwrap_or("")),
                "Muse message disagrees with its streamed text",
            )
        };
        let suffix = text
            .strip_prefix(self.text.as_str())
            .ok_or_else(|| invalid(mismatch))?;
        self.append(suffix, bytes, next)
    }

    fn delta(
        &mut self,
        field: &str,
        delta: &Value,
        bytes: &mut usize,
        next: &mut Step,
    ) -> Result<(), ProviderError> {
        let new_line = if let Some(parts) = self.summary_parts {
            let Some(index) = field.strip_prefix("summary.").and_then(summary_index) else {
                return Ok(());
            };
            if index >= SUMMARY_PART_LIMIT || index > parts || index + 1 < parts {
                // An append-only stream cannot insert text into an earlier part.
                return Err(invalid("Muse reasoning summary arrived out of order"));
            }
            if index == parts {
                self.summary_parts = Some(parts + 1);
                parts != 0
            } else {
                false
            }
        } else if field == "text" {
            false
        } else {
            return Ok(());
        };
        let delta = delta
            .as_str()
            .ok_or_else(|| invalid("Invalid Muse text delta"))?;
        if new_line {
            if delta.len() >= PORTION_LIMIT {
                return Err(invalid("Muse exceeded the turn text limit"));
            }
            self.append(&format!("\n{delta}"), bytes, next)
        } else {
            self.append(delta, bytes, next)
        }
    }

    fn append(
        &mut self,
        text: &str,
        bytes: &mut usize,
        next: &mut Step,
    ) -> Result<(), ProviderError> {
        if text.is_empty() {
            return Ok(());
        }
        *bytes += text.len();
        if *bytes > PORTION_LIMIT {
            return Err(invalid("Muse exceeded the turn text limit"));
        }
        self.text.push_str(text);
        next.events.push(if self.summary_parts.is_some() {
            ProviderEvent::ReasoningDelta { text: text.into() }
        } else {
            ProviderEvent::TextDelta { text: text.into() }
        });
        Ok(())
    }
}

fn summary_index(index: &str) -> Option<usize> {
    if (index.len() > 1 && index.starts_with('0')) || !index.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    index.parse().ok()
}

fn summary_snapshot(item: &Value, previous_parts: usize) -> Result<(String, usize), ProviderError> {
    let parts = match item.get("summary") {
        None => &[][..],
        Some(parts) => parts
            .as_array()
            .filter(|parts| parts.len() <= SUMMARY_PART_LIMIT)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid("Invalid Muse reasoning summary"))?,
    };
    if parts.len() < previous_parts {
        return Err(invalid(
            "Muse reasoning summary disagrees with its streamed text",
        ));
    }
    let mut summary = String::new();
    for (index, part) in parts.iter().enumerate() {
        let part = part
            .as_str()
            .ok_or_else(|| invalid("Invalid Muse reasoning summary"))?;
        if summary.len() + usize::from(index != 0) + part.len() > PORTION_LIMIT {
            return Err(invalid("Muse exceeded the turn text limit"));
        }
        if index != 0 {
            summary.push('\n');
        }
        summary.push_str(part);
    }
    Ok((summary, parts.len()))
}

struct Tool {
    call_id: String,
    name: String,
    revision: u64,
    position: usize,
    terminal: bool,
    backgrounded: bool,
}

impl Tool {
    fn event(&self, status: &str) -> ProviderEvent {
        ProviderEvent::Native {
            kind: "muse_tool_call".into(),
            payload: json!({"callId":self.call_id,"name":self.name,"status":status}),
        }
    }
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            phase: Phase::Initialize,
            approvals: crate::muse_permission::MuseApprovals::default(),
            questions: crate::muse_questions::MuseQuestions::default(),
            deadline: Some(Instant::now() + Duration::from_secs(30)),
            command: String::new(),
            session: String::new(),
            provider: None,
            opened_model: None,
            turn: None,
            terminal: None,
            interrupt: None,
            items: HashMap::new(),
            tools: HashMap::new(),
            usage: None,
            bytes: 0,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
            .into_iter()
            .chain(self.approvals.deadline())
            .chain(self.questions.deadline())
            .min()
    }

    pub(crate) fn permission_delivered(
        &mut self,
        settlement: crate::permission::Settlement,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), ProviderError>>>,
    ) -> Result<(), ProviderError> {
        match settlement.frame["method"].as_str() {
            Some("userInput/answer" | "userInput/cancel") => self.questions.sent(settlement, reply),
            _ => self.approvals.sent(settlement, reply),
        }
    }

    pub(crate) fn interrupt(&mut self) -> Option<Value> {
        let turn = self.turn.as_ref()?;
        let command = command_id();
        let value = rpc(
            6,
            "turn/interrupt",
            json!({
                "sessionId": self.session, "turnId": turn, "commandId":command
            }),
        );
        self.interrupt = Some((command, false));
        Some(value)
    }

    fn command(&mut self, phase: Phase, id: u64, method: &str, mut params: Value, next: &mut Step) {
        self.phase = phase;
        self.deadline = Some(Instant::now() + Duration::from_secs(10));
        self.command = command_id();
        params["commandId"] = json!(self.command);
        next.writes.push(rpc(id, method, params));
    }

    fn prompt(&mut self, request: &LaunchRequest, next: &mut Step) {
        let mut input = Vec::with_capacity(1 + request.images.len());
        if !request.prompt.is_empty() {
            input.push(json!({"type":"text","text":request.prompt}));
        }
        input.extend(request.images.iter().map(
            |image| json!({"type":"image","base64Data":image.data,"mediaType":image.mime_type}),
        ));
        let mut params = json!({
            "sessionId": self.session, "input":input,
            "displayText":request.prompt, "ifBusy":"queue"
        });
        if let Some(effort) = &request.thinking_option_id {
            params["reasoningEffort"] = json!(effort);
        }
        self.command(Phase::Prompt, 5, "turn/start", params, next);
    }

    fn model_or_prompt(&mut self, request: &LaunchRequest, next: &mut Step) {
        if let Some(model_id) = &request.model
            && self.opened_model.as_ref() != Some(model_id)
        {
            let mut model = json!({"modelId": model_id});
            if let Some(provider) = &self.provider {
                model["providerId"] = json!(provider);
            }
            self.command(
                Phase::Model,
                4,
                "session/setModel",
                json!({"sessionId":self.session, "model":model}),
                next,
            );
        } else {
            self.prompt(request, next);
        }
    }

    pub(crate) fn process(
        &mut self,
        request: &LaunchRequest,
        frame: &Value,
        permissions: &mut crate::permission::Permissions,
        next: &mut Step,
    ) -> Result<(), ProviderError> {
        if frame["jsonrpc"] != "2.0" {
            return Err(invalid("Invalid Muse frame"));
        }
        if let Some(method) = frame["method"].as_str() {
            if method == "userInput/request" {
                let id = frame
                    .get("id")
                    .filter(|id| id.is_i64() || id.as_str().is_some_and(valid))
                    .ok_or_else(|| invalid("Invalid Muse question callback ID"))?;
                let response = self.question_requested(&frame["params"], permissions);
                match response {
                    Ok((offered, decline)) => {
                        let receipt = if offered {
                            json!({"jsonrpc":"2.0","id":id,"result":{}})
                        } else {
                            approval_callback_error(id)
                        };
                        next.writes.push(receipt);
                        next.writes.extend(decline);
                    }
                    Err(_) => {
                        next.writes.push(approval_callback_error(id));
                        next.terminal = Some(approval_failure());
                    }
                }
                return Ok(());
            }
            if method == "approval/request"
                && !frame
                    .get("id")
                    .is_some_and(|id| id.is_i64() || id.as_str().is_some_and(valid))
            {
                return Err(invalid("Invalid Muse approval callback ID"));
            }
            if let Some(id) = frame.get("id").filter(|id| id.is_string() || id.is_i64()) {
                if method == "approval/request" {
                    let p = &frame["params"];
                    let same_session = !self.session.is_empty() && p["sessionId"] == self.session;
                    let matching = matches!(self.phase, Phase::Prompt | Phase::Active)
                        && self.interrupt.is_none()
                        && self.terminal.is_none()
                        && self.turn.as_deref().is_some_and(|turn| p["turnId"] == turn);
                    if same_session && matching {
                        match self.approvals.request(p, &self.session, permissions, false) {
                            Ok(()) => next
                                .writes
                                .push(json!({"jsonrpc":"2.0","id":id,"result":{}})),
                            Err(_) => {
                                next.writes.push(approval_callback_error(id));
                                next.terminal = Some(approval_failure());
                            }
                        }
                    } else {
                        next.writes.push(approval_callback_error(id));
                        if same_session && p["turnId"].is_null() && self.turn.is_some() {
                            next.terminal = Some(approval_failure());
                        }
                    }
                    return Ok(());
                }
                next.writes.push(json!({"jsonrpc":"2.0","id":id,
                    "error":{"code":-32601,"message":"Unsupported server request"}}));
                return Ok(());
            }
            return self.notification(method, &frame["params"], permissions, next);
        }
        let expected = match self.phase {
            Phase::Initialize => 1,
            Phase::Open => 2,
            Phase::Mode => 3,
            Phase::Model => 4,
            Phase::Prompt => 5,
            Phase::Active => 0,
        };
        if frame["id"].is_null() {
            return Err(invalid("Invalid Muse response ID"));
        }
        if frame["id"]
            .as_u64()
            .is_some_and(|id| id >= crate::muse_questions::FIRST_RPC)
        {
            self.questions.response(frame)?;
            self.finish(next);
            return Ok(());
        }
        if frame["id"].as_u64().is_some_and(|id| id >= 10) {
            self.approvals.response(frame)?;
            self.finish(next);
            return Ok(());
        }
        if frame["id"] == 6 && self.interrupt.is_some() {
            let r = result(frame)?;
            let Some((command, ack)) = self.interrupt.as_mut() else {
                unreachable!()
            };
            if r["status"] != "accepted"
                || r["commandId"] != command.as_str()
                || r["turnId"].as_str() != self.turn.as_deref()
            {
                return Err(invalid("Muse did not confirm the requested interruption"));
            }
            *ack = true;
            self.finish(next);
            return Ok(());
        }
        if expected == 0 || frame["id"] != expected {
            // Late or duplicate responses cannot advance the current command.
            return Ok(());
        }
        let r = result(frame)?;
        let mode = request.muse_mode.as_deref().unwrap_or("onRequest");
        match self.phase {
            Phase::Initialize => {
                if r["schema"]["fingerprint"] != MUSE_MSP_FINGERPRINT {
                    return Err(invalid(
                        "Muse MSP schema does not match the supported version",
                    ));
                }
                next.writes
                    .push(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
                if let Some(session) = &request.session_id {
                    self.command(
                        Phase::Open,
                        2,
                        "session/resume",
                        json!({
                            "sessionId":session,"excludeItems":true,"config":{"mcpServers":{}}
                        }),
                        next,
                    );
                } else {
                    let mut args = json!({"workspaceRoot":request.cwd,"approvalMode":mode,"config":{"mcpServers":{}}});
                    if let Some(model) = &request.model {
                        args["modelId"] = json!(model);
                    }
                    self.command(Phase::Open, 2, "session/start", args, next);
                }
            }
            Phase::Open => {
                let opened = &r["session"];
                let id = field(opened, "sessionId")?;
                if request
                    .session_id
                    .as_deref()
                    .is_some_and(|saved| saved != id)
                    || opened["workspaceRoot"].as_str() != request.cwd.to_str()
                    || opened["status"] != "idle"
                    || !opened["activeTurnId"].is_null()
                    || (!r["pendingRequests"].is_null()
                        && !r["pendingRequests"].as_array().is_some_and(Vec::is_empty))
                {
                    return Err(invalid(
                        "Muse did not return the expected idle workspace session",
                    ));
                }
                field(r, "viewCursor")?;
                self.session = id.into();
                self.provider = opened["providerId"]
                    .as_str()
                    .filter(|id| valid(id))
                    .map(str::to_owned);
                self.opened_model = opened["modelId"]
                    .as_str()
                    .filter(|id| valid(id))
                    .map(str::to_owned);
                next.events.push(ProviderEvent::SessionStarted {
                    session_id: self.session.clone(),
                });
                if opened["approvalMode"]["mode"] != mode {
                    self.command(
                        Phase::Mode,
                        3,
                        "session/setApprovalMode",
                        json!({"sessionId":self.session, "mode":mode}),
                        next,
                    );
                } else {
                    self.model_or_prompt(request, next);
                }
            }
            Phase::Mode => {
                self.ack(r)?;
                if r["effectiveMode"]["mode"] != mode {
                    return Err(invalid("Muse did not apply the requested approval mode"));
                }
                self.model_or_prompt(request, next);
            }
            Phase::Model => {
                self.ack(r)?;
                self.prompt(request, next);
            }
            Phase::Prompt => {
                self.ack(r)?;
                let turn = field(r, "turnId")?;
                if r["disposition"] != "started"
                    || self.turn.as_deref().is_some_and(|seen| seen != turn)
                {
                    return Err(invalid("Muse did not start the requested turn"));
                }
                self.turn = Some(turn.into());
                self.phase = Phase::Active;
                self.deadline = None;
                self.finish(next);
            }
            Phase::Active => unreachable!(),
        }
        Ok(())
    }

    fn ack(&self, result: &Value) -> Result<(), ProviderError> {
        if result["status"] == "accepted" && result["commandId"] == self.command {
            Ok(())
        } else {
            Err(invalid("Muse did not acknowledge the requested command"))
        }
    }

    fn finish(&mut self, next: &mut Step) {
        if self.phase == Phase::Active
            && self.interrupt.as_ref().is_none_or(|(_, ack)| *ack)
            && !self.approvals.awaiting()
            && !self.questions.awaiting()
        {
            next.terminal = self.terminal.take();
        }
    }

    fn question_requested(
        &mut self,
        p: &Value,
        permissions: &mut crate::permission::Permissions,
    ) -> Result<(bool, Option<Value>), ProviderError> {
        if self.session.is_empty()
            || p["sessionId"] != self.session
            || !matches!(self.phase, Phase::Prompt | Phase::Active)
            || self.interrupt.is_some()
            || self.terminal.is_some()
        {
            return Ok((false, None));
        }
        let Some(turn) = self.turn.as_deref() else {
            return Ok((false, None));
        };
        if p["turnId"].is_null() {
            return Err(invalid("Muse question has no turn identity"));
        }
        if p["turnId"] != turn {
            return Ok((false, None));
        }
        self.questions.requested(p, &self.session, permissions)
    }

    fn notification(
        &mut self,
        method: &str,
        p: &Value,
        permissions: &mut crate::permission::Permissions,
        next: &mut Step,
    ) -> Result<(), ProviderError> {
        if !matches!(self.phase, Phase::Prompt | Phase::Active) || p["sessionId"] != self.session {
            return Ok(());
        }
        if method == "turn/started" && p["commandId"] == self.command {
            let turn = field(p, "turnId")?;
            if self.turn.as_deref().is_some_and(|seen| seen != turn) {
                return Err(invalid("Muse returned a conflicting turn ID"));
            }
            self.turn = Some(turn.into());
        }
        let Some(turn) = self.turn.as_deref() else {
            return Ok(());
        };
        if method == "userInput/settled" && p.get("turnId").is_none_or(|id| id == turn) {
            self.questions.resolved(p, permissions)?;
            self.finish(next);
            return Ok(());
        }
        if method == "approval/resolved" && p["turnId"] == turn {
            self.approvals.resolved(p, permissions)?;
            self.finish(next);
            return Ok(());
        }
        if self.terminal.is_some() {
            return Ok(());
        }
        match method {
            "view/gap" => return Err(invalid("Muse reported a gap in the live turn")),
            "approval/requested" | "approval/updated"
                if self.interrupt.is_none()
                    && (p["turnId"] == turn
                        || method == "approval/updated" && p.get("turnId").is_none()) =>
            {
                if self
                    .approvals
                    .request(p, &self.session, permissions, method == "approval/updated")
                    .is_err()
                {
                    next.terminal = Some(approval_failure());
                }
            }
            "approval/requested" if p["turnId"].is_null() => {
                next.terminal = Some(approval_failure());
            }
            "userInput/requested" => {
                let (_, decline) = self.question_requested(p, permissions)?;
                next.writes.extend(decline);
            }
            "turn/completed" if p["turnId"] == turn => {
                self.approvals.dismiss_pending(permissions);
                self.questions.dismiss_pending(permissions);
                self.finish_tools(p["terminal"] == "cancelled", next);
                self.terminal = Some(match p["terminal"].as_str() {
                    Some("completed") if p["error"].is_null() => ProviderEvent::Completed,
                    Some("cancelled") => ProviderEvent::Cancelled,
                    _ => ProviderEvent::Failed {
                        message: "Muse turn did not complete".into(),
                    },
                });
                self.finish(next);
            }
            "session/tokenUsage" | "session/contextUsage" => {
                let matching_turn = match (method, p.get("turnId")) {
                    (_, Some(id)) => id.as_str() == Some(turn),
                    ("session/contextUsage", None) => true,
                    _ => false,
                };
                if matching_turn {
                    let usage = self
                        .usage
                        .get_or_insert_with(|| MuseUsage::new(&self.session, turn));
                    if let Some(event) = usage.update(method, p) {
                        next.events.push(event);
                    }
                }
            }
            "item/started" | "item/updated" | "item/completed" => {
                let item = &p["item"];
                if item["turnId"] == turn && item["kind"] == "toolCall" {
                    if let Some(event) = self.tool(method, item) {
                        next.events.push(event);
                    }
                } else if item["turnId"] == turn
                    && matches!(item["kind"].as_str(), Some("agentMessage" | "reasoning"))
                {
                    let id = field(item, "itemId")?;
                    let reasoning = item["kind"] == "reasoning";
                    let revision = item["revision"]
                        .as_u64()
                        .filter(|revision| *revision > 0)
                        .ok_or_else(|| invalid("Invalid Muse item revision"))?;
                    if !self.items.contains_key(id) && self.items.len() >= ITEM_LIMIT {
                        return Err(invalid("Muse exceeded the text-item limit"));
                    }
                    let entry = self
                        .items
                        .entry(id.into())
                        .or_insert_with(|| Item::new(reasoning));
                    if revision > entry.revision && !entry.completed {
                        if entry.summary_parts.is_some() != reasoning {
                            return Err(invalid("Muse changed the kind of a streamed item"));
                        }
                        entry.snapshot(item, &mut self.bytes, next)?;
                        entry.revision = revision;
                        entry.completed = method == "item/completed";
                    }
                }
            }
            "item/delta" if p.get("turnId").is_none_or(|id| id == turn) => {
                if let Some(delta_field) = p["field"]
                    .as_str()
                    .filter(|field| *field == "text" || field.starts_with("summary."))
                {
                    let id = field(p, "itemId")?;
                    if let Some(item) = self.items.get_mut(id).filter(|item| !item.completed) {
                        item.delta(delta_field, &p["delta"], &mut self.bytes, next)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn tool(&mut self, method: &str, item: &Value) -> Option<ProviderEvent> {
        let id = tool_identifier(&item["itemId"], 128)?;
        let revision = item["revision"]
            .as_u64()
            .filter(|n| *n > 0 && *n < 1 << 53)?;
        let name = tool_identifier(&item["tool"], 128).unwrap_or("Tool");
        if matches!(name, "request_user_input" | "AskUserQuestion")
            || !item["childSessionId"].is_null()
        {
            return None;
        }
        let status = match item["status"].as_str().filter(|s| valid(s))? {
            "inProgress" if method != "item/completed" => "running",
            _ if method == "item/started" => return None,
            "inProgress" => return None,
            "completed" => "completed",
            "cancelled" => "canceled",
            _ => "failed",
        };
        let terminal = status != "running";
        let backgrounded = item["background"] == true;
        let entry = if let Some(entry) = self.tools.get_mut(id) {
            if entry.terminal || revision <= entry.revision {
                return None;
            }
            entry.revision = revision;
            entry.backgrounded |= backgrounded;
            if !terminal {
                return None;
            }
            entry.terminal = true;
            entry
        } else {
            let position = self.tools.len();
            if position >= ITEM_LIMIT {
                return None;
            }
            // The native call ID is opaque and may contain provider or input data.
            self.tools.entry(id.into()).or_insert_with(|| Tool {
                call_id: Uuid::new_v4().to_string(),
                name: name.into(),
                revision,
                position,
                terminal,
                backgrounded,
            })
        };
        Some(entry.event(status))
    }

    fn finish_tools(&mut self, cancelled: bool, next: &mut Step) {
        let mut remaining: Vec<_> = self
            .tools
            .values_mut()
            .filter(|entry| !entry.terminal && !entry.backgrounded)
            .collect();
        remaining.sort_unstable_by_key(|entry| entry.position);
        for entry in remaining {
            // An unfinished foreground call did not receive a successful terminal.
            entry.terminal = true;
            next.events
                .push(entry.event(if cancelled { "canceled" } else { "failed" }));
        }
    }
}

fn tool_identifier(value: &Value, max: usize) -> Option<&str> {
    value.as_str().filter(|value| {
        !value.is_empty()
            && value.len() <= max
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
    })
}

fn approval_callback_error(id: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported server request"}})
}

fn approval_failure() -> ProviderEvent {
    ProviderEvent::Failed {
        message: "Muse requires an interactive approval or input that is not supported".into(),
    }
}

fn field<'a>(object: &'a Value, key: &str) -> Result<&'a str, ProviderError> {
    object[key]
        .as_str()
        .filter(|value| valid(value))
        .ok_or_else(|| invalid("Muse response is missing an identity"))
}

fn result(frame: &Value) -> Result<&Value, ProviderError> {
    if frame.get("error").is_some() || !frame["result"].is_object() {
        return Err(invalid("Muse rejected or returned an invalid response"));
    }
    Ok(&frame["result"])
}
