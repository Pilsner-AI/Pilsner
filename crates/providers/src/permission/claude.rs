//! Claude stream-json permission callbacks; native input stays in the pending entry.
use super::{
    MAX_CALLBACKS, Options, PermissionChoice, PermissionOffer, PermissionQuestions,
    PermissionReason, Permissions, PublicQuestion, valid_text,
};
use crate::{Provider, ProviderError, permission::PermissionKind};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

#[derive(PartialEq)]
pub(super) struct ClaudePermission {
    tool: String,
    tool_use: String,
    input: Value,
    questions: Option<PermissionQuestions>,
    trusted_plan_tool: bool,
}

impl ClaudePermission {
    fn parse(request: &Value) -> Option<Self> {
        let tool = identity(&request["tool_name"])?;
        let tool_use = identity(&request["tool_use_id"])?;
        let input = &request["input"];
        if !input.is_object() || serde_json::to_vec(input).ok()?.len() > 64 * 1024 {
            return None;
        }
        let trusted_plan_tool = tool == "ExitPlanMode" && request["mcp_server"].is_null();
        let displayed_plan = trusted_plan_tool
            && input["plan"]
                .as_str()
                .is_some_and(|text| valid_text(text, 32 * 1024));
        let questions = if tool == "AskUserQuestion" {
            if !request["mcp_server"].is_null() {
                return None;
            }
            Some(parse_questions(input)?)
        } else {
            if !displayed_plan
                && request
                    .get("requires_user_interaction")
                    .is_some_and(|value| value != false)
            {
                // The generic tool card cannot reproduce the required interaction.
                return None;
            }
            None
        };
        Some(Self {
            tool: tool.into(),
            tool_use: tool_use.into(),
            input: input.clone(),
            questions,
            trusted_plan_tool,
        })
    }

    pub(super) fn plan_text(&self) -> Option<&str> {
        if !self.trusted_plan_tool {
            return None;
        }
        self.input["plan"]
            .as_str()
            .filter(|text| valid_text(text, 32 * 1024))
    }

    pub(super) fn questions(&self) -> Option<PermissionQuestions> {
        self.questions.clone()
    }

    pub(super) fn accepts_input(&self) -> bool {
        matches!(self.questions, Some(PermissionQuestions::Public(_)))
    }

    pub(super) fn supports_allow(&self) -> bool {
        !matches!(self.questions, Some(PermissionQuestions::Protected))
    }

    pub(super) fn decision(
        &self,
        id: &Value,
        choice: PermissionChoice,
        input: Option<&Value>,
        message: Option<&str>,
    ) -> Result<Value, ProviderError> {
        if choice != PermissionChoice::AllowOnce {
            return Ok(deny(
                id,
                &self.tool_use,
                message.unwrap_or("Permission declined"),
            ));
        }
        let mut updated = self.input.clone();
        if let Some(PermissionQuestions::Public(questions)) = &self.questions {
            let answers = answers(questions, input)?;
            updated["answers"] = Value::Object(answers);
        } else if self.questions.is_some() {
            return Err(ProviderError::UnsupportedPermissionChoice);
        }
        Ok(response(
            id,
            json!({"behavior":"allow","toolUseID":self.tool_use,"updatedInput":updated}),
        ))
    }
}

impl Permissions {
    pub(crate) fn claude_servers_ready(&mut self, servers: &Value) {
        if let Some(servers) = servers.as_object() {
            self.claude_servers = servers.keys().cloned().collect();
        }
    }

    fn claude_tool(&self, request: &Value) -> Option<super::PermissionTool> {
        // Claude asks the host per call for dynamic servers. A one-shot host
        // decision never writes an allow rule back into Claude's settings.
        let origin = &request["mcp_server"];
        let server = identity(&origin["name"])?;
        if origin["source"] != "dynamic"
            || !self.claude_servers.contains(server)
            || server.contains("__")
            || request
                .get("server_policy_ask_only")
                .is_some_and(|v| !v.is_boolean())
            || request.get("classifier_approvable").is_some()
            || request.get("matched_ask_rule").is_some()
            || request.get("decision_reason_type").is_some()
            || request.get("agent_id").is_some()
            || request.get("default_to_no").is_some_and(|v| v != false)
            || request
                .get("requires_user_interaction")
                .is_some_and(|v| v != false)
            || !request["blocked_path"].is_null()
        {
            return None;
        }
        let tool = identity(&request["tool_name"])?.strip_prefix(&format!("mcp__{server}__"))?;
        if tool.is_empty()
            || tool.contains("__")
            || ![server, tool].iter().all(|part| {
                part.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            })
        {
            return None;
        }
        Some(super::PermissionTool::Mcp {
            server: server.into(),
            tool: tool.into(),
        })
    }

    pub(crate) fn claude_control(&mut self, frame: &Value) -> Result<Option<Value>, ProviderError> {
        let native_id = &frame["request_id"];
        let id = identity(native_id)
            .ok_or_else(|| protocol("Claude sent an invalid permission callback ID"))?;
        let key = format!("claude:{id}");
        let pending = self.pending.iter().find_map(|(local, item)| {
            (item.native_id == *native_id && matches!(item.options, Options::Claude(_)))
                .then_some(*local)
        });
        let method = frame["type"].as_str();
        if method == Some("control_cancel_request") {
            self.mark_claude_callback(key)?;
            if let Some(local) = pending {
                self.dismiss_with_reason(local, PermissionReason::Cancelled);
            }
            return Ok(None);
        }
        let request = &frame["request"];
        if !self.mark_claude_callback(key)? {
            if let Some(local) = pending {
                let Options::Claude(previous) = &self.pending[&local].options else {
                    unreachable!();
                };
                if request["subtype"] != "can_use_tool"
                    || ClaudePermission::parse(request).as_ref() != Some(previous)
                {
                    self.dismiss_with_reason(local, PermissionReason::ProviderEnded);
                    return Ok(Some(error_response(
                        native_id,
                        "Conflicting Claude permission request",
                    )));
                }
            }
            return Ok(None);
        }
        if request["subtype"] != "can_use_tool" {
            return Ok(Some(error_response(
                native_id,
                "Unsupported Claude control request",
            )));
        }
        let Some(tool_use) = identity(&request["tool_use_id"]) else {
            return Ok(Some(error_response(
                native_id,
                "Invalid Claude tool identity",
            )));
        };
        let fallback = deny(native_id, tool_use, "Permission unavailable");
        let Some(stage) = ClaudePermission::parse(request) else {
            return Ok(Some(fallback));
        };
        if self.pending.values().any(|pending| {
            matches!(&pending.options, Options::Claude(other) if other.tool_use == stage.tool_use)
        }) {
            return Ok(Some(fallback));
        }
        let kind = match stage.tool.as_str() {
            "Bash" | "PowerShell" => PermissionKind::Command,
            "Edit" | "Write" | "NotebookEdit" => PermissionKind::FileChange,
            "ExitPlanMode" if stage.trusted_plan_tool => PermissionKind::Plan,
            _ => PermissionKind::Tool,
        };
        let (title, detail) = if stage.questions.is_some() {
            ("Answer a Claude question".into(), None)
        } else if kind == PermissionKind::Plan {
            (
                "Plan".into(),
                Some("Review the proposed plan before implementation starts.".into()),
            )
        } else {
            (
                "Approve Claude tool use".into(),
                safe_tool_display(&stage.tool),
            )
        };
        Ok(self
            .offer(PermissionOffer {
                provider: Provider::Claude,
                kind,
                title,
                detail,
                native_id: native_id.clone(),
                options: Options::Claude(stage),
                tool: self.claude_tool(request),
            })
            .is_none()
            .then_some(fallback))
    }

    fn mark_claude_callback(&mut self, key: String) -> Result<bool, ProviderError> {
        if self.seen.contains(&key) {
            return Ok(false);
        }
        if self.seen.len() >= MAX_CALLBACKS {
            return Err(protocol("Claude exceeded the permission callback limit"));
        }
        self.seen.insert(key);
        Ok(true)
    }
}

fn parse_questions(input: &Value) -> Option<PermissionQuestions> {
    let rows = input["questions"]
        .as_array()
        .filter(|rows| (1..=16).contains(&rows.len()))?;
    if protected(input) || rows.iter().any(protected) {
        return Some(PermissionQuestions::Protected);
    }
    let mut headers = HashSet::new();
    let mut texts = HashSet::new();
    let mut questions = Vec::with_capacity(rows.len());
    for row in rows {
        let header = row["header"].as_str().filter(|s| public_text(s, 256))?;
        let question = row["question"].as_str().filter(|s| public_text(s, 1024))?;
        if !headers.insert(header) || !texts.insert(question) {
            return None;
        }
        let multiple = match row.get("multiSelect") {
            Some(Value::Bool(value)) => *value,
            Some(_) => return None,
            None => false,
        };
        let options = match row.get("options") {
            None | Some(Value::Null) => &[][..],
            Some(options) => options
                .as_array()
                .filter(|options| options.len() <= 16)?
                .as_slice(),
        };
        let mut labels = HashSet::new();
        let mut choices = Vec::with_capacity(options.len());
        for option in options {
            let label = option["label"].as_str().filter(|s| public_text(s, 128))?;
            if !labels.insert(label) {
                return None;
            }
            choices.push(label.into());
        }
        questions.push(PublicQuestion {
            header: header.into(),
            question: question.into(),
            choices,
            multiple,
        });
    }
    Some(PermissionQuestions::Public(questions))
}

fn answers(
    questions: &[PublicQuestion],
    input: Option<&Value>,
) -> Result<Map<String, Value>, ProviderError> {
    let invalid = || ProviderError::InvalidPermissionAnswers;
    let supplied = input
        .and_then(Value::as_object)
        .filter(|m| m.len() == 1)
        .and_then(|m| m.get("answers"))
        .and_then(Value::as_object)
        .filter(|m| m.len() == questions.len())
        .ok_or_else(invalid)?;
    let mut mapped = Map::new();
    for question in questions {
        // Claude accepts free text in addition to its listed choices.
        let answer = supplied
            .get(&question.header)
            .and_then(Value::as_str)
            .filter(|s| valid_text(s, 2048))
            .ok_or_else(invalid)?;
        mapped.insert(question.question.clone(), json!(answer));
    }
    Ok(mapped)
}

fn protected(input: &Value) -> bool {
    [
        "isSecret",
        "is_secret",
        "isSensitive",
        "sensitive",
        "secret",
    ]
    .iter()
    .any(|key| input.get(key).is_some_and(|value| value != false))
}

fn public_text(input: &str, limit: usize) -> bool {
    valid_text(input, limit)
        && !input
            .chars()
            .any(|ch| matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn identity(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty() && id.len() <= 256 && id.trim() == *id && !id.chars().any(char::is_control)
    })
}

fn safe_tool_display(tool: &str) -> Option<String> {
    (tool.len() <= 80
        && tool
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)))
    .then(|| format!("Tool: {tool}"))
}

fn response(id: &Value, result: Value) -> Value {
    json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":result}})
}

fn deny(id: &Value, tool_use: &str, message: &str) -> Value {
    response(
        id,
        json!({"behavior":"deny","toolUseID":tool_use,"message":message}),
    )
}

fn error_response(id: &Value, message: &str) -> Value {
    json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":message}})
}

fn protocol(message: &'static str) -> ProviderError {
    ProviderError::Protocol(message.into())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::{PermissionDecision, PermissionEvent, PermissionListener};
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn callback(id: &str, tool: &str, input: Value) -> Value {
        json!({"type":"control_request","request_id":id,"request":{"subtype":"can_use_tool",
            "tool_name":tool,"tool_use_id":format!("use-{id}"),"input":input,
            "title":"PRIVATE-TITLE","blocked_path":"PRIVATE-PATH"}})
    }

    fn setup(duration: Duration) -> (Permissions, mpsc::Receiver<PermissionEvent>) {
        let (tx, rx) = mpsc::channel(16);
        (
            Permissions::new(Some(PermissionListener::new(tx, duration))),
            rx,
        )
    }

    #[test]
    fn mcp_preapproval_requires_the_exact_activated_server_and_native_provenance() {
        let (mut state, _) = setup(Duration::from_secs(5));
        let mut req = json!({"tool_name":"mcp__pilsner_hub_trigger__reply","server_policy_ask_only":true,
            "mcp_server":{"name":"pilsner_hub_trigger","source":"dynamic"}});
        assert!(state.claude_tool(&req).is_none());
        state.claude_servers_ready(&json!({"pilsner_hub_trigger":{}}));
        assert!(
            matches!(state.claude_tool(&req), Some(super::super::PermissionTool::Mcp {server, tool})
            if server == "pilsner_hub_trigger" && tool == "reply")
        );
        for patch in [
            json!({"mcp_server":{"name":"pilsner_hub_trigger","source":"project"}}),
            json!({"mcp_server":{"name":"other","source":"dynamic"}}),
            json!({"tool_name":"mcp__pilsner_hub_trigger__other__reply"}),
            json!({"tool_name":"mcp__other__reply"}),
            json!({"server_policy_ask_only":"true"}),
            json!({"matched_ask_rule":{"source":"project"}}),
            json!({"classifier_approvable":false}),
            json!({"decision_reason_type":"classifier"}),
            json!({"agent_id":"child"}),
            json!({"requires_user_interaction":true}),
            json!({"blocked_path":"/tmp"}),
        ] {
            let mut changed = req.clone();
            changed
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(state.claude_tool(&changed).is_none());
        }
        req.as_object_mut().unwrap().remove("mcp_server");
        assert!(state.claude_tool(&req).is_none());
    }

    fn requested(rx: &mut mpsc::Receiver<PermissionEvent>) -> crate::PermissionRequest {
        let PermissionEvent::Requested { request } = rx.try_recv().unwrap() else {
            panic!("missing permission request");
        };
        request
    }

    #[tokio::test]
    async fn exit_plan_approval_restores_native_input_without_serializing_it() {
        let (mut state, mut events) = setup(Duration::from_secs(1));
        let input = json!({"plan":"# Private fixture plan", "private":"PRIVATE-INPUT"});
        let frame = callback("plan", "ExitPlanMode", input.clone());
        assert!(state.claude_control(&frame).unwrap().is_none());
        let local = requested(&mut events);
        assert_eq!(local.kind, PermissionKind::Plan);
        assert_eq!(local.plan_text(), Some("# Private fixture plan"));
        assert!(!local.accepts_input);
        let wire = serde_json::to_string(&local).unwrap();
        assert!(!wire.contains("Private fixture plan") && !wire.contains("PRIVATE-INPUT"));
        let decision = state
            .resolve(local.id, PermissionChoice::AllowOnce.into())
            .unwrap();
        assert_eq!(
            decision.frame["response"]["response"]["updatedInput"],
            input
        );
        assert_eq!(decision.frame["response"]["response"]["behavior"], "allow");
        decision.delivered();
        assert!(matches!(
            events.try_recv().unwrap(),
            PermissionEvent::Resolved { .. }
        ));

        let mut mimicked = callback("mcp", "ExitPlanMode", json!({"plan":"not trusted"}));
        mimicked["request"]["mcp_server"] = json!("test");
        assert!(state.claude_control(&mimicked).unwrap().is_none());
        let local = requested(&mut events);
        assert_ne!(local.kind, PermissionKind::Plan);
        assert!(local.plan_text().is_none());
    }

    #[tokio::test]
    async fn explicit_answer_translates_headers_and_never_leaks_input_to_events() {
        let (mut state, mut events) = setup(Duration::from_secs(1));
        let input = json!({"questions":[
            {"header":"Color", "question":"Which color?", "options":[{"label":"Blue","description":"PRIVATE-DESC"}]},
            {"header":"Note", "question":"Any note?", "multiSelect":false}
        ],"private":"PRIVATE-INPUT"});
        let frame = callback("first", "AskUserQuestion", input.clone());
        assert!(state.claude_control(&frame).unwrap().is_none());
        let local = requested(&mut events);
        assert!(local.tool().is_none() && local.accepts_input && local.accepts_message);
        let serialized = serde_json::to_string(&local).unwrap();
        assert!(
            !serialized.contains("PRIVATE-")
                && !serialized.contains("Which color?")
                && !serialized.contains("use-first")
        );
        let Some(PermissionQuestions::Public(questions)) = &local.questions else {
            panic!("missing public questions");
        };
        assert_eq!(
            serde_json::to_value(&questions[0]).unwrap(),
            json!({
                "header":"Color","question":"Which color?","choices":["Blue"],"multiple":false
            })
        );
        assert!(state.claude_control(&frame).unwrap().is_none() && events.try_recv().is_err());
        for invalid in [
            None,
            Some(json!({"answers":{"Color":"Blue"}})),
            Some(json!({"answers":{"Color":"Blue","Note":""}})),
            Some(json!({"answers":{"Color":"Blue","Note":4}})),
            Some(json!({"answers":{"Which color?":"Blue","Note":"green"}})),
            Some(json!({"answers":{"Color":"Blue","Note":"green"},"questions":[]})),
        ] {
            assert!(matches!(
                state.resolve(
                    local.id,
                    PermissionDecision::new(PermissionChoice::AllowOnce, invalid, None).unwrap()
                ),
                Err(ProviderError::InvalidPermissionAnswers)
            ));
        }
        let input = json!({"answers":{"Color":"Blue","Note":"PRIVATE-ANSWER"}});
        let settlement = state
            .resolve(
                local.id,
                PermissionDecision::new(PermissionChoice::AllowOnce, Some(input), None).unwrap(),
            )
            .unwrap();
        let answer = &settlement.frame["response"];
        assert_eq!(answer["request_id"], "first");
        assert_eq!(answer["subtype"], "success");
        assert_eq!(answer["response"]["toolUseID"], "use-first");
        assert_eq!(answer["response"]["behavior"], "allow");
        assert_eq!(
            answer["response"]["updatedInput"]["private"],
            "PRIVATE-INPUT"
        );
        assert_eq!(
            answer["response"]["updatedInput"]["answers"],
            json!({"Which color?":"Blue","Any note?":"PRIVATE-ANSWER"})
        );
        settlement.delivered();
        let settled = events.try_recv().unwrap();
        assert!(
            !serde_json::to_string(&settled)
                .unwrap()
                .contains("PRIVATE-")
        );
        assert!(state.claude_control(&frame).unwrap().is_none());
        assert!(matches!(
            state.resolve(local.id, PermissionChoice::Deny.into()),
            Err(ProviderError::UnknownPermission)
        ));
    }

    #[tokio::test]
    async fn callbacks_withdraw_conflict_or_deny_without_forwarding_private_inputs() {
        let (mut state, mut events) = setup(Duration::from_secs(1));
        let first = callback("first", "Bash", json!({"command":"PRIVATE-COMMAND"}));
        assert!(state.claude_control(&first).unwrap().is_none());
        let local = requested(&mut events);
        assert!(local.tool().is_none() && !local.accepts_input);
        assert!(!serde_json::to_string(&local).unwrap().contains("PRIVATE-"));
        let cancel = json!({"type":"control_cancel_request","request_id":"first"});
        assert!(state.claude_control(&cancel).unwrap().is_none());
        assert!(
            matches!(events.try_recv().unwrap(), PermissionEvent::Resolved { resolution }
                if resolution.id == local.id && resolution.reason == PermissionReason::Cancelled)
        );
        assert!(state.claude_control(&first).unwrap().is_none());

        let first = callback("second", "Read", json!({"path":"PRIVATE-ONE"}));
        assert!(state.claude_control(&first).unwrap().is_none());
        let local = requested(&mut events);
        let conflict = callback("second", "Read", json!({"path":"PRIVATE-TWO"}));
        let refused = state.claude_control(&conflict).unwrap().unwrap();
        assert_eq!(refused["response"]["subtype"], "error");
        assert!(!refused.to_string().contains("PRIVATE-"));
        assert!(matches!(
            state.resolve(local.id, PermissionChoice::AllowOnce.into()),
            Err(ProviderError::UnknownPermission)
        ));

        let protected = callback(
            "protected",
            "AskUserQuestion",
            json!({"questions":[
                {"header":"PRIVATE-HEADER","question":"PRIVATE-QUESTION","isSecret":true}
            ]}),
        );
        assert!(state.claude_control(&protected).unwrap().is_none());
        let _conflict_resolution = events.try_recv().unwrap();
        let local = requested(&mut events);
        assert_eq!(local.questions, Some(PermissionQuestions::Protected));
        assert!(!local.choices.contains(&PermissionChoice::AllowOnce));
        let settlement = state
            .resolve(
                local.id,
                PermissionDecision::new(
                    PermissionChoice::Deny,
                    None,
                    Some("Declined by operator".into()),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(
            settlement.frame["response"]["response"],
            json!({
                "behavior":"deny","toolUseID":"use-protected","message":"Declined by operator"
            })
        );
    }

    #[tokio::test]
    async fn duplicate_question_headers_and_unavailable_listener_fail_closed() {
        let (mut state, mut events) = setup(Duration::from_nanos(1));
        let malformed = callback(
            "ambiguous",
            "AskUserQuestion",
            json!({"questions":[
                {"header":"Same","question":"One?"},{"header":"Same","question":"Two?"}
            ]}),
        );
        assert_eq!(
            state.claude_control(&malformed).unwrap().unwrap()["response"]["response"]["behavior"],
            "deny"
        );
        assert!(events.try_recv().is_err());
        let frame = callback("expires", "Read", json!({"path":"PRIVATE-PATH"}));
        assert!(state.claude_control(&frame).unwrap().is_none());
        let local = requested(&mut events);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let mut expired = state.expire();
        assert_eq!(expired.len(), 1);
        let settled = expired.pop().unwrap();
        assert_eq!(settled.frame["response"]["response"]["behavior"], "deny");
        settled.delivered();
        assert!(
            matches!(events.try_recv().unwrap(), PermissionEvent::Resolved { resolution }
                if resolution.id == local.id && resolution.reason == PermissionReason::Timeout)
        );
        let mut unobserved = Permissions::new(None);
        let denial = unobserved.claude_control(&frame).unwrap().unwrap();
        assert_eq!(denial["response"]["response"]["behavior"], "deny");
        assert!(!denial.to_string().contains("PRIVATE-"));
        assert!(unobserved.claude_control(&frame).unwrap().is_none());
    }
}
