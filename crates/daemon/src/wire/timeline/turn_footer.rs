use super::{Event, ItemCapabilities, Value, item, json};

/// Keep only the two candidate cursors while streaming. A page boundary may
/// separate the final visible row from the turn's completion event.
#[derive(Default)]
pub(crate) struct TurnFooter {
    assistant: Option<i64>,
    trailing_tool: Option<i64>,
}

impl TurnFooter {
    pub(crate) fn observe(&mut self, row: &Event, provider: &str) {
        match row.kind.as_str() {
            "text_delta" | "assistant_message" | "handled_assistant_message" => {
                self.assistant = Some(row.seq);
            }
            "native" => {
                let Some(entry) = item(row, ItemCapabilities::default(), provider, false) else {
                    return;
                };
                match entry["type"].as_str() {
                    Some("assistant_message") => self.assistant = Some(row.seq),
                    Some("tool_call") => self.trailing_tool = Some(row.seq),
                    _ => self.trailing_tool = None,
                }
            }
            "tool_call" => self.trailing_tool = Some(row.seq),
            "reasoning_delta" | "todo" | "notification" => self.trailing_tool = None,
            _ => {}
        }
    }

    pub(crate) fn complete(&self, data: &mut Value, model: &Value) {
        let mut metrics = Vec::new();
        if let Some(name) = model.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            metrics.push(json!({"label":"Model","value":name}));
        }
        for (field, label) in [
            ("inputTokens", "Input tokens"),
            ("cachedInputTokens", "Cached input tokens"),
            ("outputTokens", "Output tokens"),
        ] {
            if let Some(count) = data["usage"][field].as_u64() {
                metrics.push(json!({"label":label,"value":count.to_string()}));
            }
        }
        if !metrics.is_empty() {
            data["metrics"] = Value::Array(metrics);
            if let Some(seq) = self.assistant.or(self.trailing_tool) {
                data["metricAnchorSeq"] = json!(seq);
            }
        }
    }
}
