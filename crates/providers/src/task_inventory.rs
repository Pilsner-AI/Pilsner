//! Normalize committed task changes from native provider tools.
use crate::ProviderEvent;
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_TASKS: usize = 256;

#[derive(Clone, PartialEq)]
struct Task {
    id: Option<String>,
    text: String,
    active_form: Option<String>,
    status: &'static str,
}

#[derive(Default)]
pub(crate) struct Inventory {
    tasks: Vec<Task>,
    claude_calls: HashMap<String, (String, Value)>,
}

fn bounded(value: &Value, max: usize) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
    })
}

fn status(value: &Value) -> Option<&'static str> {
    match value.as_str()? {
        "pending" => Some("pending"),
        "in_progress" => Some("in_progress"),
        "completed" => Some("completed"),
        _ => None,
    }
}

impl Inventory {
    fn snapshot(&self) -> ProviderEvent {
        let items = self.tasks.iter().map(|task| {
            let mut item = json!({"text":task.text,"status":task.status,"completed":task.status == "completed"});
            if let Some(id) = &task.id { item["id"] = json!(id); }
            if let Some(active) = &task.active_form { item["activeForm"] = json!(active); }
            item
        }).collect::<Vec<_>>();
        ProviderEvent::Native {
            kind: "provider_task_inventory".into(),
            payload: json!({"items":items}),
        }
    }

    fn overwrite(&mut self, entries: &Value) -> Option<ProviderEvent> {
        let source = entries
            .as_array()
            .filter(|entries| entries.len() <= MAX_TASKS)?;
        let next = source
            .iter()
            .map(|entry| {
                Some(Task {
                    id: bounded(&entry["id"], 128).map(str::to_owned),
                    text: bounded(&entry["content"], 2048)?.to_owned(),
                    active_form: bounded(&entry["activeForm"], 2048).map(str::to_owned),
                    status: status(&entry["status"])?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if self.tasks == next {
            return None;
        }
        self.tasks = next;
        Some(self.snapshot())
    }

    pub(crate) fn opencode(&mut self, part: &Value) -> Option<ProviderEvent> {
        if part["type"] != "tool"
            || part["tool"] != "todowrite"
            || part["state"]["status"] != "completed"
        {
            return None;
        }
        self.overwrite(&part["state"]["input"]["todos"])
    }

    pub(crate) fn claude(&mut self, frame: &Value) -> Option<ProviderEvent> {
        if !frame["parent_tool_use_id"].is_null() {
            return None;
        }
        let content = frame["message"]["content"].as_array()?;
        if frame["type"] == "assistant" && frame["message"]["role"] == "assistant" {
            for block in content.iter().take(MAX_TASKS) {
                if block["type"] == "tool_use"
                    && let Some(name @ ("TaskCreate" | "TaskUpdate" | "TodoWrite")) =
                        block["name"].as_str()
                    && let Some(id) = bounded(&block["id"], 512)
                    && self.claude_calls.len() < MAX_TASKS
                    && serde_json::to_vec(&block["input"])
                        .ok()
                        .is_some_and(|bytes| bytes.len() <= 64 * 1024)
                {
                    self.claude_calls
                        .entry(id.to_owned())
                        .or_insert_with(|| (name.into(), block["input"].clone()));
                }
            }
            return None;
        }
        // Claude's structured result applies to the frame's single tool result.
        let [block] = content.as_slice() else {
            return None;
        };
        if frame["type"] != "user"
            || frame["message"]["role"] != "user"
            || block["type"] != "tool_result"
        {
            return None;
        }
        let id = bounded(&block["tool_use_id"], 512)?;
        let (name, input) = self.claude_calls.remove(id)?;
        if block["is_error"] == true {
            return None;
        }
        let result = &frame["tool_use_result"];
        match name.as_str() {
            "TaskCreate" => {
                let task = &result["task"];
                let id = bounded(&task["id"], 128)?;
                let text = bounded(&task["subject"], 2048)?;
                if input["subject"] != text
                    || self.tasks.len() >= MAX_TASKS
                    || self.tasks.iter().any(|task| task.id.as_deref() == Some(id))
                {
                    return None;
                }
                self.tasks.push(Task {
                    id: Some(id.into()),
                    text: text.into(),
                    active_form: bounded(&input["activeForm"], 2048).map(str::to_owned),
                    status: "pending",
                });
            }
            "TaskUpdate" => {
                let id = bounded(&result["taskId"], 128)?;
                if result["success"] != true || input["taskId"] != id {
                    return None;
                }
                let position = self
                    .tasks
                    .iter()
                    .position(|task| task.id.as_deref() == Some(id))?;
                if input["status"] == "deleted" {
                    self.tasks.remove(position);
                } else {
                    let task = &mut self.tasks[position];
                    let next = input["status"]
                        .is_null()
                        .then_some(task.status)
                        .or_else(|| {
                            status(&result["statusChange"]["to"])
                                .filter(|state| input["status"] == *state)
                        })?;
                    let fields = result["updatedFields"].as_array()?;
                    let mut changed = next != task.status;
                    task.status = next;
                    if fields.iter().any(|field| field == "subject")
                        && let Some(text) = bounded(&input["subject"], 2048)
                    {
                        changed |= text != task.text;
                        task.text = text.into();
                    }
                    if fields.iter().any(|field| field == "activeForm")
                        && let Some(text) = bounded(&input["activeForm"], 2048)
                    {
                        changed |= task.active_form.as_deref() != Some(text);
                        task.active_form = Some(text.into());
                    }
                    if !changed {
                        return None;
                    }
                }
            }
            "TodoWrite" => return self.overwrite(&input["todos"]),
            _ => return None,
        }
        Some(self.snapshot())
    }
}
