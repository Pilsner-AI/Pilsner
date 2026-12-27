//! Provider-neutral decisions. Native option IDs never leave this module.
mod claude;
use crate::{Provider, ProviderError, muse_permission::MuseStage, muse_questions::MuseQuestion};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    str::FromStr,
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

const MAX_PENDING: usize = 8;
const MAX_CALLBACKS: usize = 1024;
const MAX_CODEX_FILE_ITEMS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionId(uuid::Uuid);

impl fmt::Display for PermissionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for PermissionId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChoice {
    AllowOnce,
    Deny,
    Cancel,
}

pub struct PermissionDecision {
    choice: PermissionChoice,
    input: Option<Value>,
    message: Option<String>,
}

impl From<PermissionChoice> for PermissionDecision {
    fn from(choice: PermissionChoice) -> Self {
        Self {
            choice,
            input: None,
            message: None,
        }
    }
}

impl PermissionDecision {
    pub fn new(
        choice: PermissionChoice,
        input: Option<Value>,
        message: Option<String>,
    ) -> Result<Self, ProviderError> {
        if input.as_ref().is_some_and(|input| {
            choice != PermissionChoice::AllowOnce
                || !input.is_object()
                || serde_json::to_vec(input)
                    .ok()
                    .is_none_or(|bytes| bytes.len() > 32 * 1024)
        }) || message.as_ref().is_some_and(|message| {
            choice == PermissionChoice::AllowOnce || !valid_text(message, 8192)
        }) {
            return Err(ProviderError::InvalidPermissionOptions);
        }
        Ok(Self {
            choice,
            input,
            message,
        })
    }

    pub fn choice(&self) -> PermissionChoice {
        self.choice
    }

    pub fn has_input(&self) -> bool {
        self.input.is_some()
    }
    pub fn has_message(&self) -> bool {
        self.message.is_some()
    }
}

pub(crate) fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    Command,
    FileChange,
    Tool,
    Plan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionReason {
    Explicit,
    Timeout,
    NoListener,
    Cancelled,
    ProviderEnded,
}

/// An identity established by a provider's approval protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionTool {
    Native(String),
    Mcp { server: String, tool: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub provider: Provider,
    pub kind: PermissionKind,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub choices: Vec<PermissionChoice>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub accepts_input: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub accepts_message: bool,
    // Question content is available only through an explicitly authorized lookup.
    #[serde(skip)]
    pub questions: Option<PermissionQuestions>,
    #[serde(skip)]
    plan_text: Option<PlanText>,
    #[serde(skip)]
    tool: Option<PermissionTool>,
}

impl PermissionRequest {
    /// A tool name established by the parser, when the callback identifies one.
    pub fn tool(&self) -> Option<&PermissionTool> {
        self.tool.as_ref()
    }

    pub fn plan_text(&self) -> Option<&str> {
        self.plan_text.as_ref().map(|plan| plan.0.as_str())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct PlanText(String);

impl fmt::Debug for PlanText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlanText")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum PermissionQuestions {
    Public(Vec<PublicQuestion>),
    Protected,
}

impl fmt::Debug for PermissionQuestions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PermissionQuestions")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicQuestion {
    pub(crate) header: String,
    pub(crate) question: String,
    pub(crate) choices: Vec<String>,
    pub(crate) multiple: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionResolution {
    pub id: PermissionId,
    pub choice: PermissionChoice,
    pub reason: PermissionReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PermissionEvent {
    Requested { request: PermissionRequest },
    Resolved { resolution: PermissionResolution },
}

#[derive(Clone)]
pub struct PermissionListener {
    pub(crate) events: mpsc::Sender<PermissionEvent>,
    timeout: Duration,
}

impl PermissionListener {
    /// Use a channel of capacity at least two. Each live request reserves
    /// space for its resolution before the request is sent.
    pub fn new(events: mpsc::Sender<PermissionEvent>, timeout: Duration) -> Self {
        Self {
            events,
            timeout: timeout.min(Duration::from_secs(600)),
        }
    }
}

pub(crate) struct Permissions {
    listener: Option<PermissionListener>,
    pending: HashMap<PermissionId, Pending>,
    seen: HashSet<String>,
    codex_file_items: HashMap<String, bool>,
    claude_servers: HashSet<String>,
    stopping: bool,
}

struct PermissionOffer {
    provider: Provider,
    kind: PermissionKind,
    title: String,
    detail: Option<String>,
    native_id: Value,
    options: Options,
    tool: Option<PermissionTool>,
}

struct Pending {
    when: Instant,
    native_id: Value,
    options: Options,
    permit: mpsc::OwnedPermit<PermissionEvent>,
}

enum Options {
    Muse(MuseStage),
    MuseQuestion(MuseQuestion),
    Codex,
    MockPlan,
    CodexPlan(String),
    CodexQuestion(Vec<Question>),
    AcpQuestion(PublicQuestion),
    CodexProtectedQuestion,
    Claude(claude::ClaudePermission),
    Acp {
        allow_once: Option<String>,
        reject_once: Option<String>,
    },
}

struct Question {
    id: String,
    public: PublicQuestion,
}

fn acp_question(params: &Value) -> Option<PublicQuestion> {
    let tool = &params["toolCall"];
    let tool_id = string(tool, "toolCallId").filter(|id| valid_text(id, 256))?;
    if tool_id.is_empty() || !tool["kind"].is_null() && tool["kind"] != "other" {
        return None;
    }
    let content = tool["content"]
        .as_array()
        .filter(|items| items.len() == 1)?;
    let text = &content[0]["content"];
    let question = string(text, "text").filter(|s| valid_text(s, 1024))?;
    if content[0]["type"] != "content" || text["type"] != "text" {
        return None;
    }
    let options = params["options"]
        .as_array()
        .filter(|list| (3..=5).contains(&list.len()))?;
    let (skip, choices) = options.split_last()?;
    if skip["optionId"] != "q0_skip" || skip["kind"] != "reject_once" {
        return None;
    }
    let mut labels = Vec::new();
    for (index, option) in choices.iter().enumerate() {
        let label = string(option, "name").filter(|label| valid_text(label, 128))?;
        if option["kind"] != "allow_once"
            || option["optionId"] != format!("q0_opt_{index}")
            || labels.contains(&label.to_owned())
        {
            return None;
        }
        labels.push(label.to_owned());
    }
    Some(PublicQuestion {
        header: "Choice".into(),
        question: question.into(),
        choices: labels,
        multiple: false,
    })
}

fn codex_questions(params: &Value) -> Option<Vec<Question>> {
    let rows = params["questions"].as_array()?;
    if !(1..=16).contains(&rows.len()) {
        return None;
    }
    let mut ids = HashSet::new();
    let mut headers = HashSet::new();
    rows.iter()
        .map(|row| {
            let id = string(row, "id").filter(|s| valid_text(s, 256))?;
            let header = string(row, "header").filter(|s| valid_text(s, 256))?;
            if !ids.insert(id) || !headers.insert(header) {
                return None;
            }
            let question = string(row, "question").filter(|s| valid_text(s, 1024))?;
            let choices = match row.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) if items.len() <= 16 => items
                    .iter()
                    .map(|item| {
                        string(item, "label")
                            .filter(|s| valid_text(s, 128))
                            .map(str::to_owned)
                    })
                    .collect::<Option<Vec<_>>>()?,
                _ => return None,
            };
            Some(Question {
                id: id.into(),
                public: PublicQuestion {
                    header: header.into(),
                    question: question.into(),
                    choices,
                    multiple: row["multiSelect"] == true || row["isMultiSelect"] == true,
                },
            })
        })
        .collect()
}

fn codex_answers(questions: &[Question], input: Option<&Value>) -> Result<Value, ProviderError> {
    let answers = input
        .and_then(Value::as_object)
        .filter(|m| m.len() == 1)
        .and_then(|m| m.get("answers"))
        .and_then(Value::as_object)
        .filter(|m| m.len() == questions.len())
        .ok_or(ProviderError::InvalidPermissionAnswers)?;
    let mut mapped = serde_json::Map::new();
    for question in questions {
        let raw = answers
            .get(&question.public.header)
            .and_then(Value::as_str)
            .filter(|s| valid_text(s, 2048))
            .ok_or(ProviderError::InvalidPermissionAnswers)?;
        let choices: Vec<_> = if question.public.multiple {
            raw.split(',').map(str::trim).collect()
        } else {
            vec![raw.trim()]
        };
        if choices.len() > 32 || choices.iter().any(|c| c.is_empty()) {
            return Err(ProviderError::InvalidPermissionAnswers);
        }
        mapped.insert(question.id.clone(), json!({"answers": choices}));
    }
    Ok(json!({"answers":mapped}))
}

impl Options {
    fn accepts_input(&self) -> bool {
        matches!(
            self,
            Self::CodexQuestion(_) | Self::MuseQuestion(_) | Self::AcpQuestion(_)
        ) || matches!(self, Self::Claude(stage) if stage.accepts_input())
    }

    fn accepts_message(&self) -> bool {
        matches!(
            self,
            Self::Codex
                | Self::CodexQuestion(_)
                | Self::CodexProtectedQuestion
                | Self::MuseQuestion(_)
                | Self::Claude(_)
        )
    }

    fn public_questions(&self) -> Option<PermissionQuestions> {
        match self {
            Self::CodexQuestion(questions) => Some(PermissionQuestions::Public(
                questions.iter().map(|q| q.public.clone()).collect(),
            )),
            Self::AcpQuestion(question) => {
                Some(PermissionQuestions::Public(vec![question.clone()]))
            }
            Self::CodexProtectedQuestion => Some(PermissionQuestions::Protected),
            Self::Claude(stage) => stage.questions(),
            Self::MuseQuestion(stage) => {
                Some(PermissionQuestions::Public(stage.public_questions()))
            }
            _ => None,
        }
    }

    fn plan_text(&self) -> Option<String> {
        match self {
            Self::MockPlan => Some(crate::mock_permissions::PLAN_TEXT.to_owned()),
            Self::CodexPlan(text) => Some(text.clone()),
            Self::Claude(stage) => stage.plan_text().map(str::to_owned),
            _ => None,
        }
    }

    fn supports_allow(&self) -> bool {
        match self {
            Self::Muse(stage) => return stage.has_allow(),
            Self::Claude(stage) => return stage.supports_allow(),
            _ => {}
        }
        matches!(
            self,
            Self::Codex
                | Self::MockPlan
                | Self::MuseQuestion(_)
                | Self::CodexQuestion(_)
                | Self::AcpQuestion(_)
                | Self::Acp {
                    allow_once: Some(_),
                    ..
                }
        )
    }

    fn response(&self, id: &Value, choice: PermissionChoice) -> Value {
        let result = match self {
            Self::Muse(stage) => return stage.decide(choice),
            Self::MuseQuestion(stage) => return stage.cancel(None),
            Self::Claude(stage) => {
                return stage
                    .decision(id, choice, None, None)
                    .expect("Claude automatic settlement is a refusal");
            }
            // A Pilsner review has no provider request ID or RPC reply.
            Self::CodexPlan(_) => return Value::Null,
            Self::Codex | Self::MockPlan => json!({"decision": match choice {
                PermissionChoice::AllowOnce => "accept",
                PermissionChoice::Deny => "decline",
                PermissionChoice::Cancel => "cancel",
            }}),
            Self::CodexQuestion(_) | Self::CodexProtectedQuestion => json!({"answers":{}}),
            Self::AcpQuestion(_) => json!({"outcome":{"outcome":"cancelled"}}),
            Self::Acp {
                allow_once,
                reject_once,
            } => {
                let option = match choice {
                    PermissionChoice::AllowOnce => allow_once.as_ref(),
                    PermissionChoice::Deny => reject_once.as_ref(),
                    PermissionChoice::Cancel => None,
                };
                if let Some(option) = option {
                    json!({"outcome":{"outcome":"selected","optionId":option}})
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
        };
        json!({"jsonrpc":"2.0","id":id,"result":result})
    }
}

pub(crate) struct Settlement {
    pub(crate) frame: Value,
    resolution: PermissionResolution,
    permit: Option<mpsc::OwnedPermit<PermissionEvent>>,
}

impl Settlement {
    pub(crate) fn choice(&self) -> PermissionChoice {
        self.resolution.choice
    }

    pub(crate) fn id(&self) -> PermissionId {
        self.resolution.id
    }

    pub(crate) fn delivered(mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(PermissionEvent::Resolved {
                resolution: self.resolution.clone(),
            });
        }
    }
}

impl Drop for Settlement {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(PermissionEvent::Resolved {
                resolution: PermissionResolution {
                    id: self.resolution.id,
                    choice: PermissionChoice::Cancel,
                    reason: PermissionReason::ProviderEnded,
                    message: None,
                },
            });
        }
    }
}

impl Permissions {
    pub(crate) fn new(listener: Option<PermissionListener>) -> Self {
        Self {
            listener,
            pending: HashMap::new(),
            seen: HashSet::new(),
            codex_file_items: HashMap::new(),
            claude_servers: HashSet::new(),
            stopping: false,
        }
    }

    pub(crate) fn clear_codex_items(&mut self) {
        self.codex_file_items.clear();
    }

    pub(crate) fn observe_codex_item(&mut self, method: &str, item: &Value) {
        let Some(id) = codex_id(item, "id") else {
            return;
        };
        if let Some(concrete) = self.codex_file_items.get_mut(id) {
            // Restarted/replaced or completed item IDs cannot be trusted again.
            *concrete = false;
            return;
        }
        if self.codex_file_items.len() < MAX_CODEX_FILE_ITEMS {
            self.codex_file_items.insert(
                id.into(),
                method == "item/started" && concrete_file_item(item),
            );
        }
    }

    pub(crate) fn interactive(&self) -> bool {
        self.listener
            .as_ref()
            .is_some_and(|l| !l.events.is_closed() && !l.timeout.is_zero())
    }

    pub(crate) fn listener_watch(&self) -> Option<mpsc::Sender<PermissionEvent>> {
        (!self.pending.is_empty())
            .then(|| self.listener.as_ref().map(|l| l.events.clone()))
            .flatten()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.when).min()
    }

    /// Returns the immediate native reply, or None when the provider must wait
    /// for an operator (or repeated an already handled native request).
    pub(crate) fn request(
        &mut self,
        provider: Provider,
        method: &str,
        id: &Value,
        params: &Value,
        current_session: bool,
    ) -> Option<Value> {
        let native_key = match id {
            Value::String(s) if !s.is_empty() && s.len() <= 512 => id.to_string(),
            Value::Number(n) if n.is_i64() || n.is_u64() => id.to_string(),
            _ => {
                return Some(
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid callback ID"}}),
                );
            }
        };
        let (kind, title, detail, options, tool) = match (provider, method) {
            (Provider::Codex, "item/commandExecution/requestApproval") => {
                let detail = string(params, "command").or_else(|| {
                    params
                        .pointer("/networkApprovalContext/host")
                        .and_then(Value::as_str)
                });
                (
                    PermissionKind::Command,
                    "Approve command execution".to_owned(),
                    detail.map(display),
                    Options::Codex,
                    (codex_callback_item(params).is_some()
                        && string(params, "command")
                            .is_some_and(|command| valid_text(command, 32 * 1024))
                        && plain_codex_approval(params))
                    .then(|| PermissionTool::Native("CodexBash".into())),
                )
            }
            (Provider::Codex, "item/fileChange/requestApproval") => {
                let detail = string(params, "reason").or_else(|| string(params, "grantRoot"));
                let concrete = current_session
                    && !self.seen.contains(&native_key)
                    && codex_callback_item(params)
                        .and_then(|item| self.codex_file_items.get_mut(item))
                        .is_some_and(std::mem::take);
                (
                    PermissionKind::FileChange,
                    "Approve file changes".to_owned(),
                    detail.map(display),
                    Options::Codex,
                    (concrete && plain_codex_approval(params))
                        .then(|| PermissionTool::Native("CodexFileChange".into())),
                )
            }
            (Provider::Codex, "item/tool/requestUserInput" | "tool/requestUserInput") => {
                // Fail closed for a mixed request or a malformed protection marker.
                let protected = params["questions"].as_array().is_some_and(|questions| {
                    questions.iter().any(|q| {
                        [
                            "isSecret",
                            "is_secret",
                            "isSensitive",
                            "sensitive",
                            "secret",
                        ]
                        .iter()
                        .any(|key| q.get(*key).is_some_and(|value| value != false))
                    })
                });
                let options = if protected {
                    Options::CodexProtectedQuestion
                } else if let Some(questions) = codex_questions(params) {
                    Options::CodexQuestion(questions)
                } else {
                    return Some(json!({"jsonrpc":"2.0","id":id,"result":{"answers":{}}}));
                };
                (
                    PermissionKind::Tool,
                    "Answer a provider question".into(),
                    None,
                    options,
                    None,
                )
            }
            // Kimi encodes one interactive question as a permission callback.
            (Provider::Acp, "session/request_permission")
                if params["toolCall"]["title"] == "AskUserQuestion" =>
            {
                let Some(question) = acp_question(params) else {
                    return Some(
                        json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}),
                    );
                };
                (
                    PermissionKind::Tool,
                    "Answer a provider question".into(),
                    None,
                    Options::AcpQuestion(question),
                    None,
                )
            }
            (Provider::Acp, "session/request_permission") => {
                let tool = &params["toolCall"];
                let kind = match tool["kind"].as_str() {
                    Some("execute") => PermissionKind::Command,
                    Some("edit" | "delete" | "move") => PermissionKind::FileChange,
                    _ => PermissionKind::Tool,
                };
                let title = string(tool, "title")
                    .map(display)
                    .unwrap_or_else(|| "Approve tool action".into());
                let mut allow_once = singleton_option(&params["options"], "allow_once");
                let reject_once = singleton_option(&params["options"], "reject_once");
                // A request without a stable tool identifier cannot carry
                // a user approval, even if it advertises an allow option.
                if string(tool, "toolCallId").is_none() {
                    allow_once = None;
                }
                (
                    kind,
                    title,
                    None,
                    Options::Acp {
                        allow_once,
                        reject_once,
                    },
                    None,
                )
            }
            _ => {
                return Some(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported provider callback"}}),
                );
            }
        };
        if self.stopping || !current_session || self.seen.len() >= MAX_CALLBACKS {
            return Some(options.response(id, PermissionChoice::Cancel));
        }
        if !self.seen.insert(native_key) {
            return None;
        }
        let fallback = options.response(id, PermissionChoice::Deny);
        self.offer(PermissionOffer {
            provider,
            kind,
            title,
            detail,
            native_id: id.clone(),
            options,
            tool,
        })
        .is_none()
        .then_some(fallback)
    }

    pub(crate) fn offer_codex_plan(&mut self, text: String) -> Option<PermissionId> {
        self.offer(PermissionOffer {
            provider: Provider::Codex,
            kind: PermissionKind::Plan,
            title: "Plan".into(),
            detail: None,
            native_id: Value::Null,
            options: Options::CodexPlan(text),
            tool: None,
        })
    }

    pub(crate) fn offer_mock_plan(&mut self) -> Option<PermissionId> {
        self.offer(PermissionOffer {
            provider: Provider::Mock,
            kind: PermissionKind::Plan,
            title: "Plan".into(),
            detail: Some("Review the proposed plan before implementation starts.".into()),
            native_id: Value::Null,
            options: Options::MockPlan,
            tool: None,
        })
    }

    pub(crate) fn offer_muse(
        &mut self,
        stage: MuseStage,
        detail: Option<String>,
    ) -> Option<PermissionId> {
        self.offer(PermissionOffer {
            provider: Provider::Muse,
            kind: PermissionKind::Tool,
            title: "Approve Muse tool use".into(),
            detail,
            native_id: Value::Null,
            options: Options::Muse(stage),
            tool: None,
        })
    }

    pub(crate) fn offer_muse_question(&mut self, stage: MuseQuestion) -> Option<PermissionId> {
        self.offer(PermissionOffer {
            provider: Provider::Muse,
            kind: PermissionKind::Tool,
            title: "Answer a Muse question".into(),
            detail: None,
            native_id: Value::Null,
            options: Options::MuseQuestion(stage),
            tool: None,
        })
    }

    pub(crate) fn dismiss(&mut self, id: PermissionId) {
        self.dismiss_with_reason(id, PermissionReason::ProviderEnded);
    }

    fn dismiss_with_reason(&mut self, id: PermissionId, reason: PermissionReason) {
        if let Some(item) = self.pending.remove(&id) {
            item.permit.send(PermissionEvent::Resolved {
                resolution: PermissionResolution {
                    id,
                    choice: PermissionChoice::Cancel,
                    reason,
                    message: None,
                },
            });
        }
    }

    fn offer(&mut self, offer: PermissionOffer) -> Option<PermissionId> {
        let PermissionOffer {
            provider,
            kind,
            title,
            detail,
            native_id,
            options,
            tool,
        } = offer;
        let listener = self.listener.as_ref()?;
        if self.stopping || listener.timeout.is_zero() || self.pending.len() >= MAX_PENDING {
            return None;
        }
        let request_permit = listener.events.clone().try_reserve_owned().ok()?;
        let resolution_permit = listener.events.clone().try_reserve_owned().ok()?;
        let normalized = PermissionId(uuid::Uuid::new_v4());
        let mut choices = Vec::with_capacity(3);
        if options.supports_allow() {
            choices.push(PermissionChoice::AllowOnce);
        }
        choices.extend([PermissionChoice::Deny, PermissionChoice::Cancel]);
        let accepts_input = options.accepts_input();
        let accepts_message = options.accepts_message();
        let questions = options.public_questions();
        let plan_text = options.plan_text().map(PlanText);
        self.pending.insert(
            normalized,
            Pending {
                when: Instant::now() + listener.timeout,
                native_id,
                options,
                permit: resolution_permit,
            },
        );
        request_permit.send(PermissionEvent::Requested {
            request: PermissionRequest {
                id: normalized,
                provider,
                kind,
                title,
                detail,
                choices,
                accepts_input,
                accepts_message,
                questions,
                plan_text,
                tool,
            },
        });
        Some(normalized)
    }

    pub(crate) fn resolve(
        &mut self,
        id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<Settlement, ProviderError> {
        let choice = decision.choice;
        let item = self
            .pending
            .get(&id)
            .ok_or(ProviderError::UnknownPermission)?;
        if item.when <= Instant::now() || !self.interactive() {
            return Err(ProviderError::UnknownPermission);
        }
        if choice == PermissionChoice::AllowOnce && !item.options.supports_allow() {
            return Err(ProviderError::UnsupportedPermissionChoice);
        }
        if decision.has_input() && !item.options.accepts_input()
            || decision.has_message() && !item.options.accepts_message()
        {
            return Err(ProviderError::UnsupportedPermissionOptions);
        }
        let answers = match (&item.options, choice) {
            (Options::CodexQuestion(questions), PermissionChoice::AllowOnce) => {
                Some(codex_answers(questions, decision.input.as_ref())?)
            }
            _ => None,
        };
        let native_frame = match (&item.options, choice) {
            (Options::AcpQuestion(question), PermissionChoice::AllowOnce) => {
                let answer = decision
                    .input
                    .as_ref()
                    .and_then(Value::as_object)
                    .filter(|value| value.len() == 1)
                    .and_then(|value| value.get("answers"))
                    .and_then(Value::as_object)
                    .filter(|value| value.len() == 1)
                    .and_then(|value| value.get(&question.header))
                    .and_then(Value::as_str)
                    .ok_or(ProviderError::InvalidPermissionAnswers)?;
                let index = question
                    .choices
                    .iter()
                    .position(|choice| choice == answer)
                    .ok_or(ProviderError::InvalidPermissionAnswers)?;
                Some(json!({"jsonrpc":"2.0","id":item.native_id,"result":{
                    "outcome":{"outcome":"selected","optionId":format!("q0_opt_{index}")}
                }}))
            }

            (Options::MuseQuestion(stage), PermissionChoice::AllowOnce) => {
                Some(stage.answer(decision.input.as_ref())?)
            }
            (Options::MuseQuestion(stage), _) => Some(stage.cancel(decision.message.as_deref())),
            (Options::Claude(stage), _) => Some(stage.decision(
                &item.native_id,
                choice,
                decision.input.as_ref(),
                decision.message.as_deref(),
            )?),
            _ => None,
        };
        let mut settlement = self
            .settle_with(id, choice, PermissionReason::Explicit, native_frame)
            .expect("validated pending request");
        if let Some(answers) = answers {
            settlement.frame["result"] = answers;
        }
        settlement.resolution.message = decision.message;
        Ok(settlement)
    }

    pub(crate) fn expire(&mut self) -> Vec<Settlement> {
        let now = Instant::now();
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(id, p)| (p.when <= now).then_some(*id))
            .collect();
        ids.into_iter()
            .filter_map(|id| self.settle(id, PermissionChoice::Deny, PermissionReason::Timeout))
            .collect()
    }

    pub(crate) fn cancel_all(&mut self, reason: PermissionReason) -> Vec<Settlement> {
        let choice = match reason {
            PermissionReason::NoListener => PermissionChoice::Deny,
            _ => {
                self.stopping = true;
                PermissionChoice::Cancel
            }
        };
        let ids: Vec<_> = self.pending.keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| self.settle(id, choice, reason))
            .collect()
    }

    fn settle(
        &mut self,
        id: PermissionId,
        choice: PermissionChoice,
        reason: PermissionReason,
    ) -> Option<Settlement> {
        self.settle_with(id, choice, reason, None)
    }

    fn settle_with(
        &mut self,
        id: PermissionId,
        choice: PermissionChoice,
        reason: PermissionReason,
        frame: Option<Value>,
    ) -> Option<Settlement> {
        let p = self.pending.remove(&id)?;
        Some(Settlement {
            frame: frame.unwrap_or_else(|| p.options.response(&p.native_id, choice)),
            resolution: PermissionResolution {
                id,
                choice,
                reason,
                message: None,
            },
            permit: Some(p.permit),
        })
    }
}

impl Drop for Permissions {
    fn drop(&mut self) {
        for (id, p) in self.pending.drain() {
            p.permit.send(PermissionEvent::Resolved {
                resolution: PermissionResolution {
                    id,
                    choice: PermissionChoice::Cancel,
                    reason: PermissionReason::ProviderEnded,
                    message: None,
                },
            });
        }
    }
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.trim().is_empty())
}

fn codex_id<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    string(params, key)
        .filter(|id| id.len() <= 512 && id.trim() == *id && !id.chars().any(char::is_control))
}

fn codex_callback_item(params: &Value) -> Option<&str> {
    codex_id(params, "threadId")?;
    codex_id(params, "turnId")?;
    codex_id(params, "itemId")
}

fn plain_codex_approval(params: &Value) -> bool {
    // A concrete shell command or patch is not evidence for a broader grant.
    [
        "networkApprovalContext",
        "additionalPermissions",
        "proposedExecpolicyAmendment",
        "proposedNetworkPolicyAmendments",
        "grantRoot",
    ]
    .iter()
    .all(|key| params[*key].is_null())
}

fn concrete_file_item(item: &Value) -> bool {
    item["type"] == "fileChange"
        && item["status"] == "inProgress"
        && item["changes"].as_array().is_some_and(|changes| {
            !changes.is_empty()
                && changes.len() <= 128
                && changes.iter().all(|change| {
                    string(change, "path").is_some_and(|path| {
                        path.len() <= 8192 && !path.chars().any(char::is_control)
                    }) && matches!(
                        change["kind"]["type"].as_str(),
                        Some("add" | "delete" | "update")
                    ) && string(change, "diff").is_some()
                })
        })
}

fn display(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(2048).collect()
}

fn singleton_option(options: &Value, kind: &str) -> Option<String> {
    let options = options.as_array()?;
    if options.len() > 32 {
        return None;
    }
    let mut candidates = options.iter().filter(|item| item["kind"] == kind);
    let name = string(candidates.next()?, "optionId")?;
    if name.len() > 256
        || candidates.next().is_some()
        || options
            .iter()
            .filter(|item| item["optionId"] == name)
            .count()
            != 1
    {
        return None;
    }
    Some(name.to_owned())
}
