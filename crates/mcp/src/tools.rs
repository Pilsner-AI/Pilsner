use serde_json::{Value, json};

struct Tool {
    name: &'static str,
    description: &'static str,
    rpc: &'static str,
    mutating: bool,
    fields: &'static [Field],
}

struct Field {
    name: &'static str,
    kind: Kind,
    required: bool,
}

enum Kind {
    Text(usize),
    Bool,
    Number(i64, i64),
}

const ID: Field = Field {
    name: "id",
    kind: Kind::Text(256),
    required: true,
};
const PROMPT: Field = Field {
    name: "prompt",
    kind: Kind::Text(32 * 1024),
    required: true,
};
const ARCHIVED: Field = Field {
    name: "archived",
    kind: Kind::Bool,
    required: false,
};

const TOOLS: &[Tool] = &[
    Tool {
        name: "host_status",
        description: "Get status of the Pilsner daemon in the selected local home.",
        rpc: "status",
        mutating: false,
        fields: &[],
    },
    Tool {
        name: "list_projects",
        description: "List registered projects on the local host.",
        rpc: "project.list",
        mutating: false,
        fields: &[],
    },
    Tool {
        name: "list_workspaces",
        description: "List workspaces. Set archived=true to list archived workspaces instead.",
        rpc: "workspace.list",
        mutating: false,
        fields: &[ARCHIVED],
    },
    Tool {
        name: "list_agents",
        description: "List agents. Set archived=true to list archived agents instead.",
        rpc: "agent.list",
        mutating: false,
        fields: &[ARCHIVED],
    },
    Tool {
        name: "inspect_agent",
        description: "Get one agent by ID.",
        rpc: "agent.get",
        mutating: false,
        fields: &[ID],
    },
    Tool {
        name: "read_agent_timeline",
        description: "Read up to 100 timeline items after a sequence number.",
        rpc: "agent.logs",
        mutating: false,
        fields: &[
            ID,
            Field {
                name: "after",
                kind: Kind::Number(0, i64::MAX),
                required: false,
            },
            Field {
                name: "limit",
                kind: Kind::Number(1, 100),
                required: false,
            },
        ],
    },
    Tool {
        name: "send_prompt",
        description: "Submit a prompt to an existing agent; the host may queue or start work.",
        rpc: "agent.send",
        mutating: true,
        fields: &[ID, PROMPT],
    },
    Tool {
        name: "start_agent",
        description: "Start a new agent in an existing workspace with an initial prompt.",
        rpc: "agent.create",
        mutating: true,
        fields: &[
            Field {
                name: "workspaceId",
                kind: Kind::Text(256),
                required: true,
            },
            Field {
                name: "provider",
                kind: Kind::Text(256),
                required: true,
            },
            Field {
                name: "model",
                kind: Kind::Text(256),
                required: false,
            },
            Field {
                name: "title",
                kind: Kind::Text(256),
                required: false,
            },
            Field {
                name: "background",
                kind: Kind::Bool,
                required: false,
            },
            PROMPT,
        ],
    },
    Tool {
        name: "stop_agent",
        description: "Stop the current work of an existing agent by ID.",
        rpc: "agent.stop",
        mutating: true,
        fields: &[ID],
    },
];

pub(super) fn workspace_tool(name: &str) -> bool {
    matches!(
        name,
        "list_workspaces"
            | "list_agents"
            | "inspect_workspace"
            | "rename_workspace"
            | "update_workspace"
            | "get_agent_status"
            | "update_agent"
    )
}

pub fn definitions(agent_scoped: bool) -> Value {
    let mut tools: Vec<Value> = TOOLS.iter().filter(|tool| !workspace_tool(tool.name)).map(|tool| {
        let properties: serde_json::Map<String, Value> = tool.fields.iter().map(|field| {
            let value = match field.kind {
                Kind::Text(max) => json!({"type":"string","minLength":1,"maxLength":max}),
                Kind::Bool => json!({"type":"boolean"}),
                Kind::Number(min,max) => json!({"type":"integer","minimum":min,"maximum":max}),
            };
            (field.name.to_owned(), value)
        }).collect();
        let required: Vec<&str> = tool.fields.iter().filter(|f| f.required).map(|f| f.name).collect();
        json!({"name":tool.name, "description":tool.description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"readOnlyHint":!tool.mutating,"destructiveHint":tool.name=="stop_agent","openWorldHint":tool.mutating},
        })
    }).collect();
    let mut workspace_tools = super::workspaces::definitions();
    // Keep the legacy archived-only call discoverable on the shared name.
    for tool in &mut workspace_tools {
        if matches!(
            tool["name"].as_str(),
            Some("list_workspaces" | "list_agents")
        ) {
            tool["inputSchema"]["properties"]["archived"] = json!({"type":"boolean","description":"Legacy archive listing; cannot be combined with directory filters."});
        }
    }
    tools.extend(workspace_tools);
    tools.extend(super::hosts::definitions());
    tools.extend(super::permissions::definitions());
    tools.extend(super::scripts::definitions());
    tools.extend(super::providers::definitions());
    tools.extend(super::activity::definitions());
    tools.extend(super::actions::definitions());
    tools.extend(super::schedules::definitions());
    tools.extend(super::terminals::definitions());
    tools.extend(super::create::definitions());
    tools.extend(super::workspace_actions::definitions());
    if agent_scoped {
        tools.extend(super::change_request_watches::definitions());
    }
    for tool in &mut tools {
        if tool["name"].as_str().is_some_and(super::call::keyed) {
            tool["inputSchema"]["properties"]["idempotencyKey"] = json!({
                "type":"string","minLength":1,"maxLength":128,
                "description":"Use the same key and inputs to retry after a lost reply without starting a second operation."
            });
        }
    }
    json!({"tools":tools})
}

pub fn prepare(name: &str, mut args: Value) -> Result<(&'static str, Value), &'static str> {
    let tool = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or("unknown tool")?;
    let object = args.as_object_mut().ok_or("arguments must be an object")?;
    if object
        .keys()
        .any(|name| !tool.fields.iter().any(|f| f.name == name))
    {
        return Err("unknown tool argument");
    }
    for field in tool.fields {
        let Some(value) = object.get(field.name) else {
            if field.required {
                return Err("missing required tool argument");
            }
            continue;
        };
        let valid = match field.kind {
            Kind::Text(max) => value
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0') && s.len() <= max),
            Kind::Bool => value.is_boolean(),
            Kind::Number(min, max) => value.as_i64().is_some_and(|v| (min..=max).contains(&v)),
        };
        if !valid {
            return Err("invalid tool argument type, size or range");
        }
    }
    if tool.name == "read_agent_timeline" && !object.contains_key("limit") {
        object.insert("limit".into(), json!(100));
    }
    Ok((tool.rpc, args))
}
