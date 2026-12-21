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
}

impl ClaudePermission {
    fn parse(request: &Value) -> Option<Self> {
        let tool = identity(&request["tool_name"])?;
        let tool_use = identity(&request["tool_use_id"])?;
        let input = &request["input"];
        if !input.is_object() || serde_json::to_vec(input).ok()?.len() > 64 * 1024 {
            return None;
        }
        let questions = if tool == "AskUserQuestion" {
            if !request["mcp_server"].is_null() {
                return None;
            }
            Some(parse_questions(input)?)
        } else {
            if request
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
        })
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
            _ => PermissionKind::Tool,
        };
        let (title, detail) = if stage.questions.is_some() {
            ("Answer a Claude question".into(), None)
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
                tool: None,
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
