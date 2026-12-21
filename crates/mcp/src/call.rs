//! Bind the launch context only after validating the public tool arguments.
use super::{
    actions, activity, change_request_watches, create, hosts, permissions, providers, schedules,
    scripts, terminals, tools, workspace_actions, workspaces,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(super) struct Call {
    pub method: &'static str,
    pub args: Value,
    pub key: String,
    reply: Reply,
}

enum Reply {
    Direct,
    Legacy,
    Script,
    Mode,
    Rename,
}

pub(super) fn keyed(name: &str) -> bool {
    matches!(
        name,
        "create_agent"
            | "create_schedule"
            | "update_schedule"
            | "create_heartbeat"
            | "run_schedule_once"
            | "send_agent_prompt"
    )
}

fn request_key(
    name: &str,
    input: &mut Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<String, &'static str> {
    if keyed(name)
        && let Some(key) = input
            .as_object_mut()
            .and_then(|args| args.remove("idempotencyKey"))
    {
        let key = key
            .as_str()
            .filter(|key| {
                !key.is_empty()
                    && key.trim() == *key
                    && key.len() <= 128
                    && !key.chars().any(char::is_control)
            })
            .ok_or("invalid idempotency key")?;
        // The operation's body is checked by its durable host receipt. Do not
        // hash it into the key: a changed body must conflict, not run again.
        let scope = json!([name, workspace, agent, key]).to_string();
        return Ok(format!(
            "mcp-v1-{}",
            base16ct::lower::encode_string(&Sha256::digest(scope))
        ));
    }
    Ok(format!("mcp-{}", Uuid::new_v4().simple()))
}

impl Call {
    pub fn prepare(
        name: &str,
        mut input: Value,
        workspace: Option<&str>,
        agent: Option<&str>,
    ) -> Result<Self, &'static str> {
        let key = request_key(name, &mut input, workspace, agent)?;
        if workspaces::allows_paired(name) && input.get("serverId").is_some() {
            if workspace.is_some() || agent.is_some() {
                return Err("paired host reads are unavailable in a launch scope");
            }
            let (method, args) = workspaces::prepare_paired(name, input)?;
            return Ok(Self {
                method,
                args,
                key,
                reply: Reply::Direct,
            });
        }
        let legacy_listing =
            matches!(name, "list_workspaces" | "list_agents") && input.get("archived").is_some();
        let mut reply = Reply::Direct;
        let (method, mut args) = if scripts::handles(name) {
            reply = Reply::Script;
            scripts::prepare(name, input)?
        } else if providers::handles(name) {
            providers::prepare(name, input)?
        } else if hosts::handles(name) {
            hosts::prepare(input)?
        } else if permissions::handles(name) {
            permissions::prepare(name, input, workspace, agent)?
        } else if activity::handles(name) {
            if name == "set_agent_mode" {
                reply = Reply::Mode;
            }
            activity::prepare(name, input)?
        } else if change_request_watches::handles(name) {
            change_request_watches::prepare(name, input, workspace, agent)?
        } else if schedules::handles(name) {
            schedules::prepare(name, input)?
        } else if actions::handles(name) {
            actions::prepare(name, input, workspace, agent)?
        } else if terminals::handles(name) {
            terminals::prepare(name, input, workspace, agent)?
        } else if create::handles(name) {
            create::prepare(input, workspace, agent)?
        } else if workspace_actions::handles(name) {
            workspace_actions::prepare(name, input, workspace, agent)?
        } else if tools::workspace_tool(name) && !legacy_listing {
            if name == "rename_workspace" {
                reply = Reply::Rename;
            }
            workspaces::prepare(name, input)?
        } else {
            reply = Reply::Legacy;
            tools::prepare(name, input)?
        };

        let setting = method == "agent.update" && args.get("settings").is_some();
        let schedule = matches!(
            method,
            "schedule.tools.create"
                | "schedule.tools.update"
                | "schedule.tools.delete"
                | "schedule.tools.create-heartbeat"
                | "schedule.tools.delete-heartbeat"
        );
        let scoped =
            matches!(method, "provider.tools.inspect" | "agent.activity") || setting || schedule;
        let needs_workspace = matches!(method, "workspace.inspect" | "workspace.update")
            && args.get("workspaceId").is_none();
        if (scoped || needs_workspace)
            && let Some(id) = workspace
        {
            if id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
                return Err("invalid launch workspace");
            }
            args["workspaceId"] = json!(id);
        } else if needs_workspace {
            return Err("workspaceId is required without a launch workspace");
        }
        if (setting || schedule)
            && let Some(caller) = agent
        {
            args["callerAgentId"] = json!(caller);
        }
        Ok(Self {
            method,
            args,
            key,
            reply,
        })
    }

    pub fn render(&self, result: Value, structured: bool) -> anyhow::Result<Value> {
        let result = match self.reply {
            Reply::Mode => json!({"success":true,"newMode":self.args["settings"]["modeId"]}),
            Reply::Rename => {
                json!({"success":true,"workspaceId":result["workspaceId"],"title":result["title"]})
            }
            Reply::Script => scripts::project(self.method, result).map_err(anyhow::Error::msg)?,
            Reply::Legacy | Reply::Direct => result,
        };
        let mut out =
            json!({"content":[{"type":"text","text":result.to_string()}],"isError":false});
        if structured {
            out["structuredContent"] = if matches!(self.reply, Reply::Legacy) {
                json!({"result":result})
            } else {
                result
            };
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_identity_is_scoped_and_independent_of_the_message_body() {
        let send = |workspace, agent, prompt| {
            Call::prepare(
                "send_agent_prompt",
                json!({"agentId":"target","prompt":prompt,"idempotencyKey":"same"}),
                Some(workspace),
                Some(agent),
            )
            .unwrap()
        };
        let first = send("one", "two", "original");
        let retry = send("one", "two", "different");
        assert_eq!(first.key, retry.key);
        assert_ne!(first.args, retry.args);
        assert!(first.args["args"].get("idempotencyKey").is_none());
        assert_ne!(first.key, send("other", "two", "original").key);
        assert_ne!(first.key, send("one", "other", "original").key);
        let create = Call::prepare(
            "create_agent",
            json!({"provider":"fixture/model", "title":"test", "initialPrompt":"original",
                "idempotencyKey":"same"}),
            Some("one"),
            Some("two"),
        )
        .unwrap();
        assert_ne!(first.key, create.key);
    }

    #[test]
    fn settings_use_trusted_launch_binding_and_legacy_replies_stay_wrapped() {
        let settings = json!({"agentId":"target","settings":{"model":"fixture"}});
        let edit =
            Call::prepare("update_agent", settings.clone(), Some("ws"), Some("agent")).unwrap();
        assert_eq!(edit.args["workspaceId"], "ws");
        assert_eq!(edit.args["callerAgentId"], "agent");
        for key in ["workspaceId", "callerAgentId", "idempotencyKey"] {
            let mut injected = settings.clone();
            injected[key] = json!("other");
            assert!(Call::prepare("update_agent", injected, Some("ws"), Some("agent")).is_err());
        }
        let legacy = Call::prepare("list_agents", json!({"archived":true}), None, None).unwrap();
        let out = legacy.render(json!([]), true).unwrap();
        assert_eq!(out["structuredContent"], json!({"result":[]}));
        assert_eq!(out["content"][0]["text"], "[]");
        let modern = Call::prepare("list_agents", json!({}), None, None).unwrap();
        let response = json!({"agents":[],"totalCount":0,"hasMore":false});
        assert_eq!(
            modern.render(response.clone(), true).unwrap()["structuredContent"],
            response
        );
    }
    #[test]
    fn paired_reads_route_normalized_public_arguments_without_a_local_fallback() {
        for (tool, method, input, normalized) in [
            (
                "list_agents",
                "agent.discover",
                json!({"query":"  fixture  ","statuses":["idle"],"limit":4}),
                json!({"query":"fixture","statuses":["idle"],"limit":4,"includeArchived":false,"includeBackground":false}),
            ),
            (
                "list_workspaces",
                "workspace.discover",
                json!({"projectId":" project "}),
                json!({"projectId":"project","includeBackground":false,"limit":20}),
            ),
            (
                "inspect_workspace",
                "workspace.inspect",
                json!({"workspaceId":"ws_fixture"}),
                json!({"workspaceId":"ws_fixture"}),
            ),
            (
                "get_agent_status",
                "agent.status",
                json!({"agentId":"agt_fixture"}),
                json!({"agentId":"agt_fixture"}),
            ),
        ] {
            let mut selected = input.clone();
            selected["serverId"] = json!("srv_Paired-1");
            let call = Call::prepare(tool, selected, None, None).unwrap();
            assert_eq!(call.method, "mcp.host.read");
            assert_eq!(
                call.args,
                json!({"serverId":"srv_Paired-1","method":method,"args":normalized}),
            );
            let direct = json!({"serverId":"srv_Paired-1","fixture":true});
            assert_eq!(
                call.render(direct.clone(), true).unwrap()["structuredContent"],
                direct
            );
            assert_eq!(
                Call::prepare(tool, input, None, None).unwrap().method,
                method
            );
        }
    }

    #[test]
    fn paired_reads_reject_scope_crossings_mutations_and_unsupported_filters() {
        for id in [
            json!(""),
            json!(null),
            json!(1),
            json!("a".repeat(129)),
            json!("srv x"),
            json!(" srv_fixture"),
            json!("srv_fixture "),
            json!("srv/fixture"),
            json!("srv.fixture"),
            json!("srv_\u{00e9}"),
        ] {
            assert!(Call::prepare("list_agents", json!({"serverId":id}), None, None).is_err());
        }
        for (tool, mut args) in [
            ("list_agents", json!({"archived":false})),
            ("list_workspaces", json!({"archived":true})),
            ("list_agents", json!({"labels":{}})),
            ("list_agents", json!({"includeArchived":true})),
            ("list_workspaces", json!({"includeBackground":true})),
            ("list_agents", json!({"includeBackground":true})),
            ("inspect_workspace", json!({})),
            ("get_agent_status", json!({})),
            (
                "send_agent_prompt",
                json!({"agentId":"agt_fixture","prompt":"fixture"}),
            ),
            (
                "rename_workspace",
                json!({"workspaceId":"ws_fixture","title":"fixture"}),
            ),
        ] {
            args["serverId"] = json!("srv_fixture");
            assert!(Call::prepare(tool, args, None, None).is_err(), "{tool}");
        }
        for (workspace, agent) in [(Some("ws_fixture"), None), (None, Some("agt_fixture"))] {
            assert!(
                Call::prepare(
                    "list_agents",
                    json!({"serverId":"srv_fixture"}),
                    workspace,
                    agent
                )
                .is_err()
            );
        }
        let definitions = workspaces::definitions();
        for tool in definitions {
            let paired = workspaces::allows_paired(tool["name"].as_str().unwrap());
            assert_eq!(
                !tool["inputSchema"]["properties"]["serverId"].is_null(),
                paired
            );
            assert_eq!(tool["annotations"]["openWorldHint"], paired);
            if paired {
                assert_eq!(tool["annotations"]["readOnlyHint"], true);
            }
        }
    }
    #[test]
    fn paired_activity_bounds_limits_and_preserves_exact_ids() {
        for (limit, expected) in [(None, 20), (Some(1), 1), (Some(100), 100)] {
            let mut input = json!({"serverId":"srv_fixture","agentId":"AGT_MixedCase"});
            if let Some(limit) = limit {
                input["limit"] = json!(limit);
            }
            let call = Call::prepare("get_agent_activity", input, None, None).unwrap();
            assert_eq!(call.method, "mcp.host.read");
            assert_eq!(
                call.args,
                json!({"serverId":"srv_fixture","method":"agent.activity",
                "args":{"agentId":"AGT_MixedCase","limit":expected}})
            );
        }
        for limit in [json!(0), json!(101), json!(1.5), json!("20"), Value::Null] {
            assert!(
                Call::prepare(
                    "get_agent_activity",
                    json!({"agentId":"agt_fixture","serverId":"srv_fixture","limit":limit}),
                    None,
                    None
                )
                .is_err()
            );
        }
        for (name, args) in [
            (
                "get_agent_activity",
                json!({"agentId":"agt_fixture ","serverId":"srv_fixture"}),
            ),
            (
                "get_agent_status",
                json!({"agentId":" agt_fixture","serverId":"srv_fixture"}),
            ),
            (
                "inspect_workspace",
                json!({"workspaceId":" ws_fixture","serverId":"srv_fixture"}),
            ),
            (
                "list_agents",
                json!({"workspaceId":"ws_fixture ","serverId":"srv_fixture"}),
            ),
            (
                "set_agent_mode",
                json!({"agentId":"agt_fixture","serverId":"srv_fixture","modeId":"direct"}),
            ),
        ] {
            assert!(Call::prepare(name, args, None, None).is_err(), "{name}");
        }
        for (workspace, agent) in [(Some("ws"), None), (None, Some("agent"))] {
            assert!(
                Call::prepare(
                    "get_agent_activity",
                    json!({"agentId":"agt_fixture","serverId":"srv_fixture"}),
                    workspace,
                    agent
                )
                .is_err()
            );
        }
        let local = Call::prepare(
            "get_agent_activity",
            json!({"agentId":" agt_fixture ","limit":1.5}),
            Some("ws"),
            None,
        )
        .unwrap();
        assert_eq!(local.method, "agent.activity");
        assert_eq!(
            local.args,
            json!({"agentId":"agt_fixture","limit":1.5,"workspaceId":"ws"})
        );
        let activity = &activity::definitions()[0];
        assert_eq!(
            activity["outputSchema"]["properties"]["serverId"]["type"],
            "string"
        );
        assert_eq!(activity["annotations"]["openWorldHint"], true);
        assert_eq!(activity["annotations"]["readOnlyHint"], true);
    }
}
