//! MCP schedule metadata and input preparation.
use serde_json::{Value, json};

const TOOLS: &[(&str, &str, &str)] = &[
    (
        "create_heartbeat",
        "Create a recurring heartbeat that sends you a prompt on a cron cadence.",
        "schedule.tools.create-heartbeat",
    ),
    (
        "delete_heartbeat",
        "Delete one of your heartbeats.",
        "schedule.tools.delete-heartbeat",
    ),
    (
        "list_schedules",
        "List schedules that start new agents.",
        "schedule.tools.list",
    ),
    (
        "inspect_schedule",
        "Inspect a schedule and its run history.",
        "schedule.tools.inspect",
    ),
    (
        "pause_schedule",
        "Pause an active schedule.",
        "schedule.tools.pause",
    ),
    (
        "resume_schedule",
        "Resume a paused schedule.",
        "schedule.tools.resume",
    ),
    (
        "delete_schedule",
        "Delete a schedule permanently.",
        "schedule.tools.delete",
    ),
    (
        "schedule_logs",
        "Get a schedule's run history.",
        "schedule.tools.logs",
    ),
    (
        "run_schedule_once",
        "Run a schedule immediately without changing its cron cadence.",
        "schedule.tools.run-once",
    ),
    (
        "create_schedule",
        "Start each scheduled agent in a separate workspace sharing the local directory or using a new Git worktree.",
        "schedule.tools.create",
    ),
    (
        "update_schedule",
        "Update a schedule. Omitted fields stay unchanged.",
        "schedule.tools.update",
    ),
];

pub(super) fn handles(name: &str) -> bool {
    TOOLS.iter().any(|(tool, _, _)| *tool == name)
}

fn text(max: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max})
}

fn archive_on_finish_schema() -> Value {
    json!({"type":"boolean",
        "description":"Archive the run's workspace and agent when the run finishes. Leaves the source workspace active."})
}

fn schema(name: &str) -> (Value, Vec<&'static str>) {
    let mut fields = json!({});
    let mut required = Vec::new();
    if !matches!(
        name,
        "create_schedule" | "create_heartbeat" | "list_schedules"
    ) {
        fields["id"] = text(256);
        required.push("id");
    }
    if matches!(
        name,
        "create_schedule" | "create_heartbeat" | "update_schedule"
    ) {
        fields["name"] = if name == "update_schedule" {
            json!({"type":["string","null"],"maxLength":128})
        } else {
            json!({"type":"string","maxLength":128})
        };
        fields["prompt"] = text(32 * 1024);
        fields["cron"] = if name == "update_schedule" {
            json!({"type":"string","maxLength":128})
        } else {
            text(128)
        };
        fields["timezone"] = text(128);
    }
    if name == "create_schedule" {
        fields["provider"] = json!({"type":"string","minLength":1,"maxLength":513,
            "description":"Provider or provider/model. Required without a launch agent."});
        fields["cwd"] = json!({"type":"string","minLength":1,"maxLength":4096,
            "description":"Registered working directory. Required without a launch workspace."});
        fields["archiveOnFinish"] = archive_on_finish_schema();
        fields["archiveOnFinish"]["default"] = json!(true);
    }
    if matches!(name, "create_schedule" | "update_schedule") {
        fields["isolation"] = json!({"type":"string","enum":["local","worktree"],
            "description":"Share the registered directory or create a fresh Git checkout for each future run."});
    }
    if name == "update_schedule" {
        fields["provider"] = text(513);
        fields["model"] = json!({"type":["string","null"],"minLength":1,"maxLength":256});
        fields["mode"] = fields["model"].clone();
        fields["cwd"] = text(4096);
        fields["archiveOnFinish"] = archive_on_finish_schema();
        fields["maxRuns"] = json!({"type":["integer","null"],"minimum":1,"maximum":1000000,
            "description":"Run limit, or null to clear it."});
        fields["expiresIn"] = json!({"type":"string","minLength":1,"maxLength":64,
            "description":"Set expiry relative to this edit, such as 2h30m."});
        fields["clearExpires"] =
            json!({"type":"boolean","description":"Clear the current expiry."});
    }
    if matches!(name, "create_schedule" | "create_heartbeat") {
        fields["maxRuns"] = json!({"type":"integer","minimum":1,"maximum":1000000});
        fields["expiresIn"] = json!({"type":"string","minLength":1,"maxLength":64,
            "description":"Seconds or a duration such as 5m or 2h30m."});
        required.extend(["prompt", "cron"]);
    }
    (fields, required)
}

pub(super) fn definitions() -> Vec<Value> {
    TOOLS.iter().map(|&(name, description, _)| {
        let (properties, required) = schema(name);
        let read_only = matches!(name, "list_schedules" | "inspect_schedule" | "schedule_logs");
        json!({"name":name,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":read_only,"destructiveHint":matches!(name,"delete_schedule" | "delete_heartbeat"),
                "openWorldHint":name=="run_schedule_once"}})
    }).collect()
}

pub(super) fn prepare(name: &str, mut args: Value) -> Result<(&'static str, Value), &'static str> {
    let (_, _, rpc) = TOOLS
        .iter()
        .find(|(tool, _, _)| *tool == name)
        .ok_or("unknown tool")?;
    let (properties, required) = schema(name);
    let obj = args.as_object_mut().ok_or("arguments must be an object")?;
    if required.iter().any(|key| !obj.contains_key(*key)) {
        return Err("missing required schedule argument");
    }
    for (key, value) in obj.iter_mut() {
        // The pinned server accepts the older interval input without advertising it.
        let legacy_interval = text(64);
        let field = if name == "update_schedule" && key == "every" {
            &legacy_interval
        } else {
            properties.get(key).ok_or("unsupported schedule argument")?
        };
        if name == "update_schedule"
            && matches!(key.as_str(), "name" | "model" | "mode" | "maxRuns")
            && value.is_null()
        {
            continue;
        }
        if let Some(max) = field["maxLength"].as_u64() {
            let allow_blank = key == "name"
                || (name == "update_schedule" && matches!(key.as_str(), "cron" | "every"));
            let input = value
                .as_str()
                .filter(|s| {
                    s.len() as u64 <= max
                        && !s.contains('\0')
                        && (allow_blank || !s.trim().is_empty())
                })
                .ok_or("invalid schedule text argument")?;
            *value = json!(input.trim());
        } else {
            let valid = match key.as_str() {
                "archiveOnFinish" | "clearExpires" => value.is_boolean(),
                "isolation" => *value == "local" || *value == "worktree",
                "maxRuns" => value.as_u64().is_some_and(|n| (1..=1_000_000).contains(&n)),
                _ => false,
            };
            if !valid {
                return Err("unsupported schedule argument value");
            }
        }
    }
    if name == "update_schedule" {
        for key in ["cron", "every"] {
            if obj.get(key).and_then(Value::as_str) == Some("") {
                obj.remove(key);
            }
        }
    }
    if args.get("every").is_some() && args.get("cron").is_some() {
        return Err("Specify at most one of every or cron");
    }
    if args.get("timezone").is_some() && args.get("cron").is_none() {
        return Err("timezone can only be used with cron");
    }
    if args.get("expiresIn").is_some() && args["clearExpires"] == true {
        return Err("specify at most one of expiresIn or clearExpires");
    }
    if let Some(id) = args.as_object_mut().and_then(|object| object.remove("id")) {
        args["scheduleId"] = id;
    }
    Ok((rpc, args))
}

#[cfg(test)]
#[path = "schedule_intervals_tests.rs"]
mod schedule_intervals_tests;
