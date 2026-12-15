use serde_json::{Value, json};

const MAX_WORKSPACE_ID: usize = 256;
const MAX_SCRIPT_NAME: usize = 128;
const TOOLS: &[(&str, &str, &str, &str)] = &[
    (
        "list_workspace_scripts",
        "script.list",
        "List workspace scripts",
        "List configured workspace scripts and their lifecycle, service port, health, and terminal ID.",
    ),
    (
        "start_workspace_script",
        "script.start",
        "Start workspace script",
        "Start a configured script in a trusted workspace through the supervised terminal launcher.",
    ),
    (
        "stop_workspace_script",
        "script.stop",
        "Stop workspace script",
        "Stop a running workspace script through its supervised terminal.",
    ),
];

pub(super) fn handles(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.0 == name)
}

pub(super) fn definitions() -> Vec<Value> {
    let row = json!({
        "type":"object",
        "properties":{
            "scriptName":{"type":"string"},
            "type":{"enum":["script","service"]},
            "hostname":{"type":"string"},
            "port":{"type":["integer","null"],"minimum":1,"maximum":65535},
            "lifecycle":{"enum":["running","stopped"]},
            "health":{"enum":["healthy","unhealthy",null]},
            "exitCode":{"type":["integer","null"]},
            "terminalId":{"type":["string","null"]}
        },
        "required":["scriptName","type","hostname","port","lifecycle","health","exitCode","terminalId"]
    });
    TOOLS
        .iter()
        .map(|&(name, rpc, title, description)| {
            let mut properties = json!({
                "workspaceId":{"type":"string","minLength":1,"maxLength":MAX_WORKSPACE_ID}
            });
            let mut required = vec!["workspaceId"];
            let listing = rpc == "script.list";
            if !listing {
                properties["scriptName"] = json!({
                    "type":"string","minLength":1,"maxLength":MAX_SCRIPT_NAME,
                    "description":"Exact name of the configured script."
                });
                required.push("scriptName");
            }
            let (key, output) = if listing {
                ("scripts", json!({"type":"array","items":row}))
            } else {
                ("script", row.clone())
            };
            json!({
                "name":name,"title":title,"description":description,
                "inputSchema":{"type":"object","properties":properties,
                               "required":required,"additionalProperties":false},
                "outputSchema":{"type":"object","properties":{key:output},
                                "required":[key],"additionalProperties":false},
                "annotations":{"readOnlyHint":listing,"destructiveHint":rpc=="script.stop",
                               "openWorldHint":rpc=="script.start"}
            })
        })
        .collect()
}

pub(super) fn prepare(name: &str, args: Value) -> Result<(&'static str, Value), &'static str> {
    let &(_, rpc, _, _) = TOOLS
        .iter()
        .find(|tool| tool.0 == name)
        .ok_or("unknown tool")?;
    let object = args.as_object().ok_or("arguments must be an object")?;
    let listing = rpc == "script.list";
    if object
        .keys()
        .any(|key| key != "workspaceId" && (listing || key != "scriptName"))
    {
        return Err("unknown tool argument");
    }
    let valid = |key: &str, limit| {
        args[key].as_str().is_some_and(|value| {
            !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
        })
    };
    if !valid("workspaceId", MAX_WORKSPACE_ID) {
        return Err("workspaceId must be a nonblank workspace ID");
    }
    if !listing && !valid("scriptName", MAX_SCRIPT_NAME) {
        return Err("scriptName must be a nonblank configured script name");
    }
    Ok((rpc, args))
}

pub(super) fn project(rpc: &str, mut result: Value) -> Result<Value, &'static str> {
    if rpc == "script.list" {
        if !result["config"]["error"].is_null() {
            return Err("workspace script configuration is invalid");
        }
        if result["scripts"].is_array() {
            return Ok(json!({"scripts":result["scripts"].take()}));
        }
    } else if result["script"].is_object() {
        return Ok(json!({"script":result["script"].take()}));
    } else if rpc == "script.stop" && result.get("script") == Some(&Value::Null) {
        // The host can stop a removed definition, but no longer inventories it after exit.
        return Err("workspace script stopped but is no longer in the script inventory");
    }
    Err("workspace script state was missing from the local Pilsner response")
}
