//! Workspace lifecycle tools on the authenticated local host.
use serde_json::{Value, json};

const CREATE: &str = "create_workspace";
const ARCHIVE: &str = "archive_workspace";
const MAX_PR_NUMBER: u64 = (1 << 53) - 1;
const FORGES: &[&str] = &["github", "gitlab", "gitea", "forgejo", "codeberg"];
const CREATE_STRINGS: &[&str] = &[
    "path",
    "projectId",
    "title",
    "worktreeSlug",
    "branchName",
    "baseBranch",
    "branch",
];

pub(super) fn handles(name: &str) -> bool {
    matches!(name, CREATE | ARCHIVE)
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(super) fn definitions() -> Vec<Value> {
    let key = json!({"type":"string","minLength":1,"maxLength":128,
        "description":"Supply the same key and arguments to retry a call after a lost response."});
    let create = object(
        json!({
            "isolation":{"enum":["local","worktree"]},
            "path":{"type":"string","description":"Existing directory or registered checkout. Defaults to the launch workspace."},
            "projectId":{"type":"string","description":"Existing project for this workspace."},
            "title":{"type":"string","minLength":1},
            "background":{"type":"boolean","description":"Hide the workspace. Defaults to the launch workspace visibility."},
            "mode":{"enum":["branch-off","checkout-branch","checkout-pr"],"description":"Defaults to branch-off. Checkout-pr fetches the head of a remote change request and requires prNumber."},
            "worktreeSlug":{"type":"string","minLength":1},
            "branchName":{"type":"string","minLength":1},
            "baseBranch":{"type":"string","minLength":1,"description":"Base ref for a new branch; a bare name resolves to a cached origin branch first."},
            "branch":{"type":"string","minLength":1,"description":"Existing local or cached remote branch for checkout-branch."},
            "prNumber":{"type":"integer","minimum":1,"maximum":MAX_PR_NUMBER},
            "forge":{"enum":FORGES,"description":"Forge hosting the change request in checkout-pr mode."},
            "metadata":{"type":"object","description":"Structured workspace metadata. Null top-level values are omitted."},
            "idempotencyKey":key
        }),
        &["isolation"],
    );
    let summary = object(
        json!({
            "workspaceId":{"type":"string"},"projectId":{"type":"string"},"cwd":{"type":"string"},
            "isolation":{"enum":["local","worktree"]},"kind":{"enum":["directory","local_checkout","worktree"]},
            "title":{"type":["string","null"]},"background":{"type":"boolean"},"metadata":{"type":"object"},
            "parentWorkspaceId":{"type":"string"}
        }),
        &[
            "workspaceId",
            "projectId",
            "cwd",
            "isolation",
            "kind",
            "title",
            "metadata",
        ],
    );
    let archive = object(
        json!({"workspaceId":{"type":"string","minLength":1},
        "force":{"type":"boolean","description":"Forced deletion is unavailable; omit or set false."},
        "idempotencyKey":key}),
        &["workspaceId"],
    );
    let archived = object(
        json!({
            "workspaceId":{"type":"string"},"archivedAgentIds":{"type":"array","items":{"type":"string"}},
            "removedDirectory":{"type":"boolean"},
            "directoryLeftBehind":object(json!({"path":{"type":"string"},"reason":{"type":"string"}}), &["path","reason"])
        }),
        &["workspaceId", "archivedAgentIds", "removedDirectory"],
    );
    vec![
        json!({"name":CREATE,"title":"Create workspace","description":"Adopt an existing local directory or create an isolated worktree without running project setup.",
            "inputSchema":create,"outputSchema":summary,
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":true}}),
        json!({"name":ARCHIVE,"title":"Archive workspace","description":"Archive an idle workspace and its agents. Keep the directory and all worktree changes for recovery.",
            "inputSchema":archive,"outputSchema":archived,
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}}),
    ]
}

fn text(value: &Value, limit: usize) -> bool {
    value.as_str().is_some_and(|s| {
        !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
    })
}

pub(super) fn prepare(
    name: &str,
    mut args: Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<(&'static str, Value), &'static str> {
    let fields = args.as_object_mut().ok_or("arguments must be an object")?;
    let rpc = match name {
        CREATE => "mcp.workspace.create",
        ARCHIVE => "mcp.workspace.archive",
        _ => return Err("unknown tool"),
    };
    for (field, value) in fields.iter() {
        let valid = match (name, field.as_str()) {
            (_, "idempotencyKey") => text(value, 128),
            (ARCHIVE, "workspaceId") => text(value, 256),
            (ARCHIVE, "force") | (CREATE, "background") => value.is_boolean(),
            (CREATE, "isolation") => matches!(value.as_str(), Some("local" | "worktree")),
            (CREATE, "mode") => matches!(
                value.as_str(),
                Some("branch-off" | "checkout-branch" | "checkout-pr")
            ),
            (CREATE, "metadata") => value.is_object(),
            (CREATE, "prNumber") => value
                .as_u64()
                .is_some_and(|n| (1..=MAX_PR_NUMBER).contains(&n)),
            (CREATE, "forge") => value.as_str().is_some_and(|forge| FORGES.contains(&forge)),
            (CREATE, field) if CREATE_STRINGS.contains(&field) => text(value, 4096),
            _ => return Err("unknown workspace tool argument"),
        };
        if !valid {
            return Err("invalid workspace tool argument");
        }
    }
    if name == CREATE {
        let isolation = fields
            .get("isolation")
            .and_then(Value::as_str)
            .ok_or("isolation is required")?;
        let has_options = |options: &[&str]| options.iter().any(|key| fields.contains_key(*key));
        if isolation == "local" {
            if has_options(&[
                "mode",
                "worktreeSlug",
                "branchName",
                "baseBranch",
                "branch",
                "prNumber",
                "forge",
            ]) {
                return Err("worktree options require worktree isolation");
            }
        } else {
            match fields
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("branch-off")
            {
                "branch-off" if has_options(&["branch", "prNumber", "forge"]) => {
                    return Err("branch, prNumber and forge require a checkout mode");
                }
                "checkout-branch"
                    if !fields.contains_key("branch")
                        || has_options(&["branchName", "baseBranch", "prNumber", "forge"]) =>
                {
                    return Err("checkout-branch requires only an existing branch");
                }
                "checkout-pr"
                    if !fields.contains_key("prNumber")
                        || has_options(&["branchName", "baseBranch", "branch"]) =>
                {
                    return Err("checkout-pr requires prNumber and does not accept branch options");
                }
                _ => {}
            }
        }
        if workspace.is_none()
            && agent.is_none()
            && !fields.contains_key("path")
            && !(isolation == "worktree" && fields.contains_key("projectId"))
        {
            return Err("path is required without a launch workspace");
        }
    }
    if name == ARCHIVE {
        if !fields.contains_key("workspaceId") {
            return Err("workspaceId is required");
        }
        if fields.get("force") == Some(&Value::Bool(true)) {
            return Err("forced worktree deletion is unavailable");
        }
    }
    let operation_key = fields.remove("idempotencyKey");
    let mut request = json!({"args":args,"operationKey":operation_key});
    for (field, value) in [("workspace", workspace), ("agent", agent)] {
        if let Some(value) = value {
            let value = json!(value);
            if !text(&value, 256) {
                return Err("invalid workspace tool launch context");
            }
            request[field] = value;
        }
    }
    Ok((rpc, request))
}
