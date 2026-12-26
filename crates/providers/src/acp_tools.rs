//! Retain the bounded display fields needed by partial ACP tool updates.
use serde_json::{Map, Value};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct AcpTools(HashMap<String, Map<String, Value>>);

impl AcpTools {
    pub(crate) fn observe(&mut self, update: &mut Value) {
        let method = update["sessionUpdate"].as_str().unwrap_or_default();
        let fresh = method == "tool_call";
        if !fresh && method != "tool_call_update" {
            return;
        }
        let Some(id) = update["toolCallId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
        else {
            return;
        };
        let id = id.to_owned();
        let Some(update) = update.as_object_mut() else {
            return;
        };
        if !fresh {
            // Keep the distinction for the log projection; structured history
            // still uses the merged kind while CLI activity labels updates as Tool.
            update.insert("pilsnerPartialUpdate".into(), Value::Bool(true));
        }
        let mut fields = if fresh {
            Map::new()
        } else {
            self.0.remove(&id).unwrap_or_default()
        };
        for key in ["title", "kind", "status"] {
            if let Some(value) = update.get(key).and_then(|value| bounded(value, 2048)) {
                fields.insert(key.into(), value);
            }
        }
        if let Some(location) = update
            .get("locations")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            && let Some(path) = bounded(&location["path"], 2048)
        {
            fields.insert("locations".into(), serde_json::json!([{"path":path}]));
        }
        if let Some(input) = update.get("rawInput").and_then(Value::as_object) {
            let fields = fields
                .entry("rawInput")
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(fields) = fields.as_object_mut() {
                for key in ["command", "filePath", "path", "query", "url"] {
                    if let Some(value) = input.get(key).and_then(|value| bounded(value, 2048)) {
                        fields.insert(key.into(), value);
                    }
                }
            }
        }
        // The original event remains available to internal consumers. Fill display
        // fields on partial updates without copying tool outputs or unknown inputs.
        for (key, value) in &fields {
            if key == "rawInput"
                && let (Some(current), Some(prior)) = (
                    update.get_mut(key).and_then(Value::as_object_mut),
                    value.as_object(),
                )
            {
                for (key, value) in prior {
                    current.entry(key.clone()).or_insert_with(|| value.clone());
                }
            } else {
                update.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        if self.0.len() < 128
            && !matches!(
                fields.get("status").and_then(Value::as_str),
                Some("completed" | "failed" | "cancelled" | "canceled")
            )
        {
            self.0.insert(id, fields);
        }
    }
}

fn bounded(value: &Value, limit: usize) -> Option<Value> {
    let text = value.as_str()?;
    (!text.trim().is_empty() && text.len() <= limit && !text.contains('\0')).then(|| value.clone())
}
