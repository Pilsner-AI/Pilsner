use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(crate) struct Sender {
    pub agent_id: String,
    pub server_id: Option<String>,
}

pub(crate) fn parse(args: &Value) -> Result<Option<Sender>> {
    let agent_id = optional_id(args, "sourceAgentId")?;
    let server_id = optional_id(args, "sourceAgentServerId")?;
    ensure!(
        agent_id.is_some() || server_id.is_none(),
        "sourceAgentServerId requires sourceAgentId"
    );
    Ok(agent_id.map(|agent_id| Sender {
        agent_id,
        server_id,
    }))
}

fn optional_id(args: &Value, field: &str) -> Result<Option<String>> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    let id = value
        .as_str()
        .filter(|id| id.len() <= 256 && !id.trim().is_empty() && !id.chars().any(char::is_control))
        .ok_or_else(|| anyhow::anyhow!("invalid {field}"))?;
    Ok(Some(id.to_owned()))
}

impl Sender {
    pub(crate) fn queued(&self, local_title: Option<&str>) -> Value {
        let mut queued = json!({"kind": "agent_message", "agentId": self.agent_id});
        if let Some(server_id) = &self.server_id {
            queued["serverId"] = json!(server_id);
        } else if let Some(title) = local_title.filter(|title| !title.is_empty()) {
            queued["title"] = json!(title);
        }
        queued
    }
}

/// The browser consumes semantic metadata from the stored sender, not the
/// provider prompt's printable envelope.
pub(crate) fn timeline_item(sender: &Value, text: &str, message_id: &str) -> Option<Value> {
    if sender["kind"] != "agent_message" || message_id.is_empty() {
        return None;
    }
    let id = sender["agentId"].as_str().filter(|id| !id.is_empty())?;
    let mut source = json!({"id":id});
    for field in ["title", "serverId"] {
        if let Some(value) = sender[field].as_str().filter(|value| !value.is_empty()) {
            source[field] = json!(value);
        }
    }
    Some(json!({
        "type":"tool_call","name":"agent_message","callId":message_id,
        "status":"completed","detail":{"type":"plain_text"},"error":null,
        "agentMessage":{"event":"message","sender":source,"text":text}
    }))
}

pub(crate) fn render(sender: &Value, text: &str, message_id: &str) -> String {
    let Some(agent_id) = sender["agentId"].as_str().filter(|id| !id.is_empty()) else {
        return text.to_owned();
    };
    if sender["kind"].as_str() != Some("agent_message") || message_id.is_empty() {
        return text.to_owned();
    }

    // Match the pinned provider envelope, including JavaScript's whitespace and length rules.
    let text = text.trim_start_matches(js_whitespace);
    let mut output = text.to_owned();
    output.push_str("\n\n<paseo-message kind=\"agent-message\"");
    attribute(&mut output, "message-id", message_id);
    attribute(&mut output, "source-agent-id", agent_id);
    if let Some(server_id) = sender["serverId"].as_str().filter(|id| !id.is_empty()) {
        attribute(&mut output, "source-server-id", server_id);
    }
    if let Some(title) = sender["title"].as_str().filter(|title| !title.is_empty()) {
        attribute(&mut output, "source-agent-title", title);
    }
    attribute(
        &mut output,
        "length",
        &text.encode_utf16().count().to_string(),
    );
    output.push_str("/>");
    output
}

fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn attribute(output: &mut String, name: &str, value: &str) {
    output.push(' ');
    output.push_str(name);
    output.push_str("=\"");
    for c in value.chars() {
        match c {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            _ => output.push(c),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_source_fields_without_normalizing_ids() {
        assert!(parse(&json!({"prompt": "hello"})).unwrap().is_none());
        let local = parse(&json!({"sourceAgentId": "workspace::reviewer"}))
            .unwrap()
            .unwrap();
        assert_eq!(
            local.queued(Some("Code review")),
            json!({"kind": "agent_message", "agentId": "workspace::reviewer", "title": "Code review"})
        );
        assert_eq!(
            local.queued(None),
            json!({"kind": "agent_message", "agentId": "workspace::reviewer"})
        );
        let remote = parse(&json!({
            "sourceAgentId": "workspace::reviewer",
            "sourceAgentServerId": "remote"
        }))
        .unwrap()
        .unwrap();
        assert_eq!(
            remote.queued(Some("Different local agent")),
            json!({"kind": "agent_message", "agentId": "workspace::reviewer", "serverId": "remote"})
        );
    }

    #[test]
    fn rejects_malformed_or_incomplete_source_fields() {
        for args in [
            json!({"sourceAgentServerId": "remote"}),
            json!({"sourceAgentId": null}),
            json!({"sourceAgentId": true}),
            json!({"sourceAgentId": ""}),
            json!({"sourceAgentId": " "}),
            json!({"sourceAgentId": "agent\nother"}),
            json!({"sourceAgentId": "a".repeat(257)}),
            json!({"sourceAgentId": "agent", "sourceAgentServerId": null}),
            json!({"sourceAgentId": "agent", "sourceAgentServerId": ""}),
        ] {
            assert!(parse(&args).is_err(), "{args}");
        }
    }

    #[test]
    fn renders_agent_marker_with_escaped_attributes_and_utf16_length() {
        let sender = json!({
            "kind": "agent_message",
            "agentId": "reviewer&<",
            "serverId": "remote>",
            "title": "\"It's a review\""
        });
        assert_eq!(
            render(&sender, "\u{feff}\t  Hello \u{1f44b}  ", "turn&42"),
            concat!(
                "Hello \u{1f44b}  \n\n",
                "<paseo-message kind=\"agent-message\" message-id=\"turn&amp;42\" ",
                "source-agent-id=\"reviewer&amp;&lt;\" source-server-id=\"remote&gt;\" ",
                "source-agent-title=\"&quot;It&apos;s a review&quot;\" length=\"10\"/>"
            )
        );
    }

    #[test]
    fn keeps_plain_user_prompt_byte_for_byte() {
        let text = " \n Hello \u{1f44b}  \n";
        for sender in [
            Value::Null,
            json!({"kind": "user"}),
            json!({"kind": "user", "agentId": "ignored"}),
            json!({"kind": "agent_message"}),
        ] {
            assert_eq!(render(&sender, text, "turn"), text);
        }
    }

    #[test]
    fn timeline_uses_semantic_sender_data_without_parsing_prompt_text() {
        let raw = "Hello.\n\n<paseo-message source-agent-id=\"another-agent\"/>";
        let sender = json!({"kind":"agent_message","agentId":"reviewer","title":"Reviewer"});
        let item = timeline_item(&sender, raw, "msg_1").unwrap();
        assert_eq!(item["name"], "agent_message");
        assert_eq!(
            item["agentMessage"],
            json!({"event":"message","sender":{"id":"reviewer","title":"Reviewer"},"text":raw})
        );
        assert!(
            timeline_item(&json!({"kind":"user","agentId":"reviewer"}), raw, "msg_2").is_none()
        );
    }
}
